//! `cargo xtask package --target <windows|macos|linux|android>`
//!
//! Wraps `nsh package` to build the thin native runtime/APK first, then
//! injects the 633.5 MB `.assets/**` pack:
//! - **Android:** appends `.assets/**` as `assets/ryza/**` using ZIP `Stored`
//!   (0% compression, directly readable by `shared::ApkAssetStore`), runs
//!   `zipalign -f -p -P 16 4` (preserving 16 KB `.so` page alignment), and
//!   signs + verifies with `apksigner`.
//! - **Desktop:** copies the packaged output into `dist/<target>/` with
//!   `.assets/` placed alongside as `assets/` (Windows/Linux) or
//!   `Contents/Resources/ryza-assets/` (macOS).
//!
//! Never bundles `Config.toml`, `legacy/`, or `*.secret`.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const APK_ASSET_PREFIX: &str = "assets/ryza/";

struct PackageArgs {
    target: String,
    abi: String,
    assets: PathBuf,
    out_dir: PathBuf,
    keystore: Option<PathBuf>,
    key_alias: Option<String>,
    keystore_password: Option<String>,
    skip_build: bool,
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
}

fn parse_args(args: &[String]) -> Result<PackageArgs> {
    let target = flag_value(args, "--target")
        .context("missing required --target <windows|macos|linux|android>")?;
    match target.as_str() {
        "windows" | "macos" | "linux" | "android" => {}
        other => bail!("unsupported --target {other:?} (expected windows|macos|linux|android)"),
    }
    Ok(PackageArgs {
        target,
        abi: flag_value(args, "--abi").unwrap_or_else(|| "arm64-v8a".to_owned()),
        assets: flag_value(args, "--assets")
            .map_or_else(|| PathBuf::from(".assets"), PathBuf::from),
        out_dir: flag_value(args, "--out").map_or_else(|| PathBuf::from("dist"), PathBuf::from),
        keystore: flag_value(args, "--keystore").map(PathBuf::from),
        key_alias: flag_value(args, "--key-alias"),
        keystore_password: flag_value(args, "--keystore-password")
            .or_else(|| std::env::var("NSH_KEYSTORE_PASSWORD").ok()),
        skip_build: args.iter().any(|a| a == "--skip-build"),
    })
}

pub fn run(args: &[String]) -> Result<()> {
    let opts = parse_args(args)?;
    if !opts.assets.is_dir() {
        bail!(
            "assets dir {} missing; run `cargo xtask import-legacy --from ./legacy` first",
            opts.assets.display()
        );
    }
    match opts.target.as_str() {
        "android" => package_android(&opts),
        "windows" | "macos" | "linux" => package_desktop(&opts),
        _ => unreachable!(),
    }
}

// ---------------------------------------------------------------------------
// Android APK post-package injection + zipalign + apksigner
// ---------------------------------------------------------------------------

fn package_android(opts: &PackageArgs) -> Result<()> {
    let nsh_out = PathBuf::from(".nsh/out");
    if !opts.skip_build {
        println!(
            "package: running `nsh package --target android --abi {} --format apk -o {}`",
            opts.abi,
            nsh_out.display()
        );
        let status = Command::new("nsh")
            .args([
                "package", "--target", "android", "--abi", &opts.abi, "--format", "apk", "-o",
            ])
            .arg(&nsh_out)
            .status()
            .context("run `nsh package --target android`")?;
        if !status.success() {
            bail!("`nsh package --target android` failed");
        }
    }

    let base_apk = find_newest_apk(&nsh_out)?;
    let android_out = opts.out_dir.join("android");
    fs::create_dir_all(&android_out)
        .with_context(|| format!("create {}", android_out.display()))?;

    let stem = format!("ryza-ai-{}", opts.abi);
    let unaligned = android_out.join(format!("{stem}.unaligned.apk"));
    let aligned = android_out.join(format!("{stem}.aligned.apk"));
    let final_apk = android_out.join(format!("{stem}.apk"));

    println!(
        "package: injecting {} into {} -> {}",
        opts.assets.display(),
        base_apk.display(),
        unaligned.display()
    );
    let stats = inject_assets_into_apk(&base_apk, &opts.assets, &unaligned)?;
    println!(
        "package: injected {} Stored asset entries ({:.1} MB)",
        stats.asset_entries,
        stats.asset_bytes as f64 / (1024.0 * 1024.0)
    );

    let zipalign = find_android_build_tool("zipalign")?;
    println!("package: running {}", zipalign.display());
    // `-P 16` aligns uncompressed `.so` files to 16 KB pages (Android 15+);
    // it cannot be combined with `-p` (4 KB).
    let align_status = Command::new(&zipalign)
        .args(["-f", "-P", "16", "4"])
        .arg(&unaligned)
        .arg(&aligned)
        .status()
        .with_context(|| format!("run {}", zipalign.display()))?;
    if !align_status.success() {
        bail!("`zipalign` failed");
    }

    let apksigner = find_android_build_tool("apksigner")?;
    let signing = resolve_android_signing(opts)?;
    println!(
        "package: signing with {} (keystore: {}, alias: {})",
        apksigner.display(),
        signing.keystore.display(),
        signing.alias
    );
    let mut sign_cmd = command_for_tool(&apksigner);
    sign_cmd
        .args(["sign", "--ks"])
        .arg(&signing.keystore)
        .args([
            "--ks-pass",
            &format!("pass:{}", signing.password),
            "--key-pass",
            &format!("pass:{}", signing.password),
            "--ks-key-alias",
            &signing.alias,
            "--out",
        ])
        .arg(&final_apk)
        .arg(&aligned);
    let sign_status = sign_cmd
        .status()
        .with_context(|| format!("run {}", apksigner.display()))?;
    if !sign_status.success() {
        bail!("`apksigner sign` failed");
    }

    let verify_status = command_for_tool(&apksigner)
        .args(["verify", "--verbose"])
        .arg(&final_apk)
        .status()
        .with_context(|| format!("run {} verify", apksigner.display()))?;
    if !verify_status.success() {
        bail!("`apksigner verify` failed on {}", final_apk.display());
    }

    // Clean up intermediate artifacts and any `.idsig` file next to the APK.
    let _ = fs::remove_file(&unaligned);
    let _ = fs::remove_file(&aligned);
    let _ = fs::remove_file(android_out.join(format!("{stem}.apk.idsig")));

    verify_apk_contents(&final_apk)?;

    let size_mb = fs::metadata(&final_apk)?.len() as f64 / (1024.0 * 1024.0);
    println!(
        "package: ready -> {} ({size_mb:.1} MB)\n  install: adb install -r {}",
        final_apk.display(),
        final_apk.display()
    );
    Ok(())
}

#[derive(Debug, Default)]
struct InjectStats {
    asset_entries: usize,
    asset_bytes: u64,
}

fn is_apk_signature_entry(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("META-INF/") else {
        return false;
    };
    if rest.contains('/') {
        return false;
    }
    let upper = rest.to_ascii_uppercase();
    upper == "MANIFEST.MF"
        || upper.ends_with(".SF")
        || upper.ends_with(".RSA")
        || upper.ends_with(".DSA")
        || upper.ends_with(".EC")
}

/// Returns true if a relative path must never appear in a release bundle.
fn is_forbidden_release_path(rel: &str) -> bool {
    let normalized = rel.replace('\\', "/");
    let lower = normalized.to_ascii_lowercase();
    lower == "config.toml"
        || lower.ends_with("/config.toml")
        || lower.starts_with("legacy/")
        || lower.contains("/legacy/")
        || lower.starts_with("keys/")
        || lower.contains("/keys/")
        || lower.ends_with(".secret")
}

fn collect_files_recursive(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("read dir {}", dir.display()))?
        .collect::<io::Result<Vec<_>>>()?
        .into_iter()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_files_recursive(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .with_context(|| format!("strip prefix {}", root.display()))?
                .to_string_lossy()
                .replace('\\', "/");
            if is_forbidden_release_path(&rel) {
                bail!("refusing to package forbidden file: {rel}");
            }
            out.push((rel, path));
        }
    }
    Ok(())
}

fn inject_assets_into_apk(
    base_apk: &Path,
    assets_dir: &Path,
    output_apk: &Path,
) -> Result<InjectStats> {
    let input_file =
        File::open(base_apk).with_context(|| format!("open base APK {}", base_apk.display()))?;
    let mut archive =
        ZipArchive::new(input_file).with_context(|| format!("read ZIP {}", base_apk.display()))?;

    let out_file =
        File::create(output_apk).with_context(|| format!("create {}", output_apk.display()))?;
    let mut writer = ZipWriter::new(out_file);

    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i)?;
        let name = entry.name().to_owned();
        if is_apk_signature_entry(&name) || name.starts_with(APK_ASSET_PREFIX) {
            continue;
        }
        if is_forbidden_release_path(&name) {
            bail!("base APK contains forbidden entry: {name}");
        }
        writer
            .raw_copy_file(entry)
            .with_context(|| format!("copy APK entry {name}"))?;
    }

    let mut files = Vec::new();
    collect_files_recursive(assets_dir, assets_dir, &mut files)?;
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut stats = InjectStats::default();

    for (rel, path) in files {
        let entry_name = format!("{APK_ASSET_PREFIX}{rel}");
        writer
            .start_file(&entry_name, stored)
            .with_context(|| format!("start ZIP entry {entry_name}"))?;
        let mut src = File::open(&path).with_context(|| format!("open {}", path.display()))?;
        let copied = io::copy(&mut src, &mut writer)
            .with_context(|| format!("write ZIP entry {entry_name}"))?;
        stats.asset_entries += 1;
        stats.asset_bytes += copied;
    }

    writer.finish().context("finalize output APK")?;
    Ok(stats)
}

fn verify_apk_contents(apk: &Path) -> Result<()> {
    let file = File::open(apk).with_context(|| format!("open {}", apk.display()))?;
    let mut archive = ZipArchive::new(file)?;
    let mut stored_assets = 0usize;
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i)?;
        let name = entry.name();
        if is_forbidden_release_path(name) {
            bail!("forbidden entry leaked into final APK: {name}");
        }
        if name.starts_with(APK_ASSET_PREFIX) && !entry.is_dir() {
            if entry.compression() != CompressionMethod::Stored {
                bail!(
                    "APK asset {name} is compressed ({:?}), expected Stored",
                    entry.compression()
                );
            }
            stored_assets += 1;
        }
    }
    if stored_assets == 0 {
        bail!("final APK contains zero {APK_ASSET_PREFIX}** entries");
    }
    Ok(())
}

fn find_newest_apk(dir: &Path) -> Result<PathBuf> {
    let mut apks: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("read {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|ext| ext == "apk"))
        .collect();
    if apks.is_empty() {
        bail!("no `.apk` found in {}", dir.display());
    }
    apks.sort_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok());
    Ok(apks.pop().expect("non-empty apks"))
}

// ---------------------------------------------------------------------------
// Android SDK tool & keystore discovery
// ---------------------------------------------------------------------------

struct SigningConfig {
    keystore: PathBuf,
    alias: String,
    password: String,
}

fn resolve_android_signing(opts: &PackageArgs) -> Result<SigningConfig> {
    if let Some(keystore) = &opts.keystore {
        let alias = opts
            .key_alias
            .clone()
            .context("--keystore requires --key-alias <alias>")?;
        let password = opts
            .keystore_password
            .clone()
            .context("--keystore requires --keystore-password or NSH_KEYSTORE_PASSWORD")?;
        return Ok(SigningConfig {
            keystore: keystore.clone(),
            alias,
            password,
        });
    }

    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .context("cannot locate home directory for debug.keystore")?;
    let debug_ks = home.join(".android").join("debug.keystore");
    if !debug_ks.is_file() {
        if let Some(parent) = debug_ks.parent() {
            fs::create_dir_all(parent)?;
        }
        println!(
            "package: generating debug keystore at {}",
            debug_ks.display()
        );
        let status = Command::new("keytool")
            .args(["-genkeypair", "-v", "-keystore"])
            .arg(&debug_ks)
            .args([
                "-storepass",
                "android",
                "-alias",
                "androiddebugkey",
                "-keypass",
                "android",
                "-keyalg",
                "RSA",
                "-keysize",
                "2048",
                "-validity",
                "10000",
                "-dname",
                "CN=Android Debug,O=Android,C=US",
            ])
            .status()
            .context("run `keytool` to create debug.keystore (pass --keystore to use your own)")?;
        if !status.success() {
            bail!("`keytool` failed creating {}", debug_ks.display());
        }
    }
    Ok(SigningConfig {
        keystore: debug_ks,
        alias: "androiddebugkey".to_owned(),
        password: "android".to_owned(),
    })
}

fn command_for_tool(tool: &Path) -> Command {
    if cfg!(windows)
        && tool
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"))
    {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C"]).arg(tool);
        cmd
    } else {
        Command::new(tool)
    }
}

fn find_android_build_tool(name: &str) -> Result<PathBuf> {
    let candidates: &[&str] = if cfg!(windows) {
        if name == "apksigner" {
            &["apksigner.bat", "apksigner.exe"]
        } else {
            &["zipalign.exe"]
        }
    } else {
        &[name]
    };

    // 1. Check SDK roots (ANDROID_HOME, ANDROID_SDK_ROOT, or parent of `adb` on PATH).
    let mut sdk_roots: Vec<PathBuf> = Vec::new();
    for env_key in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Ok(val) = std::env::var(env_key)
            && !val.trim().is_empty()
        {
            sdk_roots.push(PathBuf::from(val));
        }
    }
    if let Some(adb) = find_on_path(if cfg!(windows) { "adb.exe" } else { "adb" })
        && let Some(sdk) = adb.parent().and_then(Path::parent)
    {
        sdk_roots.push(sdk.to_path_buf());
    }

    for sdk in sdk_roots {
        let bt = sdk.join("build-tools");
        let Ok(read_dir) = fs::read_dir(&bt) else {
            continue;
        };
        let mut versions: Vec<PathBuf> = read_dir
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_dir())
            .collect();
        versions.sort();
        for ver_dir in versions.into_iter().rev() {
            for bin in candidates {
                let path = ver_dir.join(bin);
                if path.is_file() {
                    return Ok(path);
                }
            }
        }
    }

    // 2. Fall back to PATH.
    for bin in candidates {
        if let Some(found) = find_on_path(bin) {
            return Ok(found);
        }
    }

    bail!(
        "`{name}` not found; install Android SDK build-tools and set ANDROID_HOME \
         (or add build-tools to PATH)"
    )
}

fn find_on_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join(bin))
        .find(|candidate| candidate.is_file())
}

// ---------------------------------------------------------------------------
// Desktop packaging
// ---------------------------------------------------------------------------

fn package_desktop(opts: &PackageArgs) -> Result<()> {
    let nsh_out = PathBuf::from(".nsh/out");
    if !opts.skip_build {
        println!(
            "package: running `nsh package --target {} -o {}`",
            opts.target,
            nsh_out.display()
        );
        let status = Command::new("nsh")
            .args(["package", "--target", &opts.target, "-o"])
            .arg(&nsh_out)
            .status()
            .with_context(|| format!("run `nsh package --target {}`", opts.target))?;
        if !status.success() {
            bail!("`nsh package --target {}` failed", opts.target);
        }
    }

    let target_out = opts.out_dir.join(&opts.target);
    if target_out.exists() {
        fs::remove_dir_all(&target_out)?;
    }
    fs::create_dir_all(&target_out)?;
    copy_dir_recursive(&nsh_out, &target_out)?;

    let assets_dest = if opts.target == "macos" {
        let app_bundle = fs::read_dir(&target_out)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .find(|p| p.extension().is_some_and(|ext| ext == "app"))
            .context("no `.app` bundle found in macOS output")?;
        app_bundle.join("Contents/Resources/ryza-assets")
    } else {
        target_out.join("assets")
    };
    copy_dir_recursive(&opts.assets, &assets_dest)?;

    println!(
        "package: desktop bundle ready -> {} (assets at {})",
        target_out.display(),
        assets_dest.display()
    );
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if is_forbidden_release_path(&name_str) {
            continue;
        }
        let target = dst.join(&name);
        if path.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else if path.is_file() {
            fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn forbidden_release_paths_reject_secrets_and_dev_config() {
        assert!(is_forbidden_release_path("Config.toml"));
        assert!(is_forbidden_release_path("sub/Config.toml"));
        assert!(is_forbidden_release_path("legacy/src/app.ts"));
        assert!(is_forbidden_release_path("keys/release.secret"));
        assert!(!is_forbidden_release_path("data/game-content.json"));
        assert!(!is_forbidden_release_path("spine/ryza.skel"));
    }

    #[test]
    fn inject_assets_into_apk_appends_stored_entries_and_strips_old_signatures() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base_apk = dir.path().join("base.apk");
        let assets = dir.path().join(".assets");
        let out_apk = dir.path().join("out.apk");

        // Build a mock base APK with a manifest, native lib, and old signature.
        {
            let f = File::create(&base_apk).expect("create base");
            let mut w = ZipWriter::new(f);
            let deflated =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            w.start_file("AndroidManifest.xml", deflated).expect("mf");
            w.write_all(b"manifest").expect("write mf");
            w.start_file("lib/arm64-v8a/libnsh.so", stored).expect("so");
            w.write_all(b"ELF").expect("write so");
            w.start_file("META-INF/CERT.SF", deflated).expect("sf");
            w.write_all(b"old-sig").expect("write sf");
            w.finish().expect("finish base");
        }

        // Build mock `.assets/`.
        fs::create_dir_all(assets.join("data")).expect("mkdir");
        fs::write(assets.join("data/game-content.json"), br#"{"hello":1}"#).expect("write");

        let stats = inject_assets_into_apk(&base_apk, &assets, &out_apk).expect("inject");
        assert_eq!(stats.asset_entries, 1);
        verify_apk_contents(&out_apk).expect("verify");

        let mut archive = ZipArchive::new(File::open(&out_apk).expect("open out")).expect("zip");
        assert!(archive.by_name("AndroidManifest.xml").is_ok());
        assert!(archive.by_name("lib/arm64-v8a/libnsh.so").is_ok());
        assert!(archive.by_name("META-INF/CERT.SF").is_err());
        let asset = archive
            .by_name("assets/ryza/data/game-content.json")
            .expect("injected asset");
        assert_eq!(asset.compression(), CompressionMethod::Stored);
    }
}
