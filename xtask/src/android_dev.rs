//! `cargo xtask push-assets-android`
//!
//! One-time incremental sync of `./.assets/` to the Android app's
//! `filesDir/assets` via `adb push --sync`, keeping dev APKs thin
//! (~15 MB) and rebuilds instant. Needs a connected device/emulator
//! with USB debugging; fails with an actionable message otherwise.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

fn collect_top_level_entries(assets: &Path) -> Result<Vec<PathBuf>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(assets)
        .with_context(|| format!("read assets dir {}", assets.display()))?
    {
        let entry = entry.with_context(|| format!("read entry in {}", assets.display()))?;
        entries.push(entry.path());
    }
    entries.sort();
    if entries.is_empty() {
        bail!(
            "assets dir {} is empty; run `cargo xtask import-legacy --from ./legacy` first",
            assets.display()
        );
    }
    Ok(entries)
}

fn adb_cmd(serial: Option<&str>) -> Command {
    let mut cmd = Command::new("adb");
    if let Some(serial) = serial {
        cmd.args(["-s", serial]);
    }
    cmd
}

/// Parses `adb devices -l` output into `(serial, details)` pairs for
/// authorized online devices (`state == "device"`).
fn parse_online_adb_devices(output: &str) -> Vec<(String, String)> {
    output
        .lines()
        .skip(1)
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('*') {
                return None;
            }
            let mut parts = trimmed.split_whitespace();
            let serial = parts.next()?;
            let state = parts.next()?;
            if state != "device" {
                return None;
            }
            let details: Vec<&str> = parts.collect();
            Some((serial.to_owned(), details.join(" ")))
        })
        .collect()
}

fn resolve_serial(explicit: Option<&str>) -> Result<Option<String>> {
    if let Some(serial) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(Some(serial.to_owned()));
    }
    if let Ok(env_serial) = std::env::var("ANDROID_SERIAL")
        && !env_serial.trim().is_empty()
    {
        return Ok(Some(env_serial.trim().to_owned()));
    }
    let output = Command::new("adb")
        .args(["devices", "-l"])
        .output()
        .context("run `adb devices -l`")?;
    if !output.status.success() {
        bail!("`adb devices -l` failed; check your Android SDK installation");
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let devices = parse_online_adb_devices(&stdout);
    match devices.as_slice() {
        [] => bail!("no authorized Android devices connected (run `adb devices`)"),
        [(serial, _)] => Ok(Some(serial.clone())),
        many => {
            let list = many
                .iter()
                .map(|(serial, details)| {
                    if details.is_empty() {
                        format!("  - {serial}")
                    } else {
                        format!("  - {serial}  ({details})")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            bail!(
                "multiple Android devices connected:\n{list}\n\
                 pass `--serial <serial>` (or set ANDROID_SERIAL), e.g.:\n  \
                 cargo xtask push-assets-android --serial {}",
                many[0].0
            );
        }
    }
}

pub fn run(assets: &Path, package: &str, serial: Option<&str>) -> Result<()> {
    if !assets.is_dir() {
        bail!(
            "assets dir {} missing; run `cargo xtask import-legacy --from ./legacy` first",
            assets.display()
        );
    }
    let entries = collect_top_level_entries(assets)?;
    let adb_version = Command::new("adb")
        .arg("version")
        .output()
        .context("`adb` not found on PATH; install the Android SDK platform-tools")?;
    if !adb_version.status.success() {
        bail!("`adb version` failed; check your Android SDK installation");
    }
    let serial = resolve_serial(serial)?;
    let staging = "/data/local/tmp/ryza-assets";
    let internal = format!("/data/user/0/{package}/files/assets");
    println!(
        "push-assets-android: adb{} push --sync {} ({} entries) -> {staging}",
        serial
            .as_deref()
            .map_or_else(String::new, |s| format!(" -s {s}")),
        assets.display(),
        entries.len()
    );
    let mkdir_status = adb_cmd(serial.as_deref())
        .args(["shell", "mkdir", "-p", staging])
        .status()
        .context("run `adb shell mkdir -p`")?;
    if !mkdir_status.success() {
        bail!("adb shell mkdir -p {staging} failed (device connected and authorized?)");
    }
    // Pass each top-level entry directly into the existing staging dir so
    // re-running `push-assets-android` updates in place instead of nesting
    // `.assets/` inside `ryza-assets/.assets/`.
    let push_status = adb_cmd(serial.as_deref())
        .args(["push", "--sync"])
        .args(&entries)
        .arg(staging)
        .status()
        .context("run `adb push`")?;
    if !push_status.success() {
        bail!("adb push failed (device connected and authorized? run `adb devices`)");
    }
    // Install into the debug app's private `files/assets` via `run-as` so the
    // app owns every file directly (Android 11+ FUSE denies `shell`-created
    // dirs under `/sdcard/Android/data/<pkg>`).
    println!("push-assets-android: installing into {internal} via run-as {package}");
    let install_cmd = format!(
        "tar -cf - -C {staging} . | run-as {package} sh -c 'mkdir -p files/assets && tar -xf - -C files/assets'"
    );
    let install_status = adb_cmd(serial.as_deref())
        .args(["shell", &install_cmd])
        .status()
        .context("install assets via `run-as`")?;
    if !install_status.success() {
        bail!(
            "failed to install assets into {internal} via `run-as {package}`; \
             make sure the debug APK is installed (`nsh dev --target android`)"
        );
    }
    println!("push-assets-android: done");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_online_adb_devices_keeps_only_authorized_devices() {
        let sample = "\
List of devices attached
emulator-5554          device product:sdk_gphone64 model:Pixel_8
R58M1234567            device usb:1-2 model:Galaxy_S24
0123456789ABCDEF       unauthorized usb:1-3
offline-dev            offline
";
        let devices = parse_online_adb_devices(sample);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].0, "emulator-5554");
        assert_eq!(devices[1].0, "R58M1234567");
    }
}
