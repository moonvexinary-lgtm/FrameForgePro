//! The model store: one content-addressed folder for every model's weights.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{FileProbe, RuntimeProbe};
    use std::fs;

    /// The SHA-256 of "abc" (FIPS 180-4), the stand-in weight used throughout.
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frameforge-roto-store-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// Write "abc" where the downloader would have put `model`'s file.
    fn downloaded(store: &ModelStore, model: &str, file: &str) -> PathBuf {
        let path = store.incoming(model, file);
        fs::create_dir_all(path.parent().expect("a parent")).expect("incoming dir");
        fs::write(&path, b"abc").expect("write the download");
        path
    }

    #[test]
    fn a_verified_download_is_filed_by_digest_with_its_provenance() {
        let root = temp("admit");
        let store = ModelStore::new(&root);
        let incoming = downloaded(&store, "xmem", "XMem.pth");
        assert_eq!(incoming, root.join(".incoming").join("xmem").join("XMem.pth"));

        let stored = store.admit("xmem", &incoming, ABC, 1_800_000_000, Admit::Move).expect("admit the verified file");
        assert_eq!(stored, root.join("ba7816bf8f01cfea").join("XMem.pth"), "filed under the digest's first 16 hex digits");
        assert_eq!(fs::read(&stored).expect("the stored file"), b"abc");
        assert!(!incoming.exists(), "the download was moved, not copied");

        let manifest = ModelStore::new(&root).manifest().expect("the manifest reads back");
        assert_eq!(manifest.version, MANIFEST_VERSION);
        assert_eq!(
            manifest.files,
            vec![StoredFile {
                sha256: ABC.to_string(),
                file: "XMem.pth".to_string(),
                size: 3,
                models: vec!["xmem".to_string()],
                url: "https://github.com/hkchengrex/XMem/releases/download/v1.0/XMem.pth".to_string(),
                licence: "MIT".to_string(),
                consented_unix: 1_800_000_000,
            }]
        );
        assert!(root.join("manifest.json").is_file());
    }

    #[test]
    fn the_probe_finds_stored_weights_and_still_finds_a_legacy_model_folder() {
        let root = temp("probe");
        let store = ModelStore::new(&root);
        let incoming = downloaded(&store, "xmem", "XMem.pth");
        let stored = store.admit("xmem", &incoming, ABC, 1, Admit::Move).expect("admit");
        let probe = FileProbe::new(&root);
        assert_eq!(probe.found_weights("xmem"), vec![stored.clone()]);
        assert!(probe.is_installed("xmem"));

        // An install from before the store keeps working.
        let legacy = root.join("cutie-base").join("cutie-base-mega.pth");
        fs::create_dir_all(legacy.parent().expect("parent")).expect("legacy dir");
        fs::write(&legacy, b"old").expect("legacy file");
        assert_eq!(probe.found_weights("cutie-base"), vec![legacy]);

        // A manifest entry whose file was deleted by hand is not an install.
        fs::remove_file(&stored).expect("delete the blob");
        assert!(!probe.is_installed("xmem"));
    }

    #[test]
    fn the_same_bytes_are_stored_once_and_kept_until_no_model_uses_them() {
        let root = temp("shared");
        let store = ModelStore::new(&root);
        let first = store.admit("xmem", &downloaded(&store, "xmem", "XMem.pth"), ABC, 1, Admit::Move).expect("admit xmem");
        let second_download = downloaded(&store, "cutie-base", "cutie-base-mega.pth");
        let second = store.admit("cutie-base", &second_download, ABC, 2, Admit::Move).expect("admit the same bytes for cutie");
        assert_eq!(second, first, "a digest already in the store is not stored twice");
        assert!(!second_download.exists(), "the duplicate download is discarded");
        let manifest = store.manifest().expect("manifest");
        assert_eq!(manifest.files.len(), 1);
        assert_eq!(manifest.files[0].models, vec!["xmem".to_string(), "cutie-base".to_string()]);
        assert_eq!(FileProbe::new(&root).found_weights("cutie-base"), vec![first.clone()]);

        assert_eq!(store.release("xmem").expect("release xmem"), Vec::<PathBuf>::new(), "cutie still uses the file");
        assert!(first.is_file());
        assert_eq!(store.release("cutie-base").expect("release cutie"), vec![first.clone()]);
        assert!(!first.exists(), "the last user's release deletes the file");
        assert!(store.manifest().expect("manifest").files.is_empty());
    }

    #[test]
    fn a_user_supplied_file_is_copied_in_and_left_where_the_user_had_it() {
        let root = temp("copy");
        let elsewhere = temp("copy-source").join("my-xmem.pth");
        fs::write(&elsewhere, b"abc").expect("the user's file");
        let stored = ModelStore::new(&root).admit("xmem", &elsewhere, ABC, 5, Admit::Copy).expect("admit a copy");
        assert_eq!(stored, root.join("ba7816bf8f01cfea").join("XMem.pth"), "stored under the catalogue's file name");
        assert!(elsewhere.is_file(), "the user's own file is not moved");
    }

    #[test]
    fn admission_refuses_a_bad_digest_a_wrong_size_an_unknown_model_or_an_unreadable_manifest() {
        let root = temp("refuse");
        let store = ModelStore::new(&root);
        let incoming = downloaded(&store, "xmem", "XMem.pth");
        assert!(matches!(store.admit("xmem", &incoming, "not-a-digest", 1, Admit::Move), Err(StoreError::BadDigest(_))));
        assert!(matches!(store.admit("no-such-model", &incoming, ABC, 1, Admit::Move), Err(StoreError::UnknownModel(_))));
        // MODNet's catalogue size is 25,888,640 bytes; three bytes are not its file.
        let modnet = downloaded(&store, "modnet", "model.onnx");
        assert!(matches!(store.admit("modnet", &modnet, ABC, 1, Admit::Move), Err(StoreError::SizeMismatch { .. })));

        fs::write(root.join("manifest.json"), b"{ not json").expect("corrupt manifest");
        assert!(matches!(store.manifest(), Err(StoreError::Manifest(_))));
        assert!(matches!(store.admit("xmem", &incoming, ABC, 1, Admit::Move), Err(StoreError::Manifest(_))));
        assert!(incoming.is_file(), "a refused admission leaves the download in place");
    }

    #[test]
    fn an_install_plan_downloads_into_the_stores_incoming_folder() {
        let root = Path::new("C:\\models");
        let plan = crate::models::install_plan("cutie-base", root, false).expect("Cutie is installable");
        assert_eq!(plan.steps[0].destination, ModelStore::new(root).incoming("cutie-base", "cutie-base-mega.pth"));
        assert_eq!(plan.install_root, root);
    }
}
