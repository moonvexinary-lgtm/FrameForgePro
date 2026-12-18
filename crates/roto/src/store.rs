//! The model store: one content-addressed folder for every model's weights.
//!
//! Layout, under one root (`%LOCALAPPDATA%\FrameForgePro\models` by default):
//!
//! ```text
//! <root>/.incoming/<model id>/<file>    where the downloader writes
//! <root>/<first 16 hex of SHA-256>/<file>  a verified file, stored once
//! <root>/manifest.json                   what is stored, for which models
//! ```
//!
//! A download lands in `.incoming`, is verified by the caller (against the
//! catalogue's published SHA-256, or pinned when there is none), and is then
//! [admitted](ModelStore::admit): moved under its digest and recorded in the
//! manifest with its size, the models using it, its source URL, its licence
//! and when the user consented. Bytes already in the store are never stored
//! twice, and a file is deleted only when the last model using it is
//! [released](ModelStore::release). The manifest is written atomically and
//! read strictly; an unreadable manifest refuses every change rather than
//! guessing. Nothing here downloads, starts a process or runs at launch.
//!
//! Installs from before the store (`<root>/<model id>/<file>`) are still
//! found by [`crate::engine::FileProbe`].

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::models::{WeightFile, find};

/// The only manifest version this build reads and writes.
pub const MANIFEST_VERSION: u64 = 1;

/// How many hex digits of the digest name a file's folder.
const PREFIX: usize = 16;

/// One stored file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredFile {
    /// Lower-case hex SHA-256 of the file's bytes.
    pub sha256: String,
    /// The file's name inside its digest folder.
    pub file: String,
    pub size: u64,
    /// Catalogue ids of the models using it, in the order they were added.
    pub models: Vec<String>,
    /// Where the first admitted copy came from (the catalogue URL).
    pub url: String,
    /// The SPDX id of the first model's licence.
    pub licence: String,
    /// When the user consented to fetching or adding it, in Unix seconds.
    pub consented_unix: u64,
}

/// Everything `manifest.json` holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u64,
    pub files: Vec<StoredFile>,
}

impl Default for Manifest {
    fn default() -> Self {
        Self { version: MANIFEST_VERSION, files: Vec::new() }
    }
}

/// How a verified file enters the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admit {
    /// A download in `.incoming`: moved, so no second copy is left behind.
    Move,
    /// A file the user picked elsewhere: copied, and left where it was.
    Copy,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum StoreError {
    #[error("{0}")]
    Io(String),
    #[error("the model store's manifest cannot be used: {0}")]
    Manifest(String),
    #[error("not a SHA-256 (64 hex digits): {0}")]
    BadDigest(String),
    #[error("'{0}' is not in the model catalogue")]
    UnknownModel(String),
    #[error("{file} is not one of {model}'s catalogue files")]
    NotInCatalogue { model: String, file: String },
    #[error("the file is {found} bytes, not the {expected} the catalogue lists")]
    SizeMismatch { expected: u64, found: u64 },
    #[error("the digest {found} is not the publisher's {expected}")]
    NotPublished { expected: String, found: String },
}

fn io(context: &str, error: std::io::Error) -> StoreError {
    StoreError::Io(format!("{context}: {error}"))
}

/// The store under one root folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelStore {
    root: PathBuf,
}

impl ModelStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where the downloader writes `model_id`'s `file_name` before it is
    /// verified.
    pub fn incoming(&self, model_id: &str, file_name: &str) -> PathBuf {
        self.root.join(".incoming").join(model_id).join(file_name)
    }

    /// Where a verified file with this digest is kept.
    pub fn blob_path(&self, sha256: &str, file_name: &str) -> PathBuf {
        self.root.join(&sha256[..PREFIX.min(sha256.len())]).join(file_name)
    }

    fn manifest_path(&self) -> PathBuf {
        self.root.join("manifest.json")
    }

    /// The manifest; an empty one when the store has never been written.
    pub fn manifest(&self) -> Result<Manifest, StoreError> {
        let text = match std::fs::read(self.manifest_path()) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Manifest::default()),
            Err(error) => return Err(io("cannot read manifest.json", error)),
        };
        let manifest: Manifest = serde_json::from_slice(&text).map_err(|error| StoreError::Manifest(error.to_string()))?;
        if manifest.version != MANIFEST_VERSION {
            return Err(StoreError::Manifest(format!("version {} is not {MANIFEST_VERSION}", manifest.version)));
        }
        for file in &manifest.files {
            if !is_digest(&file.sha256) || file.file.is_empty() || file.file.contains(['/', '\\']) || file.file.starts_with('.') {
                return Err(StoreError::Manifest(format!("a bad entry for {}", file.file)));
            }
        }
        Ok(manifest)
    }

    fn write_manifest(&self, manifest: &Manifest) -> Result<(), StoreError> {
        std::fs::create_dir_all(&self.root).map_err(|error| io("cannot create the store", error))?;
        let text = serde_json::to_vec_pretty(manifest).map_err(|error| StoreError::Manifest(error.to_string()))?;
        let temp = self.root.join("manifest.json.tmp");
        std::fs::write(&temp, text).map_err(|error| io("cannot write manifest.json", error))?;
        std::fs::rename(&temp, self.manifest_path()).map_err(|error| io("cannot replace manifest.json", error))
    }

    /// Put a verified file into the store for `model_id` and record it.
    /// `sha256` is the digest the caller measured and checked (against the
    /// catalogue's published digest, or the user's pin); the file is not
    /// hashed again here. For a catalogue file with a published digest, the
    /// size and digest must be the published ones. Returns the stored path.
    /// A refused admission leaves `source` untouched.
    pub fn admit(&self, model_id: &str, source: &Path, sha256: &str, consented_unix: u64, how: Admit) -> Result<PathBuf, StoreError> {
        let sha256 = sha256.trim().to_ascii_lowercase();
        if !is_digest(&sha256) {
            return Err(StoreError::BadDigest(sha256));
        }
        let model = find(model_id).ok_or_else(|| StoreError::UnknownModel(model_id.to_string()))?;
        let weights: Vec<&WeightFile> = model.versions.iter().flat_map(|version| version.weights.iter()).collect();
        let source_name = source.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_string();
        let weight = match weights.iter().find(|weight| weight.file_name() == source_name) {
            Some(weight) => *weight,
            None if weights.len() == 1 => weights[0],
            None => return Err(StoreError::NotInCatalogue { model: model.id.to_string(), file: source_name }),
        };
        let size = std::fs::metadata(source).map_err(|error| io(&format!("cannot read {}", source.display()), error))?.len();
        // Where the publisher's digest is known, its size and digest are the
        // file's identity: anything else is refused before it is filed.
        if let Some(published) = weight.sha256 {
            if let Some(expected) = weight.size_bytes
                && expected != size
            {
                return Err(StoreError::SizeMismatch { expected, found: size });
            }
            if published != sha256 {
                return Err(StoreError::NotPublished { expected: published.to_string(), found: sha256 });
            }
        }
        let mut manifest = self.manifest()?;

        let existing = manifest.files.iter().position(|file| file.sha256 == sha256);
        let file_name = existing.map_or_else(|| weight.file_name(), |index| manifest.files[index].file.clone());
        let destination = self.blob_path(&sha256, &file_name);
        if !destination.is_file() {
            let dir = destination.parent().unwrap_or(&self.root);
            std::fs::create_dir_all(dir).map_err(|error| io(&format!("cannot create {}", dir.display()), error))?;
            match how {
                Admit::Move => {
                    if std::fs::rename(source, &destination).is_err() {
                        // Another volume: copy, then drop the download.
                        std::fs::copy(source, &destination).map_err(|error| io("cannot store the file", error))?;
                        let _ = std::fs::remove_file(source);
                    }
                }
                Admit::Copy => {
                    std::fs::copy(source, &destination).map_err(|error| io("cannot store the file", error))?;
                }
            }
        } else if how == Admit::Move && source != destination {
            // The same bytes are already stored: the download is a duplicate.
            let _ = std::fs::remove_file(source);
        }

        match existing {
            Some(index) => {
                let entry = &mut manifest.files[index];
                if !entry.models.iter().any(|id| id == model.id) {
                    entry.models.push(model.id.to_string());
                }
            }
            None => manifest.files.push(StoredFile {
                sha256,
                file: file_name,
                size,
                models: vec![model.id.to_string()],
                url: weight.url.to_string(),
                licence: model.license.spdx.to_string(),
                consented_unix,
            }),
        }
        self.write_manifest(&manifest)?;
        Ok(destination)
    }

    /// The stored files `model_id` uses that are still on disk. Empty when
    /// the manifest is missing or unreadable.
    pub fn files_for(&self, model_id: &str) -> Vec<PathBuf> {
        let Ok(manifest) = self.manifest() else { return Vec::new() };
        manifest
            .files
            .iter()
            .filter(|file| file.models.iter().any(|id| id == model_id))
            .map(|file| self.blob_path(&file.sha256, &file.file))
            .filter(|path| path.is_file())
            .collect()
    }

    /// Stop `model_id` using its stored files; delete each file no other
    /// model uses. Returns the files deleted.
    pub fn release(&self, model_id: &str) -> Result<Vec<PathBuf>, StoreError> {
        let mut manifest = self.manifest()?;
        if !manifest.files.iter().any(|file| file.models.iter().any(|id| id == model_id)) {
            // Nothing to change: leave the store (or its absence) alone.
            return Ok(Vec::new());
        }
        let mut deleted = Vec::new();
        let mut kept = Vec::new();
        for mut file in std::mem::take(&mut manifest.files) {
            file.models.retain(|id| id != model_id);
            if file.models.is_empty() {
                let path = self.blob_path(&file.sha256, &file.file);
                match std::fs::remove_file(&path) {
                    Ok(()) => {
                        if let Some(dir) = path.parent() {
                            let _ = std::fs::remove_dir(dir);
                        }
                        deleted.push(path);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(io(&format!("cannot delete {}", path.display()), error)),
                }
            } else {
                kept.push(file);
            }
        }
        manifest.files = kept;
        self.write_manifest(&manifest)?;
        Ok(deleted)
    }
}

fn is_digest(text: &str) -> bool {
    text.len() == 64 && text.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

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
