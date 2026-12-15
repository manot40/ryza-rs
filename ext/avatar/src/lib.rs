//! Avatar stage crate. Stub for now: an empty native module so the
//! crate can be listed in `nsh.json` before the renderer exists —
//! registration grows when the stage component lands, not before.

/// Registered component name ("ryza.avatarStage").
pub const AVATAR_STAGE_NAME: &str = "ryza.avatarStage";

/// Home stage id, re-exported for the stage loader.
pub use shared::HOME_STAGE;

use nsh_core::prelude::*;

/// Empty registration until the stage component exists to register.
#[native_module("avatar")]
fn native(_registry: &mut Registry) {}

#[cfg(test)]
mod tests {
    #[test]
    fn stage_name_matches_spec() {
        assert_eq!(super::AVATAR_STAGE_NAME, "ryza.avatarStage");
    }
}
