use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Everything the program remembers between runs.  Fields missing from the file
/// get their default, so files written by older versions still load.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    pub training_low: Option<u8>,
    pub training_high: Option<u8>,
    pub show_keyboard: bool,
    pub correct: u32,
    pub attempts: u32,
    pub random: Option<RandomState>,
    /// Present while a MIDI file is open; it is then shown instead of `random`.
    pub midi_file: Option<MidiFileState>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            training_low: None,
            training_high: None,
            show_keyboard: true,
            correct: 0,
            attempts: 0,
            random: None,
            midi_file: None,
        }
    }
}

/// The endless random session.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RandomState {
    /// Notes played so far.
    pub index: usize,
    /// MIDI numbers of the current note and those already drawn after it.
    pub upcoming: Vec<u8>,
    /// `(MIDI number, box level)` of every note being trained.
    pub boxes: Vec<(u8, u8)>,
    /// MIDI numbers of the random piece that `practice` is about.
    pub piece: Vec<u8>,
    pub practice: Option<PracticeState>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MidiFileState {
    pub path: String,
    /// Notes played so far.
    pub index: usize,
    pub practice: Option<PracticeState>,
}

/// The current practice stage.  The position within the stage is left out,
/// because a stage has to be played in one go.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PracticeState {
    /// Number of bars at a time.
    pub group: usize,
    /// First bar of the stage, counted from 0 and leaving out empty bars.
    pub first: usize,
    /// Timed stage counted from 0, or `None` while only the notes count.
    pub timed_step: Option<usize>,
    pub complete: bool,
}

impl AppState {
    pub fn load() -> Self {
        Self::load_from(&state_path())
    }

    fn load_from(path: &Path) -> Self {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    eprintln!("Cannot read {}: {e}", path.display());
                }
                return Self::default();
            }
        };
        toml::from_str(&text).unwrap_or_else(|e| {
            eprintln!("Ignoring invalid {}: {e}", path.display());
            Self::default()
        })
    }

    pub fn save(&self) {
        let path = state_path();
        if let Err(e) = self.save_to(&path) {
            eprintln!("Cannot save {}: {e}", path.display());
        }
    }

    /// Replaces the file in one step, so that being killed halfway leaves the
    /// previous state instead of a damaged file.
    fn save_to(&self, path: &Path) -> io::Result<()> {
        let text = toml::to_string(self).map_err(io::Error::other)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let new = path.with_extension("toml.new");
        fs::write(&new, text)?;
        fs::rename(&new, path)
    }
}

fn state_path() -> PathBuf {
    std::env::var("HOME")
        .map_or_else(|_| PathBuf::from("."), PathBuf::from)
        .join(".cache")
        .join("midi-staff-trainer")
        .join("state.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path in a directory of its own that does not exist yet.
    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("trainer-state-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("state.toml")
    }

    fn full_state() -> AppState {
        let practice = PracticeState {
            group: 4,
            first: 0,
            timed_step: Some(2),
            complete: false,
        };
        AppState {
            training_low: Some(48),
            training_high: Some(72),
            show_keyboard: false,
            correct: 7,
            attempts: 9,
            random: Some(RandomState {
                index: 3,
                upcoming: vec![60, 62],
                boxes: vec![(60, 4), (62, 0)],
                piece: vec![64, 65],
                practice: Some(practice.clone()),
            }),
            midi_file: Some(MidiFileState {
                path: "/music/It's a \"test\" é.mid".to_string(),
                index: 5,
                practice: Some(practice),
            }),
        }
    }

    #[test]
    fn saved_state_loads_unchanged() {
        let path = temp_path("roundtrip");
        for state in [full_state(), AppState::default()] {
            state.save_to(&path).unwrap();
            assert_eq!(AppState::load_from(&path), state);
        }
        let files = fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(files, 1, "no temporary file is left behind");
    }

    #[test]
    fn missing_or_damaged_file_gives_the_default() {
        let path = temp_path("damaged");
        assert_eq!(AppState::load_from(&path), AppState::default());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "training_low = ").unwrap();
        assert_eq!(AppState::load_from(&path), AppState::default());
    }

    #[test]
    fn file_from_an_older_version_keeps_its_training_range() {
        let path = temp_path("older");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "training_low = 41\ntraining_high = 65\n").unwrap();
        let expected = AppState {
            training_low: Some(41),
            training_high: Some(65),
            ..AppState::default()
        };
        assert_eq!(AppState::load_from(&path), expected);
    }
}
