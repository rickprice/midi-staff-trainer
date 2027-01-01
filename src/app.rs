use crate::{
    config::Config,
    midi::MidiReceiver,
    practice::{Overview, Practice, Timing},
    scheduler::{BOX_WEIGHTS, FAST_THRESHOLD_MS},
    shutdown,
    song::{MidiFileSong, RANDOM_PIECE_BPM, RandomSong, Song},
    staff::{Clef, Note},
    state::{AppState, MidiFileState},
    tempo::PlayedTempo,
};
use egui::{
    Color32, FontData, FontDefinitions, FontFamily, FontId, Painter, Pos2, Rect, Shape, Stroke,
};
use std::cmp::Ordering;
use std::path::Path;
use std::time::{Duration, Instant};

const CORRECT_DISPLAY_MS: u64 = 900;
/// How long the keyboard flashes the key that was just played.
const KEY_FLASH_MS: u64 = 500;
/// How long a wrongly played note stays drawn on the staff next to the expected one.
const WRONG_DISPLAY_MS: u64 = 1500;
/// Keys struck this soon after a practice mistake belong to the same fumble, so
/// they do not count towards the new try.
const MISTAKE_GRACE_MS: u64 = 150;

const TAP_HINT: &str = "No MIDI keyboard? Space plays the note and shows its name, p goes back.";

/// Share of the piece's tempo that still counts as keeping up with it.
const KEEPING_UP: f32 = 0.95;

const GOLD: Color32 = Color32::from_rgb(212, 175, 55);
const GREEN: Color32 = Color32::from_rgb(50, 180, 80);
const RED: Color32 = Color32::from_rgb(210, 60, 60);

enum AppMode {
    Playing,
    SettingRange(Vec<u8>),
}

pub struct TrainerApp {
    config: Config,
    /// The state as it was last saved or loaded.
    saved_state: AppState,
    /// Range chosen by the player; the range of the keyboard if there is none.
    training_low: Option<u8>,
    training_high: Option<u8>,
    /// The song from the last run if it could not be opened.  It stays in the
    /// saved state, so it comes back once the file is available again.
    missing_song: Option<MidiFileState>,
    midi: Option<MidiReceiver>,
    midi_port_name: Option<String>,
    midi_error: Option<String>,
    /// Why a song could not be opened.
    song_error: Option<String>,
    current_note: Note,
    feedback: Feedback,
    correct_at: Option<Instant>,
    note_shown_at: Option<Instant>,
    score: Score,
    song: Song,
    mode: AppMode,
    page: Vec<Note>,
    page_cursor: usize,
    page_size: usize,
    last_key_result: Option<(u8, bool, Instant)>,
    show_keyboard: bool,
    /// Present while practising in stages; it then supplies the notes instead
    /// of `song`.
    practice: Option<Practice>,
    /// When the practice mistake that is being shown was made.
    mistake_at: Option<Instant>,
    played_tempo: PlayedTempo,
    /// Present while playing with the space bar.  That cannot show that a note was
    /// read correctly, so it never changes the score or boxes.
    last_tap: Option<Tap>,
}

/// What the space bar played last, revealed so the player can check their guess.
struct Tap {
    /// The notes of the chord, or the single note.
    notes: Vec<Note>,
    /// Seconds after the beat (negative: before it), and whether that is within
    /// the margin.  Only in a timed stage, and not for its first note.
    timing: Option<(f32, Timing)>,
}

#[derive(Default)]
struct Score {
    correct: u32,
    attempts: u32,
}

impl Score {
    fn accuracy_pct(&self) -> Option<u32> {
        (self.correct * 100).checked_div(self.attempts)
    }
}

enum Feedback {
    Waiting,
    Correct(Note),
    Wrong {
        expected: Note,
        got: Note,
    },
    OutOfRange(Note),
    /// A key too many after the last note of a practice stage.
    Extra(Note),
    /// Right note, wrong moment (timed practice only).
    OffBeat {
        note: Note,
        early: bool,
    },
}

impl TrainerApp {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        let mut fonts = FontDefinitions::default();
        fonts.font_data.insert(
            "NotoMusic".to_owned(),
            FontData::from_static(include_bytes!("../fonts/NotoMusic-Regular.otf")).into(),
        );
        fonts
            .families
            .entry(FontFamily::Name("NotoMusic".into()))
            .or_default()
            .push("NotoMusic".to_owned());
        cc.egui_ctx.set_fonts(fonts);

        if let Err(e) = shutdown::close_on_signal(cc.egui_ctx.clone()) {
            eprintln!("Cannot handle signals: {e}");
        }

        let config = Config::load();
        let app_state = AppState::load();
        let (midi, midi_port_name, midi_error) =
            match MidiReceiver::connect(config.midi_port.as_deref(), cc.egui_ctx.clone()) {
                Ok(r) => {
                    let name = r.port_name.clone();
                    (Some(r), Some(name), None)
                }
                Err(e) => (None, None, Some(e)),
            };
        let app = Self::without_midi(config, app_state);
        Self {
            midi,
            midi_port_name,
            midi_error,
            ..app
        }
    }

    fn without_midi(config: Config, app_state: AppState) -> Self {
        let active_low = app_state.training_low.unwrap_or(config.midi_low);
        let active_high = app_state.training_high.unwrap_or(config.midi_high);
        let song = Song::Random(match &app_state.random {
            Some(state) => RandomSong::restore(active_low, active_high, state),
            None => RandomSong::new(active_low, active_high, None),
        });
        let mut app = Self {
            config,
            missing_song: None,
            midi: None,
            midi_port_name: None,
            midi_error: None,
            song_error: None,
            current_note: Note::new(60),
            feedback: Feedback::Waiting,
            correct_at: None,
            note_shown_at: Some(Instant::now()),
            score: Score {
                correct: app_state.correct,
                attempts: app_state.attempts,
            },
            song,
            mode: AppMode::Playing,
            page: Vec::new(),
            page_cursor: 0,
            page_size: 8,
            last_key_result: None,
            show_keyboard: app_state.show_keyboard,
            practice: None,
            mistake_at: None,
            played_tempo: PlayedTempo::default(),
            last_tap: None,
            training_low: app_state.training_low,
            training_high: app_state.training_high,
            saved_state: app_state,
        };
        app.restore_song();
        app.load_page();
        app
    }

    /// Reopens the MIDI file and the practice stage from the last run.
    fn restore_song(&mut self) {
        if let Some(state) = self.saved_state.midi_file.clone() {
            match MidiFileSong::load(Path::new(&state.path)) {
                Ok(mut f) => {
                    f.go_to(state.index);
                    self.song = Song::MidiFile(f);
                }
                Err(e) => {
                    self.song_error = Some(format!("{}: {e}", state.path));
                    self.missing_song = Some(state);
                }
            }
        }
        let (piece, stage) = match &mut self.song {
            Song::MidiFile(_) => (
                Some(self.song.practice_piece()),
                self.saved_state
                    .midi_file
                    .as_ref()
                    .and_then(|s| s.practice.as_ref()),
            ),
            Song::Random(r) => {
                let state = self.saved_state.random.as_ref();
                (
                    state
                        .and_then(|s| r.restore_piece(&s.piece))
                        .map(|notes| (notes, RANDOM_PIECE_BPM)),
                    state.and_then(|s| s.practice.as_ref()),
                )
            }
        };
        if let (Some((notes, bpm)), Some(stage)) = (piece, stage) {
            self.practice = Practice::new(notes, bpm, self.config.timing_margins());
            if let Some(p) = &mut self.practice {
                p.restore(stage);
            }
        }
    }

    /// Everything that has to come back when the program starts again.
    fn state(&self) -> AppState {
        let practice = self.practice.as_ref().map(Practice::state);
        let mut state = AppState {
            training_low: self.training_low,
            training_high: self.training_high,
            show_keyboard: self.show_keyboard,
            correct: self.score.correct,
            attempts: self.score.attempts,
            random: None,
            midi_file: self.missing_song.clone(),
        };
        match &self.song {
            Song::Random(r) => {
                let mut random = r.state();
                if let Some(p) = &self.practice {
                    random.piece = p.notes().iter().map(|n| n.midi).collect();
                }
                random.practice = practice;
                state.random = Some(random);
            }
            Song::MidiFile(f) => {
                state.midi_file = Some(MidiFileState {
                    path: f.path.to_string_lossy().into_owned(),
                    index: f.index,
                    practice,
                });
            }
        }
        state
    }

    /// Saves the state if it has changed.  Doing this all the time, and not only
    /// when closing, keeps it safe from crashes and power cuts too.
    fn save_changes(&mut self) {
        let state = self.state();
        if state != self.saved_state {
            state.save();
            self.saved_state = state;
        }
    }

    fn peek_notes(&self, count: usize) -> Vec<Note> {
        self.practice
            .as_ref()
            .map_or_else(|| self.song.peek(count), |p| p.peek(count))
    }

    fn progress(&self) -> Option<(usize, usize)> {
        self.practice
            .as_ref()
            .map_or_else(|| self.song.progress(), |p| Some(p.progress()))
    }

    fn is_complete(&self) -> bool {
        self.practice
            .as_ref()
            .map_or_else(|| self.song.is_complete(), Practice::is_complete)
    }

    fn advance_to_next(&mut self) {
        let new_stage = if let Some(p) = &mut self.practice {
            p.advance()
        } else {
            self.song.advance();
            false
        };
        if new_stage {
            self.load_page();
            return;
        }
        self.page_cursor += 1;
        if self.page_cursor >= self.page.len() {
            self.page = self.peek_notes(self.page_size.max(1));
            self.page_cursor = 0;
        }
        if let Some(note) = self.page.get(self.page_cursor).copied() {
            self.current_note = note;
        }
        self.feedback = Feedback::Waiting;
        self.correct_at = None;
        self.note_shown_at = Some(Instant::now());
        self.last_key_result = None;
    }

    /// Leaves out the current note without playing it.
    fn skip_note(&mut self) {
        self.last_tap = None;
        self.advance_to_next();
        self.played_tempo.interrupt();
    }

    /// Plays the current note, or the whole chord, without a MIDI keyboard.  The
    /// pitch is taken to be right, and the timing is shown but never a mistake.
    fn tap(&mut self, now: Instant) {
        if self.mistake_at.is_some() {
            return; // a mistake on the MIDI keyboard is still being shown
        }
        if matches!(self.feedback, Feedback::Correct(_)) {
            self.advance_to_next();
        }
        if self.is_complete() {
            return;
        }
        let timing = self
            .practice
            .as_ref()
            .and_then(|p| Some((p.offset_secs(now)?, p.timing(now))));
        let mut notes = Vec::new();
        let onset = self.current_note.onset;
        while !self.is_complete() && self.current_note.onset == onset {
            let note = self.current_note;
            notes.push(note);
            self.played_tempo.record(&note, now);
            if let Some(p) = &mut self.practice {
                p.mark_played(now);
                p.forgive_interruption();
                if p.on_last_note() {
                    // Show that the stage is done before moving on.
                    self.feedback = Feedback::Correct(note);
                    self.correct_at = Some(now);
                    break;
                }
            }
            self.advance_to_next();
        }
        self.last_tap = Some(Tap { notes, timing });
    }

    /// The key to mark as expected.  Before the note is played that would give
    /// the answer away.
    fn expected_key(&self) -> Option<u8> {
        (!matches!(self.feedback, Feedback::Waiting) && self.last_tap.is_none())
            .then_some(self.current_note.midi)
    }

    /// Names what the space bar just played and says how well it was timed.
    fn answer(&self) -> (String, Color32) {
        let Some(tap) = &self.last_tap else {
            return ("Note: ?".to_string(), GOLD);
        };
        let names: Vec<String> = tap.notes.iter().map(Note::to_string).collect();
        let mut text = format!("Last note: {}", names.join(" "));
        let mut color = GREEN;
        if let Some((offset, timing)) = tap.timing {
            let side = if offset < 0.0 { "early" } else { "late" };
            let verdict = if timing == Timing::OnTime {
                "in time"
            } else {
                color = GOLD;
                "off the beat"
            };
            text += &format!(" — {verdict} ({:.2} s {side})", offset.abs());
        }
        (text, color)
    }

    fn show_answer(&self, ui: &mut egui::Ui) {
        let (text, color) = self.answer();
        ui.colored_label(color, text);
    }

    /// Returns to the previous note or chord.  This is never a mistake, but after
    /// one it starts the stage again, like waiting does.
    fn go_back(&mut self) {
        if self.mistake_at.is_some() {
            self.change_stage(Practice::restart_stage);
            return;
        }
        self.last_tap = None;
        // A note shown as correct has not been left yet.
        let undo = matches!(self.feedback, Feedback::Correct(_));
        let count = match &mut self.practice {
            Some(p) => p.go_back(undo),
            None => self.song.go_back(undo),
        };
        if count == 0 && !undo {
            return;
        }
        let Some(cursor) = self.page_cursor.checked_sub(count) else {
            self.load_page();
            return;
        };
        self.page_cursor = cursor;
        self.current_note = self.page[cursor];
        self.feedback = Feedback::Waiting;
        self.correct_at = None;
        self.note_shown_at = Some(Instant::now());
        self.last_key_result = None;
        self.played_tempo.interrupt();
    }

    /// Shows the notes from the current position on a new page, for when playing
    /// does not simply continue with the next note.
    fn load_page(&mut self) {
        self.page = self.peek_notes(self.page_size.max(1));
        self.page_cursor = 0;
        self.current_note = self.page.first().copied().unwrap_or(self.current_note);
        self.feedback = Feedback::Waiting;
        self.correct_at = None;
        self.mistake_at = None;
        self.note_shown_at = Some(Instant::now());
        self.last_key_result = None;
        self.played_tempo.interrupt();
    }

    /// Changes how many notes a page holds.  The notes already played stay where
    /// they are if there is room for them.
    fn resize_page(&mut self, page_size: usize) {
        self.page_size = page_size;
        if self.page_cursor >= page_size {
            self.page_cursor = 0;
            self.page.clear();
        }
        let upcoming = self.peek_notes(page_size - self.page_cursor);
        self.page.truncate(self.page_cursor);
        self.page.extend(upcoming);
        self.current_note = self
            .page
            .get(self.page_cursor)
            .copied()
            .unwrap_or(self.current_note);
    }

    /// Shows a song from its start.  Practice starts over with the new song.
    fn reset_page(&mut self) {
        self.last_tap = None;
        self.played_tempo = PlayedTempo::default();
        if self.practice.is_some() {
            self.start_practice();
        } else {
            self.load_page();
        }
    }

    fn start_practice(&mut self) {
        let (notes, bpm) = self.song.practice_piece();
        self.practice = Practice::new(notes, bpm, self.config.timing_margins());
        self.load_page();
    }

    fn toggle_practice(&mut self) {
        self.last_tap = None;
        if self.practice.take().is_some() {
            self.load_page();
        } else {
            self.start_practice();
        }
    }

    /// Moves to another practice stage, or back to the start of this one.
    fn change_stage(&mut self, change: fn(&mut Practice)) {
        self.last_tap = None;
        if let Some(p) = &mut self.practice {
            change(p);
            self.load_page();
        }
    }

    fn begin_range_setting(&mut self) {
        self.mode = AppMode::SettingRange(Vec::new());
        self.correct_at = None;
        self.feedback = Feedback::Waiting;
        // Cancelling must not be a way around a mistake or a pause in the beat.
        self.change_stage(Practice::restart_stage);
    }

    fn restart_song(&mut self) {
        self.song.restart();
        self.reset_page();
        self.score = Score::default();
    }

    fn handle_midi_note(&mut self, played: u8, now: Instant) {
        if let Some(when) = self.mistake_at {
            if now.saturating_duration_since(when) < Duration::from_millis(MISTAKE_GRACE_MS) {
                return;
            }
            // The player has already started over.
            self.change_stage(Practice::restart_stage);
        }
        self.last_tap = None;
        // A stage is only passed once its last note has been shown for a moment,
        // so that a slip on that note still counts.  The first note of the next
        // stage is no slip: the player is simply playing on.
        if matches!(self.feedback, Feedback::Correct(_))
            && self
                .practice
                .as_ref()
                .is_some_and(|p| p.on_last_note() && !p.next_stage_starts_with(played))
        {
            self.score.attempts += 1;
            self.feedback = Feedback::Extra(Note::new(played));
            self.correct_at = None;
            self.last_key_result = Some((played, false, now));
            self.note_mistake(now);
            return;
        }
        // If the previous note was correct and the display delay is still running,
        // advance immediately so the player doesn't have to wait for the animation.
        if matches!(self.feedback, Feedback::Correct(_)) {
            self.advance_to_next();
        }
        if self.is_complete() {
            return;
        }
        if let Some(p) = &mut self.practice
            && p.bring_forward(played)
        {
            // The order within the chord may have changed: redraw what is left of it.
            let rest = p.peek(self.page.len() - self.page_cursor);
            self.page.splice(self.page_cursor.., rest);
            self.current_note = self.page[self.page_cursor];
        }
        self.score.attempts += 1;
        if played != self.current_note.midi {
            self.song.record_incorrect(self.current_note.midi);
            self.feedback = Feedback::Wrong {
                expected: self.current_note,
                got: Note::new(played),
            };
            self.last_key_result = Some((played, false, now));
            self.note_mistake(now);
            return;
        }
        let timing = self
            .practice
            .as_ref()
            .map_or(Timing::OnTime, |p| p.timing(now));
        if timing != Timing::OnTime {
            self.miss_beat(timing == Timing::Early, now);
            return;
        }
        let latency = self.note_shown_at.map_or(Duration::from_secs(99), |t| {
            now.saturating_duration_since(t)
        });
        self.song.record_correct(played, latency);
        self.score.correct += 1;
        self.played_tempo.record(&self.current_note, now);
        self.feedback = Feedback::Correct(self.current_note);
        self.correct_at = Some(now);
        self.last_key_result = Some((played, true, now));
        if let Some(p) = &mut self.practice {
            p.mark_played(now);
            // The beat does not wait, so show the next note at once.
            if p.target_bpm().is_some() && !p.on_last_note() {
                self.advance_to_next();
                self.last_key_result = Some((played, true, now));
            }
        }
    }

    fn miss_beat(&mut self, early: bool, now: Instant) {
        self.feedback = Feedback::OffBeat {
            note: self.current_note,
            early,
        };
        self.last_key_result = None;
        self.note_mistake(now);
    }

    /// In practice, a mistake sends the player back to the start of the stage,
    /// once it has been shown for a moment.
    fn note_mistake(&mut self, now: Instant) {
        self.played_tempo.interrupt();
        if self.practice.is_some() {
            self.mistake_at = Some(now);
        }
    }

    /// Handles practice events that come from time passing: going back after a
    /// mistake, and noticing that a note was not played in time.
    fn update_practice(&mut self, now: Instant) {
        if self.mistake_at.is_some_and(|t| {
            now.saturating_duration_since(t) >= Duration::from_millis(WRONG_DISPLAY_MS)
        }) {
            self.change_stage(Practice::restart_stage);
        } else if matches!(self.feedback, Feedback::Waiting)
            && self
                .practice
                .as_ref()
                .is_some_and(|p| p.timing(now) == Timing::Late)
            && self.last_tap.is_none()
        {
            self.score.attempts += 1;
            self.miss_beat(false, now);
        }
    }

    /// A key outside the training range: never scored, but drawn on the staff
    /// like any other wrong note as long as it lies close enough to a staff.
    fn handle_out_of_range_note(&mut self, played: u8) {
        self.last_tap = None;
        // As in `handle_midi_note`: the player has already moved on from the
        // note they just got right.
        if matches!(self.feedback, Feedback::Correct(_)) {
            self.advance_to_next();
        }
        let got = Note::new(played);
        self.feedback = Feedback::OutOfRange(got);
        self.last_key_result = got.is_near_staff().then(|| (played, false, Instant::now()));
    }

    fn handle_range_key(&mut self, midi: u8) {
        if let AppMode::SettingRange(ref mut keys) = self.mode
            && !keys.contains(&midi)
        {
            keys.push(midi);
        }
        let result = if let AppMode::SettingRange(ref keys) = self.mode {
            (keys.len() >= 2).then(|| (*keys.iter().min().unwrap(), *keys.iter().max().unwrap()))
        } else {
            None
        };
        if let Some((low, high)) = result {
            self.set_active_range(low, high);
        }
    }

    fn set_active_range(&mut self, low: u8, high: u8) {
        self.training_low = Some(low);
        self.training_high = Some(high);
        // The player has moved on from the song that could not be opened.
        self.missing_song = None;
        self.song_error = None;
        self.song = Song::Random(RandomSong::new(low, high, None));
        self.reset_page();
        self.mode = AppMode::Playing;
    }

    fn reset_range(&mut self) {
        let (low, high) = (self.config.midi_low, self.config.midi_high);
        self.set_active_range(low, high);
    }

    fn exit_to_random(&mut self) {
        let low = self.training_low.unwrap_or(self.config.midi_low);
        let high = self.training_high.unwrap_or(self.config.midi_high);
        self.song = Song::Random(RandomSong::new(low, high, None));
        self.reset_page();
    }

    fn load_midi_file(&mut self) {
        let picked = rfd::FileDialog::new()
            .add_filter("MIDI files", &["mid", "midi"])
            .pick_file();
        if let Some(path) = picked {
            match MidiFileSong::load(&path) {
                Ok(f) => {
                    self.song = Song::MidiFile(f);
                    self.reset_page();
                    self.score = Score::default();
                    self.mode = AppMode::Playing;
                    self.midi_error = None;
                    self.song_error = None;
                    self.missing_song = None;
                }
                Err(e) => self.song_error = Some(e),
            }
        }
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::too_many_lines
    )]
    fn draw_staff(&self, painter: &Painter, rect: Rect) -> usize {
        let cx = rect.center().x;
        let overall_cy = rect.center().y;
        let line_spacing = (rect.height() * 0.045).clamp(9.0, 20.0);
        let staff_width = rect.width() * 0.85;
        let x0 = cx - staff_width / 2.0;
        let x1 = cx + staff_width / 2.0;

        // Gap between the two staves (treble bottom line to bass top line),
        // wide enough for middle C's single ledger line on either staff.
        let staff_gap = line_spacing * 3.0;
        let half_span = 2.0 * line_spacing + staff_gap / 2.0;
        let treble_cy = overall_cy - half_span;
        let bass_cy = overall_cy + half_span;

        let treble_bottom_y = treble_cy + 2.0 * line_spacing;
        let treble_top_y = treble_cy - 2.0 * line_spacing;
        let bass_bottom_y = bass_cy + 2.0 * line_spacing;
        let bass_top_y = bass_cy - 2.0 * line_spacing;

        // Full vertical extent of the grand staff system, used for bar lines.
        let system_top_y = treble_top_y;
        let system_bottom_y = bass_bottom_y;

        let staff_color = Color32::from_gray(220);
        let staff_stroke = Stroke::new(1.5_f32, staff_color);
        for staff_cy in [treble_cy, bass_cy] {
            for i in 0..5_i32 {
                let y = staff_cy + (2 - i) as f32 * line_spacing;
                painter.line_segment([Pos2::new(x0, y), Pos2::new(x1, y)], staff_stroke);
            }
        }

        draw_treble_clef(painter, x0, treble_cy, line_spacing, staff_color);
        draw_bass_clef(painter, x0, bass_cy, line_spacing, staff_color);

        // Time signature — drawn after the clef, before the first note, on both staves.
        let beats = self.song.beats_per_measure();
        let unit = self.song.beat_unit();
        let ts_x = x0 + line_spacing * 3.4;
        let ts_font = FontId::proportional(line_spacing * 1.9);
        for staff_cy in [treble_cy, bass_cy] {
            painter.text(
                Pos2::new(ts_x, staff_cy - line_spacing * 0.85),
                egui::Align2::CENTER_CENTER,
                beats.to_string(),
                ts_font.clone(),
                staff_color,
            );
            painter.text(
                Pos2::new(ts_x, staff_cy + line_spacing * 0.85),
                egui::Align2::CENTER_CENTER,
                unit.to_string(),
                ts_font.clone(),
                staff_color,
            );
        }

        // Compute how many notes fit after the clef + time signature.
        let clef_width = line_spacing * 5.5;
        let note_spacing = line_spacing * 3.0;
        let notes_area = staff_width - clef_width;
        let page_size = ((notes_area / note_spacing).floor() as usize).max(1);
        let notes_start_x = x0 + clef_width + note_spacing * 0.5;

        // Bar lines: left edge, after clef/time-sig, right edge. These span
        // the full grand-staff system, connecting both staves.
        for bar_x in [x0, x0 + clef_width, x1] {
            painter.line_segment(
                [
                    Pos2::new(bar_x, system_top_y),
                    Pos2::new(bar_x, system_bottom_y),
                ],
                staff_stroke,
            );
        }

        // Measure bar lines: between notes that lie in different bars.
        let visible = self.page.len().min(page_size);
        for i in 1..visible {
            if self.page[i].bar != self.page[i - 1].bar {
                let bar_x = notes_start_x + (i as f32 - 0.5) * note_spacing;
                painter.line_segment(
                    [
                        Pos2::new(bar_x, system_top_y),
                        Pos2::new(bar_x, system_bottom_y),
                    ],
                    staff_stroke,
                );
            }
        }

        // Timed practice: a line moves from the previous note to the current one
        // and arrives when it is time to play.  It also shows how long to wait
        // where the piece has a rest.
        if self.mistake_at.is_none()
            && let Some(position) = self
                .practice
                .as_ref()
                .and_then(|p| p.beat_position(Instant::now()))
        {
            let x = notes_start_x + (self.page_cursor as f32 - 1.0 + position) * note_spacing;
            painter.line_segment(
                [
                    Pos2::new(x, system_top_y - line_spacing),
                    Pos2::new(x, system_bottom_y + line_spacing),
                ],
                Stroke::new(3.0_f32, GOLD.gamma_multiply(0.5)),
            );
        }

        let note_r = line_spacing * 0.45;
        let ledger_hw = note_r * 2.2;
        let ledger_stroke = Stroke::new(1.5_f32, staff_color);
        // The notes just played with the space bar stay green until the next ones.
        let played = self.page_cursor + usize::from(matches!(self.feedback, Feedback::Correct(_)));
        let tapped_from =
            played.saturating_sub(self.last_tap.as_ref().map_or(0, |t| t.notes.len()));
        let wrong_note = wrong_flash_note(self.last_key_result, Instant::now()).map(Note::new);

        for (i, note) in self.page.iter().take(page_size).enumerate() {
            let note_x = notes_start_x + i as f32 * note_spacing;
            let (staff_top_y, staff_bottom_y, pos) = match note.clef() {
                Clef::Treble => (treble_top_y, treble_bottom_y, note.staff_position()),
                Clef::Bass => (bass_top_y, bass_bottom_y, note.bass_staff_position()),
            };
            let note_y = staff_bottom_y - (pos - 2) as f32 * (line_spacing / 2.0);

            let is_current = i == self.page_cursor;
            // While a wrong note is being shown, the expected note turns green
            // ("this is what you should have played") and the played note is
            // drawn beside it in red.
            let wrong_ghost = if is_current { wrong_note } else { None };
            let note_color = match i.cmp(&self.page_cursor) {
                Ordering::Less if i >= tapped_from => GREEN,
                Ordering::Less => Color32::from_gray(80),
                Ordering::Equal => match self.feedback {
                    Feedback::Correct(_) | Feedback::Extra(_) => GREEN,
                    Feedback::Wrong { .. } | Feedback::OutOfRange(_) if wrong_ghost.is_some() => {
                        GREEN
                    }
                    Feedback::Wrong { .. } => RED,
                    Feedback::Waiting | Feedback::OutOfRange(_) => GOLD,
                    Feedback::OffBeat { .. } => RED,
                },
                Ordering::Greater => Color32::from_gray(155),
            };

            draw_ledger_lines(
                painter,
                note_x,
                ledger_hw,
                note_y,
                staff_top_y,
                staff_bottom_y,
                line_spacing,
                ledger_stroke,
            );

            if let Some(got) = wrong_ghost {
                let (g_top, g_bottom, g_pos) = match got.clef() {
                    Clef::Treble => (treble_top_y, treble_bottom_y, got.staff_position()),
                    Clef::Bass => (bass_top_y, bass_bottom_y, got.bass_staff_position()),
                };
                let g_y = g_bottom - (g_pos - 2) as f32 * (line_spacing / 2.0);
                // Offset to the right so the two heads never overlap, even a
                // second apart.
                let g_x = note_x + note_r * 2.8;
                draw_ledger_lines(
                    painter,
                    g_x,
                    ledger_hw,
                    g_y,
                    g_top,
                    g_bottom,
                    line_spacing,
                    Stroke::new(1.5_f32, RED),
                );
                if got.is_accidental() {
                    painter.text(
                        Pos2::new(g_x + note_r * 2.2, g_y),
                        egui::Align2::CENTER_CENTER,
                        "♯",
                        FontId::proportional(line_spacing * 1.3),
                        RED,
                    );
                }
                painter.circle_filled(Pos2::new(g_x, g_y), note_r, RED);
                // Cross through the head to mark it as incorrect.
                let d = note_r * 1.5;
                let cross = Stroke::new(2.0_f32, Color32::from_gray(25));
                painter.line_segment(
                    [Pos2::new(g_x - d, g_y - d), Pos2::new(g_x + d, g_y + d)],
                    cross,
                );
                painter.line_segment(
                    [Pos2::new(g_x - d, g_y + d), Pos2::new(g_x + d, g_y - d)],
                    cross,
                );
                // Name label, placed on the side away from the expected note.
                let label_dy = if g_y <= note_y {
                    -line_spacing * 1.4
                } else {
                    line_spacing * 1.4
                };
                painter.text(
                    Pos2::new(g_x + note_r, g_y + label_dy),
                    egui::Align2::LEFT_CENTER,
                    got.to_string(),
                    FontId::proportional(line_spacing * 1.0),
                    RED,
                );
            }

            if note.is_accidental() {
                painter.text(
                    Pos2::new(note_x - note_r * 3.5, note_y),
                    egui::Align2::CENTER_CENTER,
                    "♯",
                    FontId::proportional(line_spacing * 1.3),
                    note_color,
                );
            }

            // Note head — open (hollow) for whole/half notes, filled for quarter and shorter.
            let open_head = note.beats >= 2.0;
            if open_head {
                let r = if note.beats >= 4.0 {
                    note_r * 1.15
                } else {
                    note_r
                };
                painter.circle_stroke(
                    Pos2::new(note_x, note_y),
                    r,
                    Stroke::new(2.0_f32, note_color),
                );
            } else {
                painter.circle_filled(Pos2::new(note_x, note_y), note_r, note_color);
            }

            // Stem — whole notes have none.
            if note.beats < 4.0 {
                let stem_up = pos <= 6;
                let (stem_x, stem_y0, stem_y1) = if stem_up {
                    (note_x + note_r, note_y, note_y - line_spacing * 3.5)
                } else {
                    (note_x - note_r, note_y, note_y + line_spacing * 3.5)
                };
                painter.line_segment(
                    [Pos2::new(stem_x, stem_y0), Pos2::new(stem_x, stem_y1)],
                    Stroke::new(1.5_f32, note_color),
                );

                // Flags — eighth note gets one, sixteenth gets two.
                if note.beats <= 0.5 {
                    let num_flags: i32 = if note.beats <= 0.25 { 2 } else { 1 };
                    let flag_stroke = Stroke::new(1.5_f32, note_color);
                    for f in 0..num_flags {
                        let (fy0, fy1) = if stem_up {
                            let base = stem_y1 + f as f32 * line_spacing * 0.7;
                            (base, base + line_spacing * 1.4)
                        } else {
                            let base = stem_y1 - f as f32 * line_spacing * 0.7;
                            (base, base - line_spacing * 1.4)
                        };
                        painter.line_segment(
                            [
                                Pos2::new(stem_x, fy0),
                                Pos2::new(stem_x + note_r * 3.0, fy1),
                            ],
                            flag_stroke,
                        );
                    }
                }
            }
        }

        page_size
    }

    /// Whether the player reads fast enough for the beat of the piece, or of the
    /// timed stage.
    fn pace(&self) -> Option<(String, Color32)> {
        let bpm = self.played_tempo.bpm()?;
        let goal = self
            .practice
            .as_ref()
            .and_then(Practice::target_bpm)
            .unwrap_or_else(|| self.song.bpm());
        Some(if bpm >= goal * KEEPING_UP {
            (
                format!("{bpm:.0} BPM, keeping up with the {goal:.0} BPM beat"),
                GREEN,
            )
        } else {
            (format!("{bpm:.0} BPM, behind the {goal:.0} BPM beat"), GOLD)
        })
    }

    /// Shows how fast the player is playing in the top right corner.  With the
    /// space bar it is about reading, so that shows the reading speed.
    fn draw_played_tempo(&self, painter: &Painter, rect: Rect) {
        let number = |n: Option<f32>| n.map_or_else(|| "–".to_string(), |n| format!("{n:.0}"));
        let headline = if self.last_tap.is_some() {
            let speed = number(self.played_tempo.notes_per_minute());
            format!("Reading {speed} notes per minute")
        } else {
            format!("Playing at {} BPM", number(self.played_tempo.bpm()))
        };
        let corner = rect.right_top() + egui::vec2(-12.0, 6.0);
        let playing = painter.text(
            corner,
            egui::Align2::RIGHT_TOP,
            headline,
            FontId::proportional(20.0),
            Color32::from_gray(200),
        );
        if self.last_tap.is_some() {
            if let Some((text, color)) = self.pace() {
                painter.text(
                    playing.right_bottom(),
                    egui::Align2::RIGHT_TOP,
                    text,
                    FontId::proportional(14.0),
                    color,
                );
            }
        } else if let Some(p) = &self.practice
            && let (Some(target), Some(margin)) = (p.target_bpm(), p.margin_pct())
        {
            painter.text(
                playing.right_bottom(),
                egui::Align2::RIGHT_TOP,
                format!("Target {target:.0} BPM, timing within {margin}%"),
                FontId::proportional(14.0),
                GOLD,
            );
        }
    }

    /// Header row that turns practice on and off and moves between its stages.
    fn practice_controls(&mut self, ui: &mut egui::Ui) {
        let Some(p) = &self.practice else {
            if ui.small_button("Practice Bar by Bar [b]").clicked() {
                self.toggle_practice();
            }
            return;
        };
        let (stage, stages) = p.stage();
        let (has_previous, has_next) = (p.has_previous_stage(), p.has_next_stage());
        ui.label(format!("Practice {stage}/{stages}: {}", p.stage_name()));
        let mut button = |label, hint, enabled| {
            ui.add_enabled(enabled, egui::Button::new(label).small())
                .on_hover_text(hint)
                .clicked()
        };
        if button(
            "<<",
            "One bar fewer at a time, or an easier timed stage",
            has_previous,
        ) {
            self.change_stage(Practice::previous_level);
        }
        if button("<", "Previous stage", has_previous) {
            self.change_stage(Practice::previous_stage);
        }
        if button(">", "Next stage", has_next) {
            self.change_stage(Practice::next_stage);
        }
        if button(
            ">>",
            "One bar more at a time, or a harder timed stage",
            has_next,
        ) {
            self.change_stage(Practice::next_level);
        }
        if button("Exit Practice [b]", "Back to normal play", true) {
            self.toggle_practice();
        }
    }

    /// Status line and buttons for the current note while practising.
    fn practice_feedback(&mut self, ui: &mut egui::Ui) {
        let Some(p) = &self.practice else { return };
        let stage = p.stage_name();
        let (idx, total) = p.progress();
        match self.feedback {
            Feedback::Waiting | Feedback::OutOfRange(_) => {
                let hint = if p.target_bpm().is_some() {
                    "start when you like, then play each note as the line reaches it."
                } else {
                    "play it without a mistake to move on."
                };
                ui.label(format!("Note {}/{total} of {stage} — {hint}", idx + 1));
                if matches!(self.feedback, Feedback::Waiting) {
                    self.show_answer(ui);
                } else {
                    ui.colored_label(GOLD, format!("Note: {}", self.current_note));
                }
                ui.weak(TAP_HINT);
            }
            Feedback::Correct(note) => {
                let text = if p.is_interrupted() {
                    format!("You went back along the way. Now play {stage} in one go.")
                } else if self.last_tap.is_some() {
                    format!("You reached the end of {stage}.")
                } else if p.on_last_note() {
                    format!("Perfect! You played {stage} without a mistake.")
                } else {
                    format!("Correct! ({note})")
                };
                ui.colored_label(GREEN, text);
                if self.last_tap.is_some() {
                    self.show_answer(ui);
                }
                if ui.button("Next now").clicked() {
                    self.advance_to_next();
                }
            }
            Feedback::Wrong { expected, got } => {
                ui.colored_label(RED, format!("Wrong — expected {expected}, got {got}."));
                ui.colored_label(RED, format!("Starting {stage} again."));
            }
            Feedback::Extra(got) => {
                ui.colored_label(RED, format!("Wrong — {got} was one note too many."));
                ui.colored_label(RED, format!("Starting {stage} again."));
            }
            Feedback::OffBeat { note, early } => {
                let problem = if early { "Too early" } else { "Too late" };
                ui.colored_label(RED, format!("{problem} — {note} was off the beat."));
                ui.colored_label(RED, format!("Starting {stage} again."));
            }
        }
    }

    #[allow(clippy::cast_precision_loss)]
    fn draw_keyboard(&self, painter: &Painter, rect: Rect) {
        const MIDI_MIN: u8 = 21;
        const MIDI_MAX: u8 = 108;
        const WHITE_KEYS: f32 = 52.0;

        let white_width = rect.width() / WHITE_KEYS;
        let black_width = white_width * 0.6;

        // Reserve a small strip at the top for range marker triangles.
        let tri_strip = 14.0_f32;
        let key_top = rect.top() + tri_strip;
        let key_height = rect.height() - tri_strip;
        let black_height = key_height * 0.62;

        // Dark surround so white keys are visible in both light and dark themes.
        painter.rect_filled(rect, 0.0, Color32::from_gray(40));

        // Training range — None means all keys shown equally (MIDI file mode).
        let range: Option<(u8, u8)> = self.song.as_random().map(|r| (r.active_low, r.active_high));
        let flash: Option<(u8, bool)> = self.last_key_result.and_then(|(m, ok, when)| {
            (when.elapsed() < Duration::from_millis(KEY_FLASH_MS)).then_some((m, ok))
        });
        let expected = self.expected_key();
        let tapped = |midi| {
            self.last_tap
                .as_ref()
                .is_some_and(|t| t.notes.iter().any(|n| n.midi == midi))
        };

        // White keys.
        for midi in MIDI_MIN..=MIDI_MAX {
            if piano_is_black(midi) {
                continue;
            }
            let x = rect.left() + piano_white_idx(midi) as f32 * white_width;
            let key_rect = Rect::from_min_max(
                Pos2::new(x, key_top),
                Pos2::new(x + white_width - 1.0, key_top + key_height),
            );
            let in_range = range.is_none_or(|(lo, hi)| midi >= lo && midi <= hi);
            let base = if tapped(midi) {
                GREEN
            } else if in_range {
                Color32::from_gray(245)
            } else {
                Color32::from_gray(160)
            };
            painter.rect_filled(key_rect, 0.0, piano_key_color(midi, expected, flash, base));
            painter.rect_stroke(
                key_rect,
                0.0,
                Stroke::new(1.0, Color32::from_gray(80)),
                egui::StrokeKind::Outside,
            );
        }

        // Black keys (drawn on top).
        for midi in MIDI_MIN..=MIDI_MAX {
            if !piano_is_black(midi) {
                continue;
            }
            let x_center = rect.left() + piano_key_center_x(midi, white_width);
            let key_rect = Rect::from_min_max(
                Pos2::new(x_center - black_width * 0.5, key_top),
                Pos2::new(x_center + black_width * 0.5, key_top + black_height),
            );
            let in_range = range.is_none_or(|(lo, hi)| midi >= lo && midi <= hi);
            let base = if tapped(midi) {
                GREEN
            } else if in_range {
                Color32::from_gray(20)
            } else {
                Color32::from_gray(70)
            };
            painter.rect_filled(key_rect, 2.0, piano_key_color(midi, expected, flash, base));
        }

        // Downward-pointing triangles above boundary keys.
        // In random mode: show the training range boundaries.
        // In MIDI file mode: show the physical keyboard range from config.
        let (tri_lo, tri_hi) = range.unwrap_or((self.config.midi_low, self.config.midi_high));
        let tri_color = Color32::from_gray(180);
        let tri_h = tri_strip * 0.75;
        let tri_w = tri_h * 0.9;
        for &boundary in &[tri_lo, tri_hi] {
            let cx = rect.left() + piano_key_center_x(boundary, white_width);
            let y_tip = key_top;
            painter.add(Shape::convex_polygon(
                vec![
                    Pos2::new(cx - tri_w, y_tip - tri_h),
                    Pos2::new(cx + tri_w, y_tip - tri_h),
                    Pos2::new(cx, y_tip),
                ],
                tri_color,
                Stroke::NONE,
            ));
        }
    }
}

/// Shows how far the whole practice has come: one segment for each number of
/// bars, then one for each timed step, each filled as far as it has been played.
#[allow(clippy::cast_precision_loss)]
fn draw_practice_overview(ui: &mut egui::Ui, overview: &Overview, complete: bool) {
    const HEIGHT: f32 = 8.0;
    /// Space between the notes-only part and the timed part.
    const PART_GAP: f32 = 12.0;

    let text = if complete {
        "Practice complete".to_string()
    } else {
        overview.describe()
    };
    ui.horizontal(|ui| ui.label(text));
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), HEIGHT),
        egui::Sense::hover(),
    );
    let levels = overview.note_levels + overview.timed_levels;
    let width = (rect.width() - PART_GAP) / levels as f32;
    // Long pieces have many narrow segments, which need narrower gaps.
    let gap = (width * 0.2).min(2.0);
    for level in 0..levels {
        let part_offset = if level < overview.note_levels {
            0.0
        } else {
            PART_GAP
        };
        let left = rect.left() + part_offset + level as f32 * width;
        let segment =
            Rect::from_min_size(Pos2::new(left, rect.top()), egui::vec2(width - gap, HEIGHT));
        let is_current = level == overview.level && !complete;
        let base = if is_current {
            GOLD.gamma_multiply(0.35)
        } else {
            Color32::from_gray(70)
        };
        ui.painter().rect_filled(segment, 1.0, base);
        let (done, color) = if complete || level < overview.level {
            (1.0, GREEN)
        } else if is_current {
            // Include the stage being played, so the current level always stands out.
            ((overview.stage + 1) as f32 / overview.stages as f32, GOLD)
        } else {
            continue;
        };
        let filled = Rect::from_min_size(segment.min, egui::vec2(segment.width() * done, HEIGHT));
        ui.painter().rect_filled(filled, 1.0, color);
    }
    response.on_hover_text(
        "Left: notes only, with more bars at a time. Right: the whole piece in time.",
    );
}

/// Takes the keys that play a note and go back out of the input, and returns how
/// often each was pressed.  Taking them keeps Space from also clicking a button
/// that has the focus.
fn take_note_keys(input: &mut egui::InputState) -> (usize, usize) {
    let (mut taps, mut back) = (0, 0);
    input.events.retain(|event| match event {
        egui::Event::Key {
            key: egui::Key::Space,
            pressed: true,
            repeat,
            modifiers,
            ..
        } if modifiers.is_none() => {
            // Holding the key down is one note, not many.
            taps += usize::from(!repeat);
            false
        }
        egui::Event::Key {
            key: egui::Key::P,
            pressed: true,
            modifiers,
            ..
        } if modifiers.is_none() => {
            back += 1;
            false
        }
        _ => true,
    });
    (taps, back)
}

fn piano_is_black(midi: u8) -> bool {
    matches!(midi % 12, 1 | 3 | 6 | 8 | 10)
}

/// White key index (0 = A0 = MIDI 21) for a MIDI note.
/// Returns the number of white keys in [21, midi).
/// Uses the fixed semitone-offset pattern starting from A, repeated every octave.
const fn piano_white_idx(midi: u8) -> usize {
    // White keys before each semitone offset within one octave starting at A (pc=9):
    // A=0,A#=1,B=1,C=2,C#=3,D=3,D#=4,E=4,F=5,F#=6,G=6,G#=7
    const WHITES_BEFORE: [usize; 12] = [0, 1, 1, 2, 3, 3, 4, 4, 5, 6, 6, 7];
    let n = (midi - 21) as usize;
    (n / 12) * 7 + WHITES_BEFORE[n % 12]
}

/// X center of a key (white or black) relative to the keyboard left edge, in pixels.
#[allow(clippy::cast_precision_loss)]
fn piano_key_center_x(midi: u8, white_width: f32) -> f32 {
    if piano_is_black(midi) {
        // Center of black key = right edge of the white key immediately below
        (piano_white_idx(midi - 1) + 1) as f32 * white_width
    } else {
        (piano_white_idx(midi) as f32 + 0.5) * white_width
    }
}

/// The MIDI note of a wrong key press that should still be drawn on the staff,
/// if one happened within the last [`WRONG_DISPLAY_MS`].
fn wrong_flash_note(last_key_result: Option<(u8, bool, Instant)>, now: Instant) -> Option<u8> {
    last_key_result.and_then(|(midi, correct, when)| {
        (!correct && now.saturating_duration_since(when) < Duration::from_millis(WRONG_DISPLAY_MS))
            .then_some(midi)
    })
}

/// Draws ledger lines for a note head at (`x`, `note_y`) lying above or below
/// the staff bounded by `staff_top_y`/`staff_bottom_y`.
#[allow(clippy::too_many_arguments)]
fn draw_ledger_lines(
    painter: &Painter,
    x: f32,
    half_width: f32,
    note_y: f32,
    staff_top_y: f32,
    staff_bottom_y: f32,
    line_spacing: f32,
    stroke: Stroke,
) {
    let mut ly = staff_bottom_y + line_spacing;
    while ly <= note_y + 0.5 {
        painter.line_segment(
            [Pos2::new(x - half_width, ly), Pos2::new(x + half_width, ly)],
            stroke,
        );
        ly += line_spacing;
    }
    let mut ly = staff_top_y - line_spacing;
    while ly >= note_y - 0.5 {
        painter.line_segment(
            [Pos2::new(x - half_width, ly), Pos2::new(x + half_width, ly)],
            stroke,
        );
        ly -= line_spacing;
    }
}

fn piano_key_color(
    midi: u8,
    expected: Option<u8>,
    flash: Option<(u8, bool)>,
    base: Color32,
) -> Color32 {
    if let Some((flash_midi, correct)) = flash
        && flash_midi == midi
    {
        return if correct { GREEN } else { RED };
    }
    if Some(midi) == expected { GOLD } else { base }
}

fn draw_treble_clef(painter: &Painter, x0: f32, cy: f32, s: f32, color: Color32) {
    let font_size = s * 4.5;
    let pos = Pos2::new(x0 + s * 0.15, cy - s * 0.1);
    painter.text(
        pos,
        egui::Align2::LEFT_CENTER,
        "\u{1D11E}",
        FontId::new(font_size, FontFamily::Name("NotoMusic".into())),
        color,
    );
}

fn draw_bass_clef(painter: &Painter, x0: f32, cy: f32, s: f32, color: Color32) {
    let font_size = s * 4.5;
    let pos = Pos2::new(x0 + s * 0.15, cy - s * 0.17);
    painter.text(
        pos,
        egui::Align2::LEFT_CENTER,
        "\u{1D122}",
        FontId::new(font_size, FontFamily::Name("NotoMusic".into())),
        color,
    );
}

impl eframe::App for TrainerApp {
    #[allow(clippy::too_many_lines)] // egui UI methods are inherently long
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        let midi_notes: Vec<u8> = self
            .midi
            .as_ref()
            .map(|m| std::iter::from_fn(|| m.rx.try_recv().ok()).collect())
            .unwrap_or_default();

        let is_setting_range = matches!(self.mode, AppMode::SettingRange(_));

        for note in midi_notes {
            if is_setting_range {
                self.handle_range_key(note);
            } else if self.practice.is_some() || self.song.in_range(note) {
                // In practice every wrong key is a mistake, wherever it is.
                self.handle_midi_note(note, Instant::now());
            } else {
                self.handle_out_of_range_note(note);
            }
        }

        let (taps, back) = ctx.input_mut(take_note_keys);
        if matches!(self.mode, AppMode::Playing) {
            for _ in 0..taps {
                self.tap(Instant::now());
            }
            for _ in 0..back {
                self.go_back();
            }
        }

        let (r_pressed, ctrl_r_pressed, k_pressed, b_pressed, esc_pressed) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::R) && !i.modifiers.ctrl,
                i.key_pressed(egui::Key::R) && i.modifiers.ctrl,
                i.key_pressed(egui::Key::K),
                i.key_pressed(egui::Key::B),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if ctrl_r_pressed && matches!(self.mode, AppMode::Playing) {
            self.restart_song();
        }
        if k_pressed {
            self.show_keyboard = !self.show_keyboard;
        }
        if r_pressed && matches!(self.mode, AppMode::Playing) && self.song.as_random().is_some() {
            self.begin_range_setting();
        }
        if b_pressed && matches!(self.mode, AppMode::Playing) {
            self.toggle_practice();
        }
        if esc_pressed {
            match self.mode {
                AppMode::SettingRange(_) => self.mode = AppMode::Playing,
                AppMode::Playing if self.practice.is_some() => self.toggle_practice(),
                AppMode::Playing if matches!(self.song, Song::MidiFile(_)) => self.exit_to_random(),
                AppMode::Playing => {}
            }
        }

        if let Some(t) = self.correct_at {
            let elapsed = t.elapsed();
            let delay = Duration::from_millis(CORRECT_DISPLAY_MS);
            if elapsed >= delay {
                self.advance_to_next();
            } else {
                ctx.request_repaint_after(delay.saturating_sub(elapsed));
            }
        }

        if matches!(self.mode, AppMode::Playing) {
            self.update_practice(Instant::now());
        }
        if self
            .practice
            .as_ref()
            .and_then(|p| p.beat_position(Instant::now()))
            // With the space bar nothing happens once the line has arrived.
            .is_some_and(|position| position < 1.0 || self.last_tap.is_none())
        {
            ctx.request_repaint(); // the beat line is moving
        }
        if let Some(t) = self.mistake_at {
            ctx.request_repaint_after(
                Duration::from_millis(WRONG_DISPLAY_MS).saturating_sub(t.elapsed()),
            );
        }

        // Only schedule flash repaints on the wrong-note path; on the correct path
        // the correct_at timer (900ms) already ensures a repaint before 500ms expires.
        // Two deadlines: the keyboard key flash ends first, then the wrong note
        // drawn on the staff disappears.
        if self.correct_at.is_none()
            && let Some((_, _, when)) = self.last_key_result
        {
            let elapsed = when.elapsed();
            let next_deadline = [KEY_FLASH_MS, WRONG_DISPLAY_MS]
                .into_iter()
                .map(Duration::from_millis)
                .find(|&d| elapsed < d);
            if let Some(d) = next_deadline {
                ctx.request_repaint_after(d.saturating_sub(elapsed));
            }
        }

        // Snapshot fields for UI drawing (avoids re-borrows inside closures).
        let accuracy_str = self
            .score
            .accuracy_pct()
            .map(|p| format!(" ({p}%)"))
            .unwrap_or_default();
        let mode_state: Option<(usize, Option<u8>)> = match &self.mode {
            AppMode::SettingRange(keys) => Some((keys.len(), keys.first().copied())),
            AppMode::Playing => None,
        };
        let current_box = self
            .song
            .as_random()
            .map_or(0, |r| r.note_box(self.current_note.midi));
        let box_display: Option<String> = self.song.as_random().map(|r| {
            let counts = r.box_counts();
            let box_str = counts
                .iter()
                .enumerate()
                .map(|(i, &n)| format!("{i}:{n}"))
                .collect::<Vec<_>>()
                .join("  ");
            format!(
                "Boxes (weight {:.0}/{:.0}/{:.0}/{:.1}/{:.1}) → {box_str}",
                BOX_WEIGHTS[0], BOX_WEIGHTS[1], BOX_WEIGHTS[2], BOX_WEIGHTS[3], BOX_WEIGHTS[4],
            )
        });
        let range_info: Option<(String, bool)> = self.song.as_random().map(|r| {
            let label = format!(
                "Range: {} – {}",
                Note::new(r.active_low),
                Note::new(r.active_high)
            );
            let changed =
                r.active_low != self.config.midi_low || r.active_high != self.config.midi_high;
            (label, changed)
        });
        let song_is_complete = self.is_complete();
        let midi_file_info: Option<(String, usize, usize, bool)> =
            self.song.as_midi_file().map(|f| {
                let (idx, total) = self.progress().unwrap_or_default();
                (f.filename.clone(), idx, total, song_is_complete)
            });

        egui::Panel::top("header").show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                ui.heading("MIDI Staff Trainer");
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    if let Some((ref filename, idx, total, _)) = midi_file_info {
                        ui.label(format!(
                            "Score: {}/{}{} | Song: {} | Note {}/{}",
                            self.score.correct,
                            self.score.attempts,
                            accuracy_str,
                            filename,
                            idx,
                            total,
                        ));
                    } else {
                        let range_str = range_info.as_ref().map_or("—", |(s, _)| s.as_str());
                        ui.label(format!(
                            "Score: {}/{}{} | {range_str}",
                            self.score.correct, self.score.attempts, accuracy_str,
                        ));
                        if mode_state.is_none() {
                            if ui.small_button("Set Range [r]").clicked() {
                                self.begin_range_setting();
                            }
                            if range_info.as_ref().is_some_and(|(_, changed)| *changed)
                                && ui.small_button("Reset").clicked()
                            {
                                self.reset_range();
                            }
                        }
                    }
                    if mode_state.is_none()
                        && !song_is_complete
                        && ui.small_button("Restart [Ctrl+R]").clicked()
                    {
                        self.restart_song();
                    }
                    let kb_label = if self.show_keyboard {
                        "Hide Keys [k]"
                    } else {
                        "Show Keys [k]"
                    };
                    if ui.small_button(kb_label).clicked() {
                        self.show_keyboard = !self.show_keyboard;
                    }
                    if ui.small_button("Load MIDI").clicked() {
                        self.load_midi_file();
                    }
                    let exit_label = if self.practice.is_some() {
                        "Exit Song"
                    } else {
                        "Exit Song [Esc]"
                    };
                    if midi_file_info.is_some() && ui.small_button(exit_label).clicked() {
                        self.exit_to_random();
                    }
                });

                if mode_state.is_none() {
                    ui.horizontal(|ui| self.practice_controls(ui));
                    if let Some(p) = &self.practice {
                        draw_practice_overview(ui, &p.overview(), p.is_complete());
                    }
                }

                if let Some(ref s) = box_display {
                    ui.label(s);
                }

                if let Some(ref name) = self.midi_port_name {
                    ui.colored_label(Color32::from_rgb(50, 180, 80), format!("Connected: {name}"));
                }
                ui.add_space(8.0);

                if let Some(ref err) = self.song_error {
                    ui.colored_label(Color32::RED, format!("Cannot open song: {err}"));
                }
                if let Some(ref err) = self.midi_error {
                    ui.colored_label(Color32::RED, format!("MIDI error: {err}"));
                    let ports = MidiReceiver::list_ports();
                    if ports.is_empty() {
                        ui.label("No MIDI ports detected.");
                    } else {
                        ui.label("Available ports:");
                        for p in &ports {
                            ui.label(format!("  • {p}"));
                        }
                    }
                    ui.add_space(4.0);
                }
            });
        });

        egui::Panel::bottom("feedback").show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(12.0);

                if song_is_complete {
                    let message = if self.last_tap.is_some() {
                        "Complete! You reached the end.".to_string()
                    } else if self.practice.is_some() {
                        "Practice complete! You played the whole piece perfectly, in time and at full tempo.".to_string()
                    } else {
                        let total = self.progress().map_or(0, |(_, t)| t);
                        format!("Complete! {}/{} notes correct{}.", self.score.correct, total, accuracy_str)
                    };
                    ui.colored_label(Color32::from_rgb(50, 180, 80), message);
                    if self.last_tap.is_some() {
                        self.show_answer(ui);
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Restart [Ctrl+R]").clicked() {
                            self.restart_song();
                        }
                        if midi_file_info.is_some() && ui.button("Load New Song").clicked() {
                            self.load_midi_file();
                        }
                    });
                } else if let Some((count, first_key)) = mode_state {
                    if count == 0 {
                        ui.label("Press any 2 MIDI keys to set the training range — order doesn't matter.");
                    } else if let Some(k) = first_key {
                        ui.label(format!("Got {} — press one more key to complete the range.", Note::new(k)));
                    }
                    if ui.button("Cancel [Esc]").clicked() {
                        self.mode = AppMode::Playing;
                    }
                } else if self.practice.is_some() {
                    self.practice_feedback(ui);
                } else {
                    let is_midi_file = midi_file_info.is_some();
                    match self.feedback {
                        Feedback::Waiting => {
                            if let Some((idx, total)) = self.song.progress() {
                                ui.label(format!("Note {}/{} — play the note shown on the staff.", idx + 1, total));
                            } else {
                                ui.label(format!(
                                    "Play the note shown on the staff.  [Box {current_box}  |  fast threshold: {FAST_THRESHOLD_MS}ms]"
                                ));
                            }
                            self.show_answer(ui);
                            ui.weak(TAP_HINT);
                            if ui.button("Skip").clicked() {
                                self.skip_note();
                            }
                        }
                        Feedback::Correct(note) => {
                            let latency_ms = self.note_shown_at
                                .map_or(0, |t| t.elapsed().as_millis());
                            if is_midi_file {
                                ui.colored_label(
                                    Color32::from_rgb(50, 180, 80),
                                    format!("Correct! ({note})  {latency_ms}ms — next note…"),
                                );
                            } else {
                                let speed = if latency_ms <= u128::from(FAST_THRESHOLD_MS) { "fast" } else { "slow" };
                                ui.colored_label(
                                    Color32::from_rgb(50, 180, 80),
                                    format!("Correct! ({note})  {latency_ms}ms [{speed}] → Box {current_box}  — next note coming…"),
                                );
                            }
                            if ui.button("Next now").clicked() {
                                self.advance_to_next();
                            }
                        }
                        Feedback::Wrong { expected, got } => {
                            if is_midi_file {
                                ui.colored_label(
                                    Color32::from_rgb(210, 60, 60),
                                    format!("Wrong — expected {expected}, got {got}. Try again."),
                                );
                            } else {
                                ui.colored_label(
                                    Color32::from_rgb(210, 60, 60),
                                    format!("Wrong — expected {expected}, got {got}. Try again.  [Box {current_box}]"),
                                );
                            }
                            if ui.button("Skip").clicked() {
                                self.skip_note();
                            }
                        }
                        Feedback::OffBeat { .. } | Feedback::Extra(_) => {} // only happen in practice
                        Feedback::OutOfRange(note) => {
                            let (lo, hi) = self.song.as_random()
                                .map_or((0, 127), |r| (r.active_low, r.active_high));
                            ui.colored_label(
                                Color32::from_rgb(180, 140, 50),
                                format!("You played {note} — outside the training range ({} – {}). Expected: {}.",
                                    Note::new(lo), Note::new(hi), self.current_note),
                            );
                            if ui.button("Skip").clicked() {
                                self.skip_note();
                            }
                        }
                    }
                }
                ui.add_space(12.0);
            });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            let rect = ui.available_rect_before_wrap();
            let (staff_rect, kb_rect) = if self.show_keyboard {
                let kb_height = (rect.height() * 0.20).max(60.0);
                let staff =
                    Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.max.y - kb_height));
                let kb =
                    Rect::from_min_max(Pos2::new(rect.min.x, rect.max.y - kb_height), rect.max);
                (staff, Some(kb))
            } else {
                (rect, None)
            };
            let new_page_size = self.draw_staff(ui.painter(), staff_rect);
            if new_page_size != self.page_size {
                self.resize_page(new_page_size);
            }
            self.draw_played_tempo(ui.painter(), staff_rect);
            if let Some(kb) = kb_rect {
                self.draw_keyboard(ui.painter(), kb);
            }
        });

        self.save_changes();
    }

    fn on_exit(&mut self) {
        // The last note was right, so it does not have to be played again.
        if matches!(self.feedback, Feedback::Correct(_)) {
            self.advance_to_next();
        }
        self.save_changes();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Notes outside the training range ──────────────────────────────────────

    fn shown_wrong_note(app: &TrainerApp) -> Option<u8> {
        wrong_flash_note(app.last_key_result, Instant::now())
    }

    #[test]
    fn out_of_range_note_near_a_staff_is_shown_but_not_scored() {
        let mut app = TrainerApp::without_midi(Config::default(), AppState::default());
        app.handle_out_of_range_note(81); // A5
        assert_eq!(shown_wrong_note(&app), Some(81));
        assert!(matches!(app.feedback, Feedback::OutOfRange(_)));
        assert_eq!(app.score.attempts, 0);
        // Too far from the staff: only named, and it replaces the note above.
        app.handle_out_of_range_note(83); // B5
        assert_eq!(shown_wrong_note(&app), None);
        assert!(matches!(app.feedback, Feedback::OutOfRange(_)));
    }

    #[test]
    fn out_of_range_note_after_a_correct_one_moves_on_first() {
        let mut app = TrainerApp::without_midi(Config::default(), AppState::default());
        app.handle_midi_note(app.current_note.midi, Instant::now());
        app.handle_out_of_range_note(81);
        assert_eq!(app.page_cursor, 1);
        assert!(
            app.correct_at.is_none(),
            "the wrong note must not be cut short"
        );
        assert_eq!(shown_wrong_note(&app), Some(81));
    }

    #[test]
    fn practice_shows_a_wrong_note_outside_the_range_as_a_mistake() {
        let mut app = practising_app();
        app.handle_midi_note(81, Instant::now());
        assert_eq!(shown_wrong_note(&app), Some(81));
        assert!(app.mistake_at.is_some());
    }

    // ── Practice ──────────────────────────────────────────────────────────────

    fn practising_app() -> TrainerApp {
        let mut app = TrainerApp::without_midi(Config::default(), AppState::default());
        app.toggle_practice();
        app
    }

    fn stage(app: &TrainerApp) -> usize {
        app.practice.as_ref().unwrap().stage().0
    }

    /// Plays correct notes `gap` apart until the next stage, and returns the
    /// time after the last one was shown.
    fn play_stage(app: &mut TrainerApp, mut now: Instant, gap: Duration) -> Instant {
        while !app.practice.as_ref().unwrap().on_last_note() {
            let pos = app.progress();
            app.handle_midi_note(app.current_note.midi, now);
            if matches!(app.feedback, Feedback::Correct(_)) {
                app.advance_to_next();
            }
            assert_ne!(app.progress(), pos, "the note was not accepted");
            now += gap;
            app.update_practice(now);
        }
        app.handle_midi_note(app.current_note.midi, now);
        assert!(matches!(app.feedback, Feedback::Correct(_)));
        app.advance_to_next();
        now + gap
    }

    #[test]
    fn practice_reaches_the_end_and_measures_the_tempo() {
        let mut app = practising_app();
        let mut now = Instant::now();
        // 4 random bars: 10 stages of notes only, however fast they are played.
        for expected in 1..=10 {
            assert_eq!(stage(&app), expected);
            now = play_stage(&mut app, now, Duration::from_millis(300));
        }
        while !app.is_complete() {
            let bpm = app.practice.as_ref().unwrap().target_bpm().unwrap();
            now = play_stage(&mut app, now, Duration::from_secs_f32(60.0 / bpm));
            assert!((app.played_tempo.bpm().unwrap() - bpm).abs() < 0.5);
        }
        assert_eq!(app.score.correct, app.score.attempts);
        let attempts = app.score.attempts;
        app.handle_midi_note(app.current_note.midi, now);
        assert_eq!(app.score.attempts, attempts, "nothing is left to play");
    }

    #[test]
    fn practice_mistake_restarts_only_the_current_stage() {
        let mut app = practising_app();
        let now = play_stage(&mut app, Instant::now(), Duration::from_millis(300));
        let first = app.current_note.midi;
        app.handle_midi_note(first, now);
        app.handle_midi_note(app.page[1].midi, now);
        assert_eq!(app.progress(), Some((1, 4)));
        // A key outside every range is wrong too.
        let wrong = now + Duration::from_millis(500);
        app.handle_midi_note(127, wrong);
        assert!(matches!(app.feedback, Feedback::Wrong { .. }));
        app.update_practice(wrong + Duration::from_millis(100));
        assert!(
            matches!(app.feedback, Feedback::Wrong { .. }),
            "the mistake is shown first"
        );
        app.update_practice(wrong + Duration::from_millis(WRONG_DISPLAY_MS));
        assert_eq!((stage(&app), app.progress()), (2, Some((0, 4))));
        assert_eq!(app.current_note.midi, first);
    }

    #[test]
    fn extra_key_after_the_last_note_restarts_the_stage() {
        for delay in [20, 400] {
            let mut app = practising_app();
            let bar: Vec<u8> = app.page.iter().map(|n| n.midi).collect();
            let mut now = Instant::now();
            for &midi in &bar {
                now += Duration::from_millis(300);
                app.handle_midi_note(midi, now);
            }
            assert!(matches!(app.feedback, Feedback::Correct(_)));
            now += Duration::from_millis(delay);
            app.handle_midi_note(127, now);
            assert_eq!(stage(&app), 1, "a spoiled run must not complete the stage");
            app.update_practice(now + Duration::from_millis(WRONG_DISPLAY_MS));
            assert_eq!((stage(&app), app.progress()), (1, Some((0, 4))));
        }
    }

    #[test]
    fn next_stage_can_start_while_the_last_note_is_still_shown() {
        let mut app = practising_app();
        let next = app.practice.as_ref().unwrap().notes()[4].midi;
        let mut now = Instant::now();
        for _ in 0..4 {
            if matches!(app.feedback, Feedback::Correct(_)) {
                app.advance_to_next();
            }
            app.handle_midi_note(app.current_note.midi, now);
            now += Duration::from_millis(300);
        }
        app.handle_midi_note(next, now);
        assert_eq!((stage(&app), app.progress()), (2, Some((0, 4))));
        assert!(matches!(app.feedback, Feedback::Correct(_)));
    }

    #[test]
    fn resizing_keeps_the_played_notes_on_the_page() {
        let mut app = practising_app();
        let bar: Vec<u8> = app.page.iter().map(|n| n.midi).collect();
        app.handle_midi_note(bar[0], Instant::now());
        app.advance_to_next();
        app.resize_page(12);
        let shown: Vec<u8> = app.page.iter().map(|n| n.midi).collect();
        assert_eq!((shown, app.page_cursor), (bar.clone(), 1));
        // Too small to keep the played note: start the page at the current one.
        app.resize_page(1);
        assert_eq!((app.page[0].midi, app.page_cursor), (bar[1], 0));
        assert_eq!(app.current_note.midi, bar[1]);
    }

    #[test]
    fn practice_can_start_over_before_the_mistake_disappears() {
        let mut app = practising_app();
        let now = Instant::now();
        let first = app.current_note.midi;
        app.handle_midi_note(127, now);
        // Part of the same fumble.
        app.handle_midi_note(first, now + Duration::from_millis(50));
        assert!(matches!(app.feedback, Feedback::Wrong { .. }));
        app.handle_midi_note(first, now + Duration::from_millis(400));
        assert!(matches!(app.feedback, Feedback::Correct(_)));
    }

    #[test]
    fn timed_practice_restarts_when_a_note_is_early_or_missing() {
        let mut app = practising_app();
        for _ in 0..4 {
            app.change_stage(Practice::next_level);
        }
        let now = Instant::now();
        app.handle_midi_note(app.current_note.midi, now);
        assert_eq!(app.progress(), Some((1, 16)), "timed notes move on at once");
        app.handle_midi_note(app.current_note.midi, now + Duration::from_millis(400));
        assert!(matches!(
            app.feedback,
            Feedback::OffBeat { early: true, .. }
        ));

        app.change_stage(Practice::restart_stage);
        app.handle_midi_note(app.current_note.midi, now);
        app.update_practice(now + Duration::from_secs(1));
        assert!(matches!(app.feedback, Feedback::Waiting));
        app.update_practice(now + Duration::from_secs(5));
        assert!(matches!(
            app.feedback,
            Feedback::OffBeat { early: false, .. }
        ));
    }

    #[test]
    fn leaving_practice_returns_to_the_same_place_in_the_song() {
        let mut app = TrainerApp::without_midi(Config::default(), AppState::default());
        app.advance_to_next();
        let before: Vec<u8> = app.song.peek(4).iter().map(|n| n.midi).collect();
        app.toggle_practice();
        play_stage(&mut app, Instant::now(), Duration::from_millis(300));
        app.toggle_practice();
        let after: Vec<u8> = app.page.iter().take(4).map(|n| n.midi).collect();
        assert_eq!(before, after);
    }

    // ── Playing with the space bar ────────────────────────────────────────────

    #[test]
    fn taps_move_through_random_notes_without_scoring_and_back_again() {
        let mut app = TrainerApp::without_midi(Config::default(), AppState::default());
        app.resize_page(4);
        let boxes = app.song.as_random().unwrap().state().boxes;
        let notes: Vec<u8> = app.peek_notes(7).iter().map(|n| n.midi).collect();
        let t0 = Instant::now();
        for (i, &midi) in (0..).zip(&notes[..6]) {
            assert_eq!(app.current_note.midi, midi);
            app.tap(t0 + Duration::from_millis(500) * i);
        }
        assert!((app.played_tempo.bpm().unwrap() - 120.0).abs() < 0.5);
        assert_eq!((app.score.correct, app.score.attempts), (0, 0));
        assert_eq!(app.song.as_random().unwrap().state().boxes, boxes);
        for &midi in notes[..6].iter().rev() {
            app.go_back();
            assert_eq!(app.current_note.midi, midi);
            assert_eq!(app.page[app.page_cursor].midi, midi);
        }
        app.go_back();
        assert_eq!(app.current_note.midi, notes[0], "nothing comes before");
        assert_eq!(app.peek_notes(7).len(), 7);
    }

    #[test]
    fn going_back_from_a_note_just_played_returns_to_it() {
        let mut app = TrainerApp::without_midi(Config::default(), AppState::default());
        let first = app.current_note.midi;
        app.handle_midi_note(first, Instant::now());
        app.go_back();
        assert_eq!((app.current_note.midi, app.page_cursor), (first, 0));
        assert!(matches!(app.feedback, Feedback::Waiting));
    }

    #[test]
    fn a_tap_plays_a_whole_chord_and_going_back_returns_to_its_start() {
        let chord = |midi, onset| Note {
            onset,
            start: f32::from(u8::try_from(onset).unwrap()),
            ..Note::new(midi)
        };
        let notes = vec![chord(60, 0), chord(64, 0), chord(67, 1), chord(71, 1)];
        let mut app = practising_app();
        app.practice = Practice::new(notes, 60.0, app.config.timing_margins());
        app.load_page();
        let now = Instant::now();
        app.tap(now);
        assert_eq!(app.progress(), Some((2, 4)));
        // Half of the next chord on the MIDI keyboard.
        app.handle_midi_note(67, now);
        app.go_back();
        assert_eq!(app.progress(), Some((2, 4)));
        app.go_back();
        assert_eq!((app.progress(), app.page_cursor), (Some((0, 4)), 0));
        app.tap(now);
        app.tap(now);
        assert!(matches!(app.feedback, Feedback::Correct(_)));
        app.go_back();
        assert_eq!(app.progress(), Some((2, 4)), "the whole chord is undone");
    }

    /// An app at the first timed stage of a random piece, and its beat.
    fn timed_app() -> (TrainerApp, Duration) {
        let mut app = practising_app();
        for _ in 0..4 {
            app.change_stage(Practice::next_level);
        }
        let bpm = app.practice.as_ref().unwrap().target_bpm().unwrap();
        (app, Duration::from_secs_f32(60.0 / bpm))
    }

    #[test]
    fn taps_in_time_complete_a_timed_stage() {
        let (mut app, beat) = timed_app();
        let before = stage(&app);
        let t0 = Instant::now();
        for i in 0..16 {
            app.tap(t0 + beat * i);
        }
        assert!(matches!(app.feedback, Feedback::Correct(_)));
        app.tap(t0 + beat * 16);
        assert_eq!((stage(&app), app.progress()), (before + 1, Some((1, 16))));
        assert_eq!(app.score.attempts, 0);
    }

    #[test]
    fn taps_off_the_beat_are_shown_but_are_no_mistakes() {
        for (factor, expected) in [
            (0.5, Timing::Early),
            (1.0, Timing::OnTime),
            (3.0, Timing::Late),
        ] {
            let (mut app, beat) = timed_app();
            let t0 = Instant::now();
            app.tap(t0);
            assert!(app.last_tap.as_ref().unwrap().timing.is_none());
            let now = t0 + beat.mul_f32(factor);
            app.update_practice(now);
            app.tap(now);
            let (offset, timing) = app.last_tap.as_ref().unwrap().timing.unwrap();
            assert_eq!(timing, expected);
            assert!((offset - beat.as_secs_f32() * (factor - 1.0)).abs() < 0.01);
            assert!(app.mistake_at.is_none());
            assert_eq!(app.progress(), Some((2, 16)));
        }
    }

    #[test]
    fn taps_show_whether_reading_keeps_up_with_the_beat() {
        // A random piece has 80 beats a minute.
        for (ms, notes, expected) in [
            (700, 86.0, "86 BPM, keeping up with the 80 BPM beat"),
            (1000, 60.0, "60 BPM, behind the 80 BPM beat"),
        ] {
            let mut app = TrainerApp::without_midi(Config::default(), AppState::default());
            let t0 = Instant::now();
            app.tap(t0);
            assert!(app.pace().is_none());
            for i in 1..6 {
                app.tap(t0 + Duration::from_millis(ms) * i);
            }
            let speed = app.played_tempo.notes_per_minute().unwrap();
            assert!((speed - notes).abs() < 0.5);
            assert_eq!(app.pace().unwrap().0, expected);
        }
        // A timed stage has its own, slower beat.
        let (mut app, beat) = timed_app();
        let t0 = Instant::now();
        app.tap(t0);
        app.tap(t0 + beat);
        assert_eq!(
            app.pace().unwrap().0,
            "40 BPM, keeping up with the 40 BPM beat"
        );
    }

    #[test]
    fn a_late_note_on_the_midi_keyboard_is_still_a_mistake_after_a_tap() {
        let (mut app, beat) = timed_app();
        let t0 = Instant::now();
        app.tap(t0);
        app.handle_midi_note(app.current_note.midi, t0 + beat * 3);
        assert!(matches!(app.feedback, Feedback::OffBeat { .. }));
        assert!(app.last_tap.is_none());
    }

    #[test]
    fn the_answer_is_hidden_until_the_note_is_played() {
        let mut app = TrainerApp::without_midi(Config::default(), AppState::default());
        let first = app.current_note;
        assert_eq!(app.expected_key(), None);
        assert_eq!(app.answer().0, "Note: ?");
        app.tap(Instant::now());
        assert_eq!(app.expected_key(), None, "the next note is still a secret");
        assert_eq!(app.answer().0, format!("Last note: {first}"));
        app.go_back();
        assert_eq!(app.answer().0, "Note: ?");
        // A mistake gives the answer too.
        app.handle_midi_note(127, Instant::now());
        assert_eq!(app.expected_key(), Some(first.midi));
    }

    #[test]
    fn the_last_note_of_a_stage_stays_revealed_in_the_next_one() {
        let mut app = practising_app();
        let last = app.page[3];
        for _ in 0..4 {
            app.tap(Instant::now());
        }
        app.advance_to_next();
        assert_eq!(stage(&app), 2);
        assert_eq!(app.answer().0, format!("Last note: {last}"));
        app.change_stage(Practice::next_stage);
        assert_eq!(app.answer().0, "Note: ?");
    }

    #[test]
    fn a_timed_run_with_a_step_back_has_to_be_played_again() {
        let (mut app, beat) = timed_app();
        let before = stage(&app);
        let t0 = Instant::now();
        app.handle_midi_note(app.current_note.midi, t0);
        app.handle_midi_note(app.current_note.midi, t0 + beat);
        app.go_back();
        assert_eq!(app.progress(), Some((1, 16)));
        // Take all the time in the world: the next note starts the clock.
        let t1 = t0 + beat * 20;
        app.update_practice(t1);
        for i in 0..15 {
            app.handle_midi_note(app.current_note.midi, t1 + beat * i);
        }
        assert!(matches!(app.feedback, Feedback::Correct(_)));
        app.advance_to_next();
        assert_eq!((stage(&app), app.progress()), (before, Some((0, 16))));
        // With the space bar nothing counts as a mistake, so going back is fine.
        app.tap(t1);
        app.go_back();
        for i in 0..16 {
            app.tap(t1 + beat * (20 + i));
        }
        app.advance_to_next();
        assert_eq!(stage(&app), before + 1);
    }

    #[test]
    fn going_back_works_after_the_end_of_a_song() {
        let path = midi_file("back");
        let mut app = app_with_file(&path);
        for _ in 0..13 {
            app.tap(Instant::now());
        }
        assert!(app.is_complete());
        app.go_back();
        assert_eq!(
            (app.current_note.midi, app.progress()),
            (71, Some((11, 12)))
        );
        std::fs::remove_file(path).unwrap();
    }

    // ── Saved state ───────────────────────────────────────────────────────────

    /// The program after stopping and starting again.
    fn restarted(app: &TrainerApp) -> TrainerApp {
        let new = TrainerApp::without_midi(Config::default(), app.state());
        assert_eq!(new.state(), app.state());
        new
    }

    fn upcoming(app: &TrainerApp) -> Vec<(u8, usize)> {
        app.peek_notes(16).iter().map(|n| (n.midi, n.bar)).collect()
    }

    /// Writes a file with three bars of four quarter notes each.
    fn midi_file(name: &str) -> std::path::PathBuf {
        let mut track = Vec::new();
        for midi in 60..72 {
            track.extend([0, 0x90, midi, 80, 96, 0x80, midi, 0]);
        }
        track.extend([0, 0xFF, 0x2F, 0]);
        let mut data = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk".to_vec();
        data.extend(u32::try_from(track.len()).unwrap().to_be_bytes());
        data.extend(track);
        let path = std::env::temp_dir().join(format!("trainer-{}-{name}.mid", std::process::id()));
        std::fs::write(&path, data).unwrap();
        path
    }

    fn app_with_file(path: &Path) -> TrainerApp {
        let mut app = TrainerApp::without_midi(Config::default(), AppState::default());
        app.song = Song::MidiFile(MidiFileSong::load(path).unwrap());
        app.reset_page();
        app
    }

    #[test]
    fn random_session_continues_after_a_restart() {
        let mut app = TrainerApp::without_midi(Config::default(), AppState::default());
        app.set_active_range(48, 72);
        app.show_keyboard = false;
        for _ in 0..5 {
            app.handle_midi_note(app.current_note.midi, Instant::now());
            app.advance_to_next();
        }
        app.handle_midi_note(127, Instant::now());
        let new = restarted(&app);
        assert_eq!(upcoming(&new), upcoming(&app));
        assert_eq!(new.current_note.midi, app.current_note.midi);
        assert_eq!((new.score.correct, new.score.attempts), (5, 6));
        assert!(!new.show_keyboard);
        let boxes = |a: &TrainerApp| a.song.as_random().unwrap().box_counts();
        assert_eq!(boxes(&new), boxes(&app));
        assert!(boxes(&new)[0] < 15, "some notes have moved up");
    }

    #[test]
    fn practice_of_a_random_piece_continues_at_the_start_of_the_stage() {
        let mut app = practising_app();
        let now = play_stage(&mut app, Instant::now(), Duration::from_millis(300));
        let stage_notes = upcoming(&app);
        app.handle_midi_note(app.current_note.midi, now);
        app.advance_to_next();
        let mut new = restarted(&app);
        assert_eq!((stage(&new), new.progress()), (2, Some((0, 4))));
        assert_eq!(upcoming(&new), stage_notes);
        new.toggle_practice();
        app.toggle_practice();
        assert_eq!(upcoming(&new), upcoming(&app));
    }

    #[test]
    fn midi_file_and_its_practice_continue_after_a_restart() {
        let path = midi_file("continue");
        let mut app = app_with_file(&path);
        app.advance_to_next();
        app.advance_to_next();
        let new = restarted(&app);
        assert_eq!(new.progress(), Some((2, 12)));
        assert_eq!(new.current_note.midi, 62);
        app.toggle_practice();
        for _ in 0..4 {
            app.change_stage(Practice::next_level);
        }
        let new = restarted(&app);
        std::fs::remove_file(path).unwrap();
        assert_eq!(stage(&new), 8);
        assert_eq!(new.practice.as_ref().unwrap().target_bpm(), Some(72.0));
        assert_eq!(new.page.len(), 8);
    }

    #[test]
    fn midi_file_that_is_missing_for_a_while_is_not_forgotten() {
        let path = midi_file("missing");
        let mut app = app_with_file(&path);
        app.toggle_practice();
        app.change_stage(Practice::next_level);
        let away = path.with_extension("away");
        std::fs::rename(&path, &away).unwrap();
        let mut without = TrainerApp::without_midi(Config::default(), app.state());
        assert!(without.song_error.is_some());
        assert!(without.song.as_random().is_some() && without.practice.is_none());
        without.toggle_practice();
        let still_without = restarted(&without);
        std::fs::rename(&away, &path).unwrap();
        let new = TrainerApp::without_midi(Config::default(), still_without.state());
        std::fs::remove_file(&path).unwrap();
        assert!(new.song.as_midi_file().is_some() && new.song_error.is_none());
        assert_eq!(stage(&new), 4);
    }

    #[test]
    fn notes_outside_a_smaller_keyboard_are_not_restored() {
        let app = practising_app();
        let config = Config {
            midi_low: 60,
            midi_high: 62,
            ..Config::default()
        };
        let mut state = app.state();
        state.random.as_mut().unwrap().piece[0] = 41;
        let new = TrainerApp::without_midi(config, state);
        assert!(new.practice.is_none());
        let notes = upcoming(&new);
        assert_eq!(notes.len(), 16);
        assert!(notes.iter().all(|&(midi, _)| (60..=62).contains(&midi)));
    }

    // ── piano_is_black ────────────────────────────────────────────────────────

    #[test]
    fn black_keys_are_the_five_sharps() {
        // Within an octave, only C#/D#/F#/G#/A# are black.
        for pc in [1u8, 3, 6, 8, 10] {
            assert!(piano_is_black(pc), "pitch class {pc} should be black");
            assert!(
                piano_is_black(pc + 12),
                "pitch class {pc} + octave should be black"
            );
        }
    }

    #[test]
    fn white_keys_are_the_seven_naturals() {
        for pc in [0u8, 2, 4, 5, 7, 9, 11] {
            assert!(!piano_is_black(pc), "pitch class {pc} should be white");
        }
    }

    #[test]
    fn black_pattern_repeats_every_octave() {
        for midi in 21u8..=96 {
            assert_eq!(
                piano_is_black(midi),
                piano_is_black(midi + 12),
                "black/white should repeat at octave for MIDI {midi}"
            );
        }
    }

    #[test]
    fn piano_range_boundaries_are_white() {
        assert!(!piano_is_black(21), "A0 (MIDI 21) should be white");
        assert!(!piano_is_black(108), "C8 (MIDI 108) should be white");
    }

    #[test]
    fn a_sharp_is_black() {
        // A#0 = MIDI 22
        assert!(piano_is_black(22));
    }

    #[test]
    fn exactly_five_black_keys_per_octave() {
        let black_count = (0u8..12).filter(|&pc| piano_is_black(pc)).count();
        assert_eq!(black_count, 5);
    }

    #[test]
    fn exactly_seven_white_keys_per_octave() {
        let white_count = (0u8..12).filter(|&pc| !piano_is_black(pc)).count();
        assert_eq!(white_count, 7);
    }

    // ── piano_white_idx ───────────────────────────────────────────────────────

    #[test]
    fn a0_is_white_key_zero() {
        assert_eq!(piano_white_idx(21), 0);
    }

    #[test]
    fn b0_is_white_key_one() {
        // MIDI 23 = B0
        assert_eq!(piano_white_idx(23), 1);
    }

    #[test]
    fn c1_is_white_key_two() {
        // MIDI 24 = C1
        assert_eq!(piano_white_idx(24), 2);
    }

    #[test]
    fn white_keys_in_first_octave_fragment() {
        // A0=0, B0=1, then C1 starts at 2
        assert_eq!(piano_white_idx(21), 0); // A0
        assert_eq!(piano_white_idx(23), 1); // B0
        assert_eq!(piano_white_idx(24), 2); // C1
        assert_eq!(piano_white_idx(26), 3); // D1
        assert_eq!(piano_white_idx(28), 4); // E1
        assert_eq!(piano_white_idx(29), 5); // F1
        assert_eq!(piano_white_idx(31), 6); // G1
        assert_eq!(piano_white_idx(33), 7); // A1
        assert_eq!(piano_white_idx(35), 8); // B1
        assert_eq!(piano_white_idx(36), 9); // C2
    }

    #[test]
    fn middle_c_is_white_key_23() {
        // C4 = MIDI 60: 2 (A0-B0) + 7*(3 octaves C1-B3) = 23
        assert_eq!(piano_white_idx(60), 23);
    }

    #[test]
    fn c4_neighbours() {
        assert_eq!(piano_white_idx(59), 22); // B3
        assert_eq!(piano_white_idx(60), 23); // C4
        assert_eq!(piano_white_idx(62), 24); // D4
        assert_eq!(piano_white_idx(64), 25); // E4
        assert_eq!(piano_white_idx(65), 26); // F4
        assert_eq!(piano_white_idx(67), 27); // G4
        assert_eq!(piano_white_idx(69), 28); // A4
        assert_eq!(piano_white_idx(71), 29); // B4
        assert_eq!(piano_white_idx(72), 30); // C5
    }

    #[test]
    fn c8_is_white_key_51() {
        // MIDI 108 = C8, the last white key on an 88-key piano
        assert_eq!(piano_white_idx(108), 51);
    }

    #[test]
    fn seven_new_white_keys_per_octave() {
        // Each octave from C adds exactly 7 white keys.
        for start in [24u8, 36, 48, 60, 72, 84] {
            let idx_start = piano_white_idx(start);
            let idx_next_c = piano_white_idx(start + 12);
            assert_eq!(
                idx_next_c - idx_start,
                7,
                "Octave from MIDI {start} should add 7 white keys"
            );
        }
    }

    #[test]
    fn white_key_indices_are_strictly_ascending() {
        let mut prev = piano_white_idx(21);
        for midi in 22u8..=108 {
            if piano_is_black(midi) {
                continue;
            }
            let curr = piano_white_idx(midi);
            assert_eq!(
                curr,
                prev + 1,
                "White key indices must be consecutive (MIDI {midi})"
            );
            prev = curr;
        }
    }

    #[test]
    fn total_white_keys_in_piano_range() {
        let count = (21u8..=108).filter(|&m| !piano_is_black(m)).count();
        assert_eq!(count, 52, "An 88-key piano has 52 white keys");
    }

    // ── piano_key_center_x ────────────────────────────────────────────────────

    const WW: f32 = 10.0; // test white-key width

    #[test]
    fn a0_center_is_half_white_width() {
        // A0 = white key 0; center = 0.5 * WW
        assert!((piano_key_center_x(21, WW) - 5.0).abs() < 1e-4);
    }

    #[test]
    fn b0_center() {
        // B0 = white key 1; center = 1.5 * WW
        assert!((piano_key_center_x(23, WW) - 15.0).abs() < 1e-4);
    }

    #[test]
    fn a_sharp0_center_is_between_a0_and_b0() {
        // A#0 is between A0 (ends at WW) and B0 (starts at WW): center = WW
        let cx = piano_key_center_x(22, WW);
        assert!(
            (cx - 10.0).abs() < 1e-4,
            "A#0 center should be {WW}, got {cx}"
        );
    }

    #[test]
    fn c1_center() {
        // C1 = white key 2; center = 2.5 * WW
        assert!((piano_key_center_x(24, WW) - 25.0).abs() < 1e-4);
    }

    #[test]
    fn c_sharp1_center_is_between_c1_and_d1() {
        // C#1 black: right edge of C1 (white key 2) = 3 * WW = 30.0
        let cx = piano_key_center_x(25, WW);
        assert!(
            (cx - 30.0).abs() < 1e-4,
            "C#1 center should be 30.0, got {cx}"
        );
    }

    #[test]
    fn c8_center_is_last_key() {
        // C8 = white key 51; center = 51.5 * WW
        let cx = piano_key_center_x(108, WW);
        assert!(
            (cx - 515.0).abs() < 1e-4,
            "C8 center should be 515.0, got {cx}"
        );
    }

    #[test]
    fn black_key_center_always_between_adjacent_white_keys() {
        // For every black key, its center must lie strictly between the centers of
        // the white keys immediately to its left and right.
        for midi in 22u8..=108 {
            if !piano_is_black(midi) {
                continue;
            }
            let left_center = piano_key_center_x(midi - 1, WW);
            let right_center = piano_key_center_x(midi + 1, WW);
            let black_center = piano_key_center_x(midi, WW);
            assert!(
                black_center > left_center && black_center < right_center,
                "Black key MIDI {midi} center {black_center} not between {left_center} and {right_center}"
            );
        }
    }

    #[test]
    fn white_key_centers_are_one_white_width_apart() {
        let mut prev_center = piano_key_center_x(21, WW);
        for midi in 22u8..=108 {
            if piano_is_black(midi) {
                continue;
            }
            let curr_center = piano_key_center_x(midi, WW);
            let gap = (curr_center - prev_center - WW).abs();
            assert!(
                gap < 1e-3,
                "Adjacent white keys should be WW apart (MIDI {midi}): gap={gap}"
            );
            prev_center = curr_center;
        }
    }

    // ── piano_key_color ───────────────────────────────────────────────────────

    const BASE: Color32 = Color32::from_gray(245);

    // ── wrong_flash_note ──────────────────────────────────────────────────────

    #[test]
    fn wrong_flash_note_none_without_key_press() {
        assert_eq!(wrong_flash_note(None, Instant::now()), None);
    }

    #[test]
    fn wrong_flash_note_shows_recent_wrong_press() {
        let t = Instant::now();
        assert_eq!(
            wrong_flash_note(Some((62, false, t)), t + Duration::from_millis(100)),
            Some(62)
        );
    }

    #[test]
    fn wrong_flash_note_ignores_correct_press() {
        let t = Instant::now();
        assert_eq!(wrong_flash_note(Some((60, true, t)), t), None);
    }

    #[test]
    fn wrong_flash_note_expires() {
        let t = Instant::now();
        let later = t + Duration::from_millis(WRONG_DISPLAY_MS);
        assert_eq!(wrong_flash_note(Some((62, false, t)), later), None);
    }

    #[test]
    fn non_expected_key_with_no_flash_returns_base() {
        let color = piano_key_color(60, Some(62), None, BASE);
        assert_eq!(color, BASE);
    }

    #[test]
    fn expected_key_with_no_flash_returns_gold() {
        let color = piano_key_color(60, Some(60), None, BASE);
        assert_eq!(color, GOLD);
    }

    #[test]
    fn correct_flash_on_played_key_returns_green() {
        let color = piano_key_color(60, Some(60), Some((60, true)), BASE);
        assert_eq!(color, GREEN);
    }

    #[test]
    fn wrong_flash_on_played_key_returns_red() {
        let color = piano_key_color(60, Some(60), Some((60, false)), BASE);
        assert_eq!(color, RED);
    }

    #[test]
    fn correct_flash_on_different_key_does_not_affect_other_keys() {
        // Flash is on MIDI 62; MIDI 60 is expected — should still show gold.
        let color = piano_key_color(60, Some(60), Some((62, true)), BASE);
        assert_eq!(color, GOLD);
    }

    #[test]
    fn wrong_flash_on_different_key_does_not_affect_other_keys() {
        // Flash is on MIDI 62; MIDI 60 is expected — should still show gold.
        let color = piano_key_color(60, Some(60), Some((62, false)), BASE);
        assert_eq!(color, GOLD);
    }

    #[test]
    fn correct_flash_key_shows_green_even_if_not_expected() {
        // MIDI 62 was played correctly; it is not the expected note — still green.
        let color = piano_key_color(62, Some(60), Some((62, true)), BASE);
        assert_eq!(color, GREEN);
    }

    #[test]
    fn wrong_flash_key_shows_red_even_if_not_expected() {
        let color = piano_key_color(62, Some(60), Some((62, false)), BASE);
        assert_eq!(color, RED);
    }

    #[test]
    fn green_takes_priority_over_gold_when_flash_is_on_expected_key() {
        // Correct flash on the expected key: green wins over gold.
        let color = piano_key_color(60, Some(60), Some((60, true)), BASE);
        assert_eq!(color, GREEN, "green should take priority over gold");
    }

    #[test]
    fn red_takes_priority_over_gold_when_flash_is_on_expected_key() {
        // Wrong flash on the expected key: red wins over gold.
        let color = piano_key_color(60, Some(60), Some((60, false)), BASE);
        assert_eq!(color, RED, "red should take priority over gold");
    }

    #[test]
    fn unrelated_key_with_flash_elsewhere_returns_base() {
        // MIDI 64 is neither expected (60) nor flashed (62): base color.
        let color = piano_key_color(64, Some(60), Some((62, true)), BASE);
        assert_eq!(color, BASE);
    }

    #[test]
    fn no_flash_non_expected_key_always_base() {
        for midi in [21u8, 36, 48, 72, 84, 96, 108] {
            let color = piano_key_color(midi, Some(60), None, BASE);
            assert_eq!(color, BASE, "MIDI {midi} should be base with no flash");
        }
    }
}
