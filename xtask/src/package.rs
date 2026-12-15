//! `cargo xtask package` is not implemented yet: `nsh package` alone
//! would ship without the 633 MB asset pack (ZIP-`Stored` injection +
//! `zipalign` + `apksigner` still to build — see AGENTS.md baseline).

use anyhow::{Result, bail};

pub fn run(args: &[String]) -> Result<()> {
    let _ = args;
    bail!(
        "xtask package is not implemented yet (see AGENTS.md baseline); \
         import-legacy, migrate-locales, and push-assets-android are available"
    )
}
