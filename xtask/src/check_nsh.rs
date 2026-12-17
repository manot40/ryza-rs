//! `cargo xtask check-nsh`: preflight that the `nsh` CLI and every NSH crate in the
//! lockfiles are one version.
//!
//! NSH requires a single version across the CLI and all `nsh-*` crates. The CLI's generated
//! `.nsh/rust-describe` workspace pins `nsh-core = "=<cli>"`, but third-party nshm (e.g.
//! `nsh-icon` 0.2.5: `nsh-core >=0.7`) have open-ended requirements, so a CLI older than the
//! newest crates.io release resolves a second `nsh-core` and `nsh check` fails with
//! `Registry` type mismatches. This check turns that into an actionable message.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// One `[[package]]` entry of a `Cargo.lock`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LockedPackage {
    name: String,
    version: String,
}

/// The version in `nsh --version` output (`nsh 0.10.0 (138a434)`).
fn parse_cli_version(output: &str) -> Option<String> {
    let mut words = output.split_whitespace();
    (words.next()? == "nsh").then_some(())?;
    words.next().map(str::to_owned)
}

/// `name`/`version` of every registry `[[package]]` in `Cargo.lock` text.
///
/// Path and workspace packages (no `source`, e.g. the generated `nsh-app-*` crates and
/// locally installed nshm) are skipped: only crates.io versions can drift from the CLI.
fn parse_lock(text: &str) -> Vec<LockedPackage> {
    let mut packages = Vec::new();
    let mut current: Option<(Option<String>, Option<String>, bool)> = None;
    let mut flush = |entry: Option<(Option<String>, Option<String>, bool)>| {
        if let Some((Some(name), Some(version), true)) = entry {
            packages.push(LockedPackage { name, version });
        }
    };
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            flush(current.take());
            if line == "[[package]]" {
                current = Some((None, None, false));
            }
        } else if let Some((name, version, registry)) = current.as_mut() {
            if let Some(value) = quoted_value(line, "name") {
                *name = Some(value.to_owned());
            } else if let Some(value) = quoted_value(line, "version") {
                *version = Some(value.to_owned());
            } else if let Some(value) = quoted_value(line, "source") {
                *registry = value.starts_with("registry+");
            }
        }
    }
    flush(current);
    packages
}

/// `"value"` of a `key = "value"` line.
fn quoted_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.strip_prefix(key)?
        .trim_start()
        .strip_prefix('=')?
        .trim()
        .strip_prefix('"')?
        .strip_suffix('"')
}

/// Names of the nshm packages in `nsh.lock` (they version independently of NSH).
fn nshm_names(nsh_lock: &str) -> Result<Vec<String>> {
    let json: serde_json::Value = serde_json::from_str(nsh_lock).context("parsing nsh.lock")?;
    Ok(json["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|package| package["name"].as_str().map(str::to_owned))
        .collect())
}

/// Every NSH crate in `lock` (labelled `label`) whose version is not `cli`.
fn mismatches(label: &str, lock: &[LockedPackage], cli: &str, nshms: &[String]) -> Vec<String> {
    lock.iter()
        .filter(|package| package.name.starts_with("nsh-") && !nshms.contains(&package.name))
        .filter(|package| package.version != cli)
        .map(|package| {
            format!(
                "{label}: {} {} (CLI is {cli})",
                package.name, package.version
            )
        })
        .collect()
}

fn read_lock(path: &Path) -> Result<Vec<LockedPackage>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(parse_lock(&text))
}

pub fn run() -> Result<()> {
    let output = Command::new("nsh")
        .arg("--version")
        .output()
        .context("running `nsh --version` (is the NSH CLI installed and on PATH?)")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let cli = parse_cli_version(&stdout)
        .with_context(|| format!("unexpected `nsh --version` output: {stdout:?}"))?;

    let nshms = match std::fs::read_to_string("nsh.lock") {
        Ok(text) => nshm_names(&text)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error).context("reading nsh.lock"),
    };

    let mut problems = mismatches(
        "Cargo.lock",
        &read_lock(Path::new("Cargo.lock"))?,
        &cli,
        &nshms,
    );
    let describe = Path::new(".nsh/rust-describe/Cargo.lock");
    if describe.exists() {
        problems.extend(mismatches(
            ".nsh/rust-describe/Cargo.lock",
            &read_lock(describe)?,
            &cli,
            &nshms,
        ));
    }

    if problems.is_empty() {
        println!("nsh {cli}: CLI and all NSH crates agree");
        return Ok(());
    }
    bail!(
        "NSH crates disagree with the `nsh` CLI ({cli}):\n  {}\n\nFix: run `nsh upgrade` so the CLI is the newest release, then set the workspace pins \
         (`nsh-core` in Cargo.toml, `nsh-platform-*` in ext/avatar/Cargo.toml) to `=<that version>`, \
         run `cargo update -p nsh-core`, and delete `.nsh/rust-describe/Cargo.lock` if it still lists another version.",
        problems.join("\n  ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCK: &str = r#"
version = 4

[[package]]
name = "nsh-core"
version = "0.10.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "nsh-icon"
version = "0.2.5"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "nsh-core 0.10.0",
]

[[package]]
name = "nsh-app-core-024b9822-describe"
version = "0.0.0"

[[package]]
name = "serde"
version = "1.0.228"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;

    fn pkg(name: &str, version: &str) -> LockedPackage {
        LockedPackage {
            name: name.to_owned(),
            version: version.to_owned(),
        }
    }

    #[test]
    fn cli_version_is_read_from_nsh_version_output() {
        assert_eq!(
            parse_cli_version("nsh 0.10.0 (138a434)\n").as_deref(),
            Some("0.10.0")
        );
        assert_eq!(parse_cli_version("cargo 1.100.0"), None);
    }

    #[test]
    fn lock_parser_keeps_registry_packages_and_skips_path_packages_and_dependency_lines() {
        assert_eq!(
            parse_lock(LOCK),
            vec![
                pkg("nsh-core", "0.10.0"),
                pkg("nsh-icon", "0.2.5"),
                pkg("serde", "1.0.228"),
            ]
        );
    }

    #[test]
    fn matching_nsh_crates_and_independent_nshm_pass() {
        let lock = parse_lock(LOCK);
        let problems = mismatches("Cargo.lock", &lock, "0.10.0", &["nsh-icon".to_owned()]);
        assert_eq!(problems, Vec::<String>::new());
    }

    #[test]
    fn a_second_nsh_core_newer_than_the_cli_is_reported() {
        let lock = vec![pkg("nsh-core", "0.9.0"), pkg("nsh-core", "0.10.0")];
        let problems = mismatches("describe", &lock, "0.9.0", &[]);
        assert_eq!(
            problems,
            vec!["describe: nsh-core 0.10.0 (CLI is 0.9.0)".to_owned()]
        );
    }

    #[test]
    fn nshm_names_come_from_nsh_lock_packages() {
        let names = nshm_names(
            r#"{"version":2,"packages":[{"name":"nsh-icon"},{"name":"nsh-icon-lucide"}]}"#,
        )
        .unwrap();
        assert_eq!(names, vec!["nsh-icon", "nsh-icon-lucide"]);
    }
}
