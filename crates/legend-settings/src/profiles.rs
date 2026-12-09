use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::settings::{RecordingSettings, DEFAULT_FILENAME_TEMPLATE, LEGACY_FILENAME_TEMPLATE};

pub const SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_PROFILE: &str = "default";

#[derive(Debug, Error)]
pub enum SettingsError {
    #[error("Could not read or write settings: {0}")]
    Io(#[from] std::io::Error),
    #[error("Could not parse settings: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("Could not serialize settings: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error(
        "This profile file was written by a newer Legend (schema {found}, this build supports {supported})."
    )]
    UnsupportedSchema { found: u32, supported: u32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProfileStore {
    // Defaults let a pre-schema file (or a partially written older store) be
    // migrated instead of making the app fail to start with a parse error.
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub active_profile: String,
    #[serde(default)]
    pub profiles: BTreeMap<String, RecordingSettings>,
}

impl Default for ProfileStore {
    fn default() -> Self {
        let mut profiles = BTreeMap::new();
        profiles.insert(DEFAULT_PROFILE.to_string(), RecordingSettings::default());
        Self {
            schema_version: SCHEMA_VERSION,
            active_profile: DEFAULT_PROFILE.to_string(),
            profiles,
        }
    }
}

impl ProfileStore {
    pub fn load(path: &Path) -> Result<Self, SettingsError> {
        if !path.exists() {
            return Ok(Self::default());
        }

        let text = fs::read_to_string(path)?;
        let mut store: ProfileStore = toml::from_str(&text)?;

        if store.schema_version > SCHEMA_VERSION {
            return Err(SettingsError::UnsupportedSchema {
                found: store.schema_version,
                supported: SCHEMA_VERSION,
            });
        }

        // Migration hook. v1 is the first schema, so a missing/older value is
        // simply brought forward. Future migrations belong here.
        if store.schema_version < SCHEMA_VERSION {
            store.schema_version = SCHEMA_VERSION;
        }

        // 0.2 names recordings after their source by default. Migrate the old
        // default while leaving deliberately customized templates untouched.
        for profile in store.profiles.values_mut() {
            if profile.output.filename_template == LEGACY_FILENAME_TEMPLATE {
                profile.output.filename_template = DEFAULT_FILENAME_TEMPLATE.to_string();
            }
        }

        if store.profiles.is_empty() {
            store
                .profiles
                .insert(DEFAULT_PROFILE.to_string(), RecordingSettings::default());
        }

        if !store.profiles.contains_key(&store.active_profile) {
            if let Some(first) = store.profiles.keys().next().cloned() {
                store.active_profile = first;
            }
        }

        Ok(store)
    }

    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)?;
        // A process-unique temporary avoids two running instances sharing one
        // scratch file. Writing and renaming keeps a crash from truncating the
        // last good profile.
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("profiles.toml");
        let temporary = path.with_file_name(format!("{file_name}.{}.tmp", std::process::id()));
        fs::write(&temporary, text)?;

        // On macOS, rename atomically replaces an existing destination, so a
        // crash cannot leave a half-written profile behind.
        fs::rename(&temporary, path)?;
        Ok(())
    }

    pub fn active(&self) -> &RecordingSettings {
        self.profiles
            .get(&self.active_profile)
            .or_else(|| self.profiles.values().next())
            .expect("profile store always contains at least one profile")
    }

    pub fn active_mut(&mut self) -> &mut RecordingSettings {
        if !self.profiles.contains_key(&self.active_profile) {
            let name = self
                .profiles
                .keys()
                .next()
                .cloned()
                .unwrap_or_else(|| DEFAULT_PROFILE.to_string());
            self.active_profile = name;
        }
        self.profiles
            .get_mut(&self.active_profile)
            .expect("active profile was just ensured")
    }

    pub fn set_active(&mut self, name: &str) -> bool {
        if self.profiles.contains_key(name) {
            self.active_profile = name.to_string();
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "legend-profiles-{}-{}.toml",
            std::process::id(),
            name
        ))
    }

    #[test]
    fn defaults_round_trip() {
        let path = temp_path("round-trip");
        let _ = fs::remove_file(&path);

        let mut store = ProfileStore::default();
        store.active_mut().video.fps = 30;
        store.save(&path).unwrap();

        let loaded = ProfileStore::load(&path).unwrap();
        assert_eq!(loaded.schema_version, SCHEMA_VERSION);
        assert_eq!(loaded.active().video.fps, 30);
        assert_eq!(loaded.active_profile, DEFAULT_PROFILE);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn saving_twice_replaces_the_previous_profile() {
        let path = temp_path("save-twice");
        let _ = fs::remove_file(&path);

        let mut store = ProfileStore::default();
        store.active_mut().video.fps = 30;
        store.save(&path).unwrap();
        store.active_mut().video.fps = 60;
        store.save(&path).unwrap();

        let loaded = ProfileStore::load(&path).unwrap();
        assert_eq!(loaded.active().video.fps, 60);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn legacy_store_without_schema_fields_is_migrated() {
        let path = temp_path("legacy-empty");
        fs::write(&path, "").unwrap();

        let loaded = ProfileStore::load(&path).unwrap();
        assert_eq!(loaded.schema_version, SCHEMA_VERSION);
        assert!(loaded.profiles.contains_key(DEFAULT_PROFILE));
        assert_eq!(loaded.active_profile, DEFAULT_PROFILE);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn legacy_filename_default_is_migrated() {
        let path = temp_path("filename-migration");
        let _ = fs::remove_file(&path);

        let mut store = ProfileStore::default();
        store.active_mut().output.filename_template = LEGACY_FILENAME_TEMPLATE.into();
        store.save(&path).unwrap();

        let loaded = ProfileStore::load(&path).unwrap();
        assert_eq!(
            loaded.active().output.filename_template,
            DEFAULT_FILENAME_TEMPLATE
        );

        let _ = fs::remove_file(path);
    }

    #[test]
    fn newer_schema_is_rejected() {
        let path = temp_path("newer");
        let store = ProfileStore {
            schema_version: SCHEMA_VERSION + 1,
            ..ProfileStore::default()
        };
        store.save(&path).unwrap();

        let error = ProfileStore::load(&path).unwrap_err();
        assert!(matches!(error, SettingsError::UnsupportedSchema { .. }));

        let _ = fs::remove_file(path);
    }

    #[test]
    fn missing_active_profile_falls_back() {
        let path = temp_path("missing-active");
        let mut store = ProfileStore::default();
        store
            .profiles
            .insert("second".into(), RecordingSettings::default());
        store.active_profile = "gone".into();
        store.save(&path).unwrap();

        let loaded = ProfileStore::load(&path).unwrap();
        assert!(loaded.profiles.contains_key(&loaded.active_profile));

        let _ = fs::remove_file(path);
    }
}
