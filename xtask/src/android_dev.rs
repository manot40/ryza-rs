//! `cargo xtask push-assets-android`
//!
//! One-time incremental sync of `./.assets/` to the Android app's
//! `filesDir/assets` via `adb push --sync`, keeping dev APKs thin
//! (~15 MB) and rebuilds instant. Needs a connected device/emulator
//! with USB debugging; fails with an actionable message otherwise.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

pub fn run(assets: &Path, package: &str) -> Result<()> {
    if !assets.is_dir() {
        bail!(
            "assets dir {} missing; run `cargo xtask import-legacy --from ./legacy` first",
            assets.display()
        );
    }
    let adb_version = Command::new("adb")
        .arg("version")
        .output()
        .context("`adb` not found on PATH; install the Android SDK platform-tools")?;
    if !adb_version.status.success() {
        bail!("`adb version` failed; check your Android SDK installation");
    }
    let remote = format!("/sdcard/Android/data/{package}/files/assets");
    println!(
        "push-assets-android: adb push --sync {} -> {remote}",
        assets.display()
    );
    let status = Command::new("adb")
        .args(["push", "--sync"])
        .arg(assets)
        .arg(&remote)
        .status()
        .context("run `adb push`")?;
    if !status.success() {
        bail!(
            "adb push failed (device connected and authorized? run `adb devices`); \
             note the app must have been installed once so filesDir exists"
        );
    }
    println!("push-assets-android: done");
    Ok(())
}
