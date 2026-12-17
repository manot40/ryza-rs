//! Crate-level tests: component name and the `.crf` module helpers behind `RyzaAvatar`.

use super::*;
use crate::crfstore::tests::{valid_crf_files, zip_from_files};

#[test]
fn stage_name_matches_spec() {
    assert_eq!(AVATAR_STAGE_NAME, "ryza.avatarStage");
}

#[test]
fn import_crf_into_returns_the_stored_outfit() {
    let temp = tempfile::tempdir().unwrap();
    let store = CrfStore::in_data_dir(temp.path());
    let archive = zip_from_files(&valid_crf_files("crf_custom_07"));

    let outfit = import_crf_into(&store, &archive).unwrap();

    assert_eq!(outfit.id, "crf_custom_07");
    assert_eq!(outfit.base, "crf_custom_07");
    assert!(outfit.added_at > 0.0, "added_at = {}", outfit.added_at);
}

#[test]
fn import_crf_into_rejects_an_invalid_archive_with_a_message() {
    let temp = tempfile::tempdir().unwrap();
    let store = CrfStore::in_data_dir(temp.path());

    let err = import_crf_into(&store, b"not a zip").unwrap_err();

    assert_ne!(err, "");
    assert_eq!(list_crfs_in(&store).unwrap(), Vec::new());
}

#[test]
fn list_crfs_in_lists_every_imported_outfit() {
    let temp = tempfile::tempdir().unwrap();
    let store = CrfStore::in_data_dir(temp.path());
    for base in ["crf_custom_01", "crf_custom_02"] {
        import_crf_into(&store, &zip_from_files(&valid_crf_files(base))).unwrap();
    }

    let mut ids: Vec<String> = list_crfs_in(&store)
        .unwrap()
        .into_iter()
        .map(|o| o.id)
        .collect();
    ids.sort();

    assert_eq!(ids, ["crf_custom_01", "crf_custom_02"]);
}

#[test]
fn delete_crf_in_reports_whether_the_outfit_existed() {
    let temp = tempfile::tempdir().unwrap();
    let store = CrfStore::in_data_dir(temp.path());
    import_crf_into(&store, &zip_from_files(&valid_crf_files("crf_custom_03"))).unwrap();

    assert_eq!(delete_crf_in(&store, "crf_custom_03"), Ok(true));
    assert_eq!(delete_crf_in(&store, "crf_custom_03"), Ok(false));
    assert_eq!(list_crfs_in(&store).unwrap(), Vec::new());
}

#[test]
fn delete_crf_in_rejects_a_path_traversal_id() {
    let temp = tempfile::tempdir().unwrap();
    let store = CrfStore::in_data_dir(temp.path());

    let result = delete_crf_in(&store, "../state");

    assert!(result.is_err(), "result = {result:?}");
}

#[test]
fn crf_outfit_from_manifest_entry_keeps_id_base_and_time() {
    let entry = CrfManifestEntry {
        id: "crf_x".into(),
        base: "crf_x_base".into(),
        imported: true,
        added_at: 1_700_000_000_123,
    };

    let outfit = CrfOutfit::from(&entry);

    assert_eq!(
        outfit,
        CrfOutfit {
            id: "crf_x".into(),
            base: "crf_x_base".into(),
            added_at: 1_700_000_000_123.0,
        }
    );
}

#[test]
fn rig_source_at_uses_the_given_asset_root() {
    let temp = tempfile::tempdir().unwrap();
    let mut source = rig_source_at(Some(temp.path()), Some(2048));

    // No index in the empty root: the skins index read fails as a missing asset.
    let err = source.load_skin("crf_skn_002_0001_99", None).err().unwrap();

    assert!(
        matches!(err, EngineError::Asset(shared::AssetError::NotFound(ref p)) if p == "_index/skins.json"),
        "err = {err:?}"
    );
}

#[test]
fn dev_data_dir_matches_core_state_dir_fallback() {
    assert_eq!(dev_data_dir_from(None), PathBuf::from(".ryza-data"));
    assert_eq!(dev_data_dir_from(Some("  ")), PathBuf::from(".ryza-data"));
    assert_eq!(
        dev_data_dir_from(Some(" /tmp/ryza/state ")),
        PathBuf::from("/tmp/ryza"),
        "RYZA_DATA_DIR names core's state dir; outfits sit beside it"
    );
    assert_eq!(dev_data_dir_from(Some("state")), PathBuf::from("state"));
}
