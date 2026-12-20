//! `cargo xtask` tooling.
//!
//! `anyhow` is used here because this is a binary; libraries use
//! `thiserror`, and this crate is never a library dependency.

mod android_dev;
mod check_nsh;
mod import_legacy;
mod migrate_locales;
mod package;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

fn usage() -> &'static str {
    "usage:\n  cargo xtask import-legacy --from <legacy-dir> [--assets <dir>] [--force]\n  cargo xtask migrate-locales --from <legacy-dir> [--out <locales-dir>] [--game-content-out <path>]\n  cargo xtask push-assets-android [--assets <dir>] [--package <android-id>] [--serial <adb-serial>]\n  cargo xtask package --target <windows|macos|linux|android> [--abi <abi>] [--assets <dir>] [--out <dir>] [--keystore <path> --key-alias <alias>] [--skip-build]\n  cargo xtask check-nsh"
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
}

fn require_from(args: &[String]) -> Result<PathBuf> {
    flag_value(args, "--from")
        .map(PathBuf::from)
        .with_context(|| format!("missing required --from <legacy-dir>\n{}", usage()))
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first() else {
        bail!("{}", usage());
    };
    match command.as_str() {
        "import-legacy" => {
            let from = require_from(&args)?;
            let assets = flag_value(&args, "--assets")
                .map_or_else(|| PathBuf::from(".assets"), PathBuf::from);
            import_legacy::run(&from, &assets, args.iter().any(|arg| arg == "--force"))
        }
        "migrate-locales" => {
            let from = require_from(&args)?;
            let out =
                flag_value(&args, "--out").map_or_else(|| PathBuf::from("locales"), PathBuf::from);
            let game_content_out = flag_value(&args, "--game-content-out").map_or_else(
                || PathBuf::from(".assets/data/game-content.json"),
                PathBuf::from,
            );
            migrate_locales::run(&from, &out, &game_content_out)
        }
        "push-assets-android" => {
            let assets = flag_value(&args, "--assets")
                .map_or_else(|| PathBuf::from(".assets"), PathBuf::from);
            let package =
                flag_value(&args, "--package").unwrap_or_else(|| "dev.manot40.ryzaai".to_owned());
            let serial = flag_value(&args, "--serial").or_else(|| flag_value(&args, "-s"));
            android_dev::run(&assets, &package, serial.as_deref())
        }
        "package" => package::run(&args),
        "check-nsh" => check_nsh::run(),
        "-h" | "--help" | "help" => {
            println!("{}", usage());
            Ok(())
        }
        other => bail!("unknown command {other:?}\n{}", usage()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}
