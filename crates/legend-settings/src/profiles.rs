use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::settings::{
    LivePreset, RecordingSettings, DEFAULT_FILENAME_TEMPLATE, LEGACY_FILENAME_TEMPLATE,
};

/// Schema 4 adds live presets with a separate low-load live size, frame-rate
/// cap, adaptive bitrate, and the low-impact performance mode. Schema 5 adds
/// the recording AAC bitrate and the ProRes MOV codecs. Schema 6 adds the
/// session mode (record, stream, or both), the start delay, the recording
/// keyframe interval, the own-window hiding choice, and copy-path-on-finish.
/// Older files load with those defaults; older app builds refuse a newer
/// schema instead of silently dropping saved settings.
pub const SCHEMA_VERSION: u32 = 6;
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

        // Migration hook. v2 added live settings; v3 added live keyframe and
        // reconnect controls plus the low-impact mode; v4 added live presets
        // and adaptive bitrate; v5 added the recording AAC bitrate and the
        // ProRes MOV codecs; v6 adds session modes, the start delay, the
        // recording keyframe interval, and copy-path-on-finish. Serde defaults
        // keep older profiles valid without rewriting saved values.
        let from_schema = store.schema_version;
        if store.schema_version < SCHEMA_VERSION {
            store.schema_version = SCHEMA_VERSION;
        }

        // 0.2 names recordings after their source by default. Migrate the old
        // default while leaving deliberately customized templates untouched.
        for profile in store.profiles.values_mut() {
            if profile.output.filename_template == LEGACY_FILENAME_TEMPLATE {
                profile.output.filename_template = DEFAULT_FILENAME_TEMPLATE.to_string();
            }
            // An older profile with an explicit live bitrate keeps that value
            // in the Custom preset instead of having a new preset override it.
            if from_schema < 4 && profile.live.bitrate_kbps.is_some() {
                profile.live.preset = LivePreset::Custom;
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
        assert!(!loaded.active().live.enabled);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn schema_one_profile_loads_with_live_off() {
        let path = temp_path("v1-live");
        fs::write(
            &path,
            "schema_version = 1\nactive_profile = \"default\"\n\n[profiles.default.video]\nfps = 30\n",
        )
        .unwrap();

        let loaded = ProfileStore::load(&path).unwrap();
        assert_eq!(loaded.schema_version, SCHEMA_VERSION);
        assert_eq!(loaded.active().video.fps, 30);
        assert!(!loaded.active().live.enabled);
        assert_eq!(loaded.active().live.server_url, "");

        let _ = fs::remove_file(path);
    }

    #[test]
    fn schema_two_profile_keeps_live_and_defaults_new_fields() {
        let path = temp_path("v2-live");
        fs::write(
            &path,
            "schema_version = 2\nactive_profile = \"default\"\n\n[profiles.default.live]\nenabled = true\nserver_url = \"rtmps://ingest.example.com/live\"\nbitrate_kbps = 6000\naudio_bitrate_kbps = 192\n",
        )
        .unwrap();

        let loaded = ProfileStore::load(&path).unwrap();
        assert_eq!(loaded.schema_version, SCHEMA_VERSION);
        assert!(loaded.active().live.enabled);
        assert_eq!(
            loaded.active().live.server_url,
            "rtmps://ingest.example.com/live"
        );
        assert_eq!(loaded.active().live.bitrate_kbps, Some(6000));
        assert_eq!(loaded.active().live.preset, LivePreset::Custom);
        assert_eq!(loaded.active().live.resolution, crate::LiveResolution::P720);
        assert_eq!(loaded.active().live.fps, 30);
        assert!(loaded.active().live.adaptive_bitrate);
        assert_eq!(loaded.active().live.audio_bitrate_kbps, Some(192));
        assert_eq!(loaded.active().live.keyframe_interval_secs, 2);
        assert!(loaded.active().live.reconnect);
        assert!(!loaded.active().performance.low_impact);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn schema_three_profile_without_a_bitrate_override_uses_the_recommended_preset() {
        let path = temp_path("v3-live-preset");
        fs::write(
            &path,
            "schema_version = 3\nactive_profile = \"default\"\n\n[profiles.default.live]\nenabled = true\nserver_url = \"rtmps://ingest.example.com/live\"\nkeyframe_interval_secs = 3\nreconnect = false\n",
        )
        .unwrap();

        let loaded = ProfileStore::load(&path).unwrap();
        assert_eq!(loaded.schema_version, SCHEMA_VERSION);
        let live = &loaded.active().live;
        assert_eq!(live.preset, LivePreset::Recommended);
        assert_eq!(live.bitrate_kbps, None);
        assert_eq!(live.keyframe_interval_secs, 3);
        assert!(!live.reconnect);
        assert!(live.adaptive_bitrate);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn schema_five_profile_gains_session_and_capture_defaults() {
        let path = temp_path("v5-session");
        fs::write(
            &path,
            "schema_version = 5\nactive_profile = \"default\"\n\n[profiles.default.capture]\nhide_hud_from_capture = false\n\n[profiles.default.ui]\nshow_hud = false\n\n[profiles.default.live]\nenabled = true\nserver_url = \"rtmps://ingest.example.com/live\"\n",
        )
        .unwrap();

        let loaded = ProfileStore::load(&path).unwrap();
        assert_eq!(loaded.schema_version, SCHEMA_VERSION);
        let settings = loaded.active();
        assert_eq!(settings.session.mode, crate::SessionMode::Record);
        assert!(settings.capture.exclude_legend_windows);
        assert_eq!(settings.capture.countdown_secs, 0);
        assert_eq!(settings.video.keyframe_interval_secs, 2);
        assert!(!settings.ui.copy_path_on_finish);
        assert!(settings.live.enabled);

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
