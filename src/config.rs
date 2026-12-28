use crate::practice::TimingMargins;
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

#[allow(clippy::struct_field_names)] // midi_ prefix is meaningful, not redundant
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// Lowest MIDI note number your keyboard can send (e.g. 36 = C2 for 61-key).
    pub midi_low: u8,
    /// Highest MIDI note number your keyboard can send (e.g. 96 = C7 for 61-key).
    pub midi_high: u8,
    /// Substring of the MIDI input port name to connect to (`None` → first port).
    pub midi_port: Option<String>,
    /// Allowed timing error in the first timed practice stage, as a percentage
    /// of the time between two notes.
    #[serde(default = "default_timing_margin_start")]
    pub timing_margin_start: u8,
    /// The same for the last timed practice stage.
    #[serde(default = "default_timing_margin_end")]
    pub timing_margin_end: u8,
}

// Files written by older versions lack these settings.
fn default_timing_margin_start() -> u8 {
    35
}

fn default_timing_margin_end() -> u8 {
    15
}

impl Default for Config {
    fn default() -> Self {
        Self {
            midi_low: 41,  // F2 (Roland Cakewalk A300-PRO minimum)
            midi_high: 72, // C5 (Roland Cakewalk A300-PRO maximum)
            midi_port: Some("A-PRO 1".to_string()),
            timing_margin_start: default_timing_margin_start(),
            timing_margin_end: default_timing_margin_end(),
        }
    }
}

impl Config {
    /// Load config from disk, writing defaults if the file is absent.
    /// A file with an error is left alone, so the user can correct it.
    pub fn load() -> Self {
        let path = config_path();
        let Ok(text) = fs::read_to_string(&path) else {
            let default = Self::default();
            if !path.exists() {
                default.save();
            }
            return default;
        };
        toml::from_str(&text).unwrap_or_else(|e| {
            eprintln!(
                "Using default settings, because {} has an error: {e}",
                path.display()
            );
            Self::default()
        })
    }

    pub fn timing_margins(&self) -> TimingMargins {
        // Below 1% nothing would pass, and from 100% on no note could be too early.
        TimingMargins {
            start: self.timing_margin_start.clamp(1, 99),
            end: self.timing_margin_end.clamp(1, 99),
        }
    }

    /// Persist config to `~/.config/midi-staff-trainer/config.toml`.
    /// Silently ignores I/O errors (best-effort).
    pub fn save(&self) {
        if let Ok(text) = toml::to_string_pretty(self) {
            let path = config_path();
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(path, text);
        }
    }
}

fn config_path() -> PathBuf {
    std::env::var("HOME")
        .map_or_else(|_| PathBuf::from("."), PathBuf::from)
        .join(".config")
        .join("midi-staff-trainer")
        .join("config.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Config::default ───────────────────────────────────────────────────────

    #[test]
    fn default_midi_range() {
        let cfg = Config::default();
        assert_eq!(cfg.midi_low, 41); // F2
        assert_eq!(cfg.midi_high, 72); // C5
    }

    #[test]
    fn default_port_matches_a300pro() {
        assert_eq!(Config::default().midi_port.as_deref(), Some("A-PRO 1"));
    }

    #[test]
    fn default_range_is_valid() {
        let cfg = Config::default();
        assert!(
            cfg.midi_low < cfg.midi_high,
            "midi_low must be less than midi_high"
        );
    }

    // ── TOML round-trip ───────────────────────────────────────────────────────

    #[test]
    fn roundtrip_preserves_all_fields() {
        let original = Config {
            midi_low: 36,
            midi_high: 96,
            midi_port: Some("My Keyboard".to_string()),
            timing_margin_start: 40,
            timing_margin_end: 10,
        };
        let text = toml::to_string_pretty(&original).expect("serialise");
        let restored: Config = toml::from_str(&text).expect("deserialise");
        assert_eq!(restored, original);
    }

    #[test]
    fn roundtrip_none_port() {
        let original = Config {
            midi_port: None,
            ..Config::default()
        };
        let text = toml::to_string_pretty(&original).expect("serialise");
        let restored: Config = toml::from_str(&text).expect("deserialise");
        assert_eq!(restored.midi_port, None);
    }

    // ── Partial TOML (graceful defaults) ─────────────────────────────────────

    #[test]
    fn partial_toml_overrides_only_specified_fields() {
        let text = "midi_low = 36\nmidi_high = 96\n";
        let cfg: Config = toml::from_str(text).expect("deserialise");
        assert_eq!(cfg.midi_low, 36);
        assert_eq!(cfg.midi_high, 96);
        assert!(cfg.midi_port.is_none());
    }

    #[test]
    fn toml_without_timing_margins_uses_the_defaults() {
        let cfg: Config = toml::from_str("midi_low = 36\nmidi_high = 96\n").expect("deserialise");
        assert_eq!(cfg.timing_margins(), TimingMargins { start: 35, end: 15 });
    }

    #[test]
    fn timing_margins_are_read_and_kept_usable() {
        let text =
            "midi_low = 36\nmidi_high = 96\ntiming_margin_start = 200\ntiming_margin_end = 0\n";
        let cfg: Config = toml::from_str(text).expect("deserialise");
        assert_eq!(cfg.timing_margins(), TimingMargins { start: 99, end: 1 });
    }

    #[test]
    fn toml_with_port_parses_correctly() {
        let text = r#"
midi_low = 48
midi_high = 84
midi_port = "Alesis Q88"
"#;
        let cfg: Config = toml::from_str(text).expect("deserialise");
        assert_eq!(cfg.midi_port.as_deref(), Some("Alesis Q88"));
    }

    #[test]
    fn toml_port_none_when_key_absent() {
        let text = "midi_low = 48\nmidi_high = 84\n";
        let cfg: Config = toml::from_str(text).expect("deserialise");
        assert!(cfg.midi_port.is_none());
    }

    // ── Edge-case values ──────────────────────────────────────────────────────

    #[test]
    fn min_max_midi_values_survive_roundtrip() {
        let cfg = Config {
            midi_low: 0,
            midi_high: 127,
            midi_port: None,
            ..Config::default()
        };
        let text = toml::to_string_pretty(&cfg).expect("serialise");
        let restored: Config = toml::from_str(&text).expect("deserialise");
        assert_eq!(restored.midi_low, 0);
        assert_eq!(restored.midi_high, 127);
    }
}
