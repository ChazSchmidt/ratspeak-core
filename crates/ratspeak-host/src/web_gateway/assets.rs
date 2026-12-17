//! A versioned, self-contained Messenger bundle. The gateway never serves an
//! arbitrary filesystem directory or depends on a sibling checkout at runtime.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use ratspeak_api::browser::BrowserAccessSettings;
use serde::Deserialize;

const MAX_BUNDLE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_FILES: usize = 512;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u8,
    api: String,
    messenger_version: String,
    files: BTreeMap<String, String>,
}

pub(super) struct Asset {
    pub data: Arc<[u8]>,
    pub mime: String,
}

pub(super) struct Assets {
    pub version: String,
    files: BTreeMap<String, Asset>,
}

impl Assets {
    pub(super) fn load(settings: &BrowserAccessSettings) -> Result<Self, &'static str> {
        let directory = match &settings.assets_directory {
            Some(path) => PathBuf::from(path),
            None => installed_bundle().ok_or(
                "Install the Messenger web bundle or select its directory in Browser access",
            )?,
        };
        Self::from_directory(&directory)
    }

    pub(super) fn from_directory(directory: &Path) -> Result<Self, &'static str> {
        let root = directory
            .canonicalize()
            .map_err(|_| "The Messenger web bundle could not be opened")?;
        let manifest_path = root.join("ratspeak-web.json");
        if std::fs::metadata(&manifest_path)
            .map_err(|_| "The Messenger web bundle manifest is missing")?
            .len()
            > 128 * 1024
        {
            return Err("The Messenger web bundle manifest is too large");
        }
        let manifest: Manifest = serde_json::from_slice(
            &std::fs::read(manifest_path)
                .map_err(|_| "The Messenger web bundle manifest could not be read")?,
        )
        .map_err(|_| "The Messenger web bundle manifest is invalid")?;
        if manifest.format != 1 || manifest.api != ratspeak_api::API_VERSION.to_string() {
            return Err("The Messenger web bundle needs an update for this Network API");
        }
        if manifest.files.len() > MAX_FILES
            || !manifest.files.contains_key("index.html")
            || manifest.messenger_version.len() > 64
            || manifest.messenger_version.is_empty()
        {
            return Err("The Messenger web bundle manifest is incomplete");
        }
        let mut total = 0u64;
        let mut files = BTreeMap::new();
        for (name, expected) in manifest.files {
            if !safe_name(&name) {
                return Err("The Messenger web bundle contains an invalid path");
            }
            let path = root
                .join(&name)
                .canonicalize()
                .map_err(|_| "A Messenger web asset is missing")?;
            if !path.starts_with(&root) {
                return Err("A Messenger web asset is outside its bundle");
            }
            let metadata =
                std::fs::metadata(&path).map_err(|_| "A Messenger web asset could not be read")?;
            if !metadata.is_file() {
                return Err("A Messenger web asset is not a file");
            }
            total = total
                .checked_add(metadata.len())
                .ok_or("The Messenger web bundle is too large")?;
            if total > MAX_BUNDLE_BYTES {
                return Err("The Messenger web bundle is too large");
            }
            let data =
                std::fs::read(&path).map_err(|_| "A Messenger web asset could not be read")?;
            if hex::encode(rns_crypto::sha::sha256(&data)) != expected {
                return Err("The Messenger web bundle changed; rebuild or reinstall it");
            }
            let mime = mime_guess::from_path(&name)
                .first_or_octet_stream()
                .to_string();
            files.insert(
                name,
                Asset {
                    data: Arc::from(data),
                    mime,
                },
            );
        }
        Ok(Self {
            version: manifest.messenger_version,
            files,
        })
    }

    pub(super) fn get(&self, name: &str) -> Option<&Asset> {
        self.files.get(name)
    }
}

fn installed_bundle() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let parent = executable.parent()?;
    #[cfg_attr(windows, allow(unused_mut))]
    let mut candidates = vec![
        parent.join("messenger-web"),
        parent.join("resources/messenger-web"),
        parent.parent()?.join("Resources/messenger-web"),
    ];
    // macOS runs ratspeakd inside a nested helper app. Suite resources belong
    // to the outer Network app, before its signature is sealed.
    #[cfg(target_os = "macos")]
    candidates.extend(
        parent
            .ancestors()
            .take(6)
            .map(|path| path.join("Resources/messenger-web")),
    );
    #[cfg(target_os = "linux")]
    for name in ["Ratspeak Core", "ratspeak-core"] {
        candidates.push(parent.join("../lib").join(name).join("messenger-web"));
    }
    candidates
        .into_iter()
        .find(|path| path.join("ratspeak-web.json").is_file())
}

fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['\\', '\0', ':'])
        && !name.starts_with('/')
        && name
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
        && Path::new(name)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}
