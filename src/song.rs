use crate::scheduler::Scheduler;
use crate::staff::Note;
use crate::state::RandomState;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Snap a raw beat duration to the nearest standard note value.
fn quantize_beats(raw: f32) -> f32 {
    const VALUES: [f32; 5] = [4.0, 2.0, 1.0, 0.5, 0.25];
    VALUES
        .iter()
        .copied()
        .min_by(|&a, &b| {
            (a - raw)
                .abs()
                .partial_cmp(&(b - raw).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or(1.0)
}

const LOOKAHEAD: usize = 16;

/// How many notes back one can go in an endless random session.
const HISTORY: usize = 64;

/// Where going back from `pos` leads: to the start of the chord before, or of
/// the current chord if part of it has been played.
pub fn previous_chord(notes: &[Note], pos: usize) -> usize {
    let chord_start = |i: usize| {
        let onset = notes[i].onset;
        notes[..i]
            .iter()
            .rposition(|n| n.onset != onset)
            .map_or(0, |p| p + 1)
    };
    pos.checked_sub(1).map_or(0, chord_start)
}

/// Length and full-speed tempo of a random piece to practise.
const RANDOM_PIECE_BARS: usize = 4;
pub const RANDOM_PIECE_BPM: f32 = 80.0;

/// Tempo of a MIDI file that does not declare one, as laid down by the standard.
const DEFAULT_BPM: f32 = 120.0;

/// Places the quarter note `note` at `index` in a random session.
fn place_random(note: Note, index: usize, beats_per_measure: u8) -> Note {
    #[allow(clippy::cast_precision_loss)]
    let start = index as f32;
    Note {
        bar: index / usize::from(beats_per_measure),
        onset: index,
        start,
        ..note
    }
}

// ── RandomSong ───────────────────────────────────────────────────────────────

/// A virtual "song" backed by the Leitner scheduler.
/// `size = None` → infinite session; `size = Some(n)` → stops after n notes.
pub struct RandomSong {
    pub active_low: u8,
    pub active_high: u8,
    scheduler: Scheduler,
    /// Current note plus up to LOOKAHEAD upcoming notes.
    queue: VecDeque<Note>,
    /// The last notes before the current one, for going back.  Not saved.
    played: VecDeque<Note>,
    size: Option<usize>,
    pub index: usize,
    pub beats_per_measure: u8,
    pub beat_unit: u8,
}

impl RandomSong {
    pub fn new(low: u8, high: u8, size: Option<usize>) -> Self {
        let mut scheduler = Scheduler::new(low, high);
        let fill = size.map_or(LOOKAHEAD, |s| s.min(LOOKAHEAD));
        let queue = (0..fill).map(|_| scheduler.pick_next()).collect();
        Self {
            active_low: low,
            active_high: high,
            scheduler,
            queue,
            played: VecDeque::new(),
            size,
            index: 0,
            beats_per_measure: 4,
            beat_unit: 4,
        }
    }

    /// Continues a saved endless session.  Notes that are no longer in the range
    /// are left out.
    pub fn restore(low: u8, high: u8, state: &RandomState) -> Self {
        let mut song = Self::new(low, high, None);
        song.index = state.index;
        song.scheduler.restore_boxes(&state.boxes);
        song.queue = state
            .upcoming
            .iter()
            .filter(|&&midi| song.in_range(midi))
            .take(LOOKAHEAD)
            .map(|&midi| Note::new(midi))
            .collect();
        while song.queue.len() < LOOKAHEAD {
            song.queue.push_back(song.scheduler.pick_next());
        }
        song
    }

    /// The session without any practice, for continuing in a later run of the
    /// program.
    pub fn state(&self) -> RandomState {
        RandomState {
            index: self.index,
            upcoming: self.queue.iter().map(|n| n.midi).collect(),
            boxes: self.scheduler.boxes(),
            ..RandomState::default()
        }
    }

    /// Puts a saved practice piece together again, unless some of its notes are
    /// no longer in the range.
    pub fn restore_piece(&self, midis: &[u8]) -> Option<Vec<Note>> {
        midis.iter().all(|&midi| self.in_range(midi)).then(|| {
            midis
                .iter()
                .enumerate()
                .map(|(i, &midi)| place_random(Note::new(midi), i, self.beats_per_measure))
                .collect()
        })
    }

    pub fn advance(&mut self) {
        if let Some(note) = self.queue.pop_front() {
            self.played.push_back(note);
            if self.played.len() > HISTORY {
                self.played.pop_front();
            }
        }
        self.index += 1;
        // Refill unless we have already selected `size` total notes, or still
        // have enough because the player went back.
        let total_selected = self.index + self.queue.len();
        if self.queue.len() < LOOKAHEAD && self.size.is_none_or(|s| total_selected < s) {
            self.queue.push_back(self.scheduler.pick_next());
        }
    }

    /// See [`Song::go_back`].
    pub fn go_back(&mut self, undo: bool) -> usize {
        if undo {
            return 0;
        }
        let Some(note) = self.played.pop_back() else {
            return 0;
        };
        self.queue.push_front(note);
        self.index -= 1;
        1
    }

    pub fn is_complete(&self) -> bool {
        self.size.is_some() && self.queue.is_empty()
    }

    /// `Some((index, size))` when the session has a fixed length, `None` for infinite.
    pub fn progress(&self) -> Option<(usize, usize)> {
        self.size.map(|s| (self.index, s))
    }

    /// Up to `count` upcoming notes starting from the current position.
    pub fn peek(&self, count: usize) -> Vec<Note> {
        self.queue
            .iter()
            .take(count)
            .enumerate()
            .map(|(i, &note)| place_random(note, self.index + i, self.beats_per_measure))
            .collect()
    }

    /// Draws a new fixed piece, leaving the endless session where it is.
    fn new_piece(&mut self) -> Vec<Note> {
        (0..RANDOM_PIECE_BARS * usize::from(self.beats_per_measure))
            .map(|i| place_random(self.scheduler.pick_next(), i, self.beats_per_measure))
            .collect()
    }

    pub fn in_range(&self, midi: u8) -> bool {
        (self.active_low..=self.active_high).contains(&midi)
    }

    pub fn record_correct(&mut self, midi: u8, latency: Duration) {
        self.scheduler.record_correct(midi, latency);
    }

    pub fn record_incorrect(&mut self, midi: u8) {
        self.scheduler.record_incorrect(midi);
    }

    pub fn box_counts(&self) -> [usize; 5] {
        self.scheduler.box_counts()
    }

    pub fn note_box(&self, midi: u8) -> u8 {
        self.scheduler.note_box(midi)
    }

    pub fn restart(&mut self) {
        self.index = 0;
        self.played.clear();
        self.queue.clear();
        let fill = self.size.map_or(LOOKAHEAD, |s| s.min(LOOKAHEAD));
        for _ in 0..fill {
            self.queue.push_back(self.scheduler.pick_next());
        }
    }
}

// ── MidiFileSong ─────────────────────────────────────────────────────────────

/// Converts ticks to bar numbers, following time signature changes.
struct BarMap {
    /// `(first tick, number of the bar starting there, ticks per bar)`.
    sections: Vec<(u64, u64, u64)>,
}

impl BarMap {
    /// `signatures` holds `(tick, numerator, log2 of the denominator)`.
    fn new(mut signatures: Vec<(u64, u8, u8)>, ticks_per_beat: u64) -> Self {
        signatures.sort_by_key(|s| s.0);
        // 4/4 applies until the first declared signature.
        let mut sections = vec![(0, 0, ticks_per_beat * 4)];
        for (tick, num, denom) in signatures {
            let (start, bar, len) = sections[sections.len() - 1];
            // A signature always begins a new bar, even if it cuts one short.
            let bar = bar + (tick - start).div_ceil(len);
            let len = ((ticks_per_beat * 4 * u64::from(num)) >> denom.min(7)).max(1);
            sections.push((tick, bar, len));
        }
        Self { sections }
    }

    fn bar_at(&self, tick: u64) -> usize {
        let i = self.sections.partition_point(|s| s.0 <= tick) - 1;
        let (start, bar, len) = self.sections[i];
        usize::try_from(bar + (tick - start) / len).unwrap_or(usize::MAX)
    }
}

pub struct MidiFileSong {
    /// Where the file is, as an absolute path if possible.
    pub path: PathBuf,
    pub filename: String,
    notes: Vec<Note>,
    pub index: usize,
    pub beats_per_measure: u8,
    pub beat_unit: u8,
    pub bpm: f32,
}

impl MidiFileSong {
    pub fn load(path: &Path) -> Result<Self, String> {
        let data = std::fs::read(path).map_err(|e| format!("Cannot read file: {e}"))?;
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown.mid")
            .to_string();
        Ok(Self {
            path: std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()),
            ..Self::parse(&data, filename)?
        })
    }

    /// Goes to a note, or to the end if there are not that many.
    pub fn go_to(&mut self, index: usize) {
        self.index = index.min(self.notes.len());
    }

    #[allow(clippy::cast_precision_loss)]
    fn parse(data: &[u8], filename: String) -> Result<Self, String> {
        let smf = midly::Smf::parse(data).map_err(|e| format!("Invalid MIDI file: {e}"))?;

        // Ticks-per-beat from header (used to convert tick durations to beats).
        let ticks_per_beat = match smf.header.timing {
            midly::Timing::Metrical(tpb) => f32::from(tpb.as_int()),
            midly::Timing::Timecode(_, _) => 480.0,
        };

        // Time signatures and tempos may sit on any track.
        let mut signatures: Vec<(u64, u8, u8)> = Vec::new();
        let mut tempos: Vec<(u64, u32)> = Vec::new(); // (tick, µs per quarter note)
        for track in &smf.tracks {
            let mut tick: u64 = 0;
            for event in track {
                tick += u64::from(event.delta.as_int());
                match event.kind {
                    midly::TrackEventKind::Meta(midly::MetaMessage::TimeSignature(
                        num,
                        denom,
                        _,
                        _,
                    )) => {
                        signatures.push((tick, num, denom));
                    }
                    midly::TrackEventKind::Meta(midly::MetaMessage::Tempo(us)) => {
                        tempos.push((tick, us.as_int()));
                    }
                    _ => {}
                }
            }
        }
        // The staff and the tempo goal use the first one declared.
        let (beats_per_measure, beat_unit) = signatures
            .iter()
            .min_by_key(|s| s.0)
            .map_or((4, 4), |&(_, num, denom)| (num, 1u8 << denom.min(7)));
        let bpm = tempos
            .iter()
            .min_by_key(|t| t.0)
            .map_or(DEFAULT_BPM, |&(_, us)| 60_000_000.0 / us.max(1) as f32);

        // Extract notes with durations. For each NoteOn, find its matching NoteOff
        // (or NoteOn with vel=0) to compute the tick duration, then quantize to beats.
        let mut timed: Vec<(u64, u8, f32)> = Vec::new(); // (on_tick, midi, beats)
        for track in &smf.tracks {
            let mut tick: u64 = 0;
            let mut active: HashMap<u8, u64> = HashMap::new(); // key → on_tick
            for event in track {
                tick += u64::from(event.delta.as_int());
                match event.kind {
                    midly::TrackEventKind::Midi {
                        message: midly::MidiMessage::NoteOn { key, vel },
                        ..
                    } => {
                        let k = key.as_int();
                        if vel.as_int() > 0 {
                            active.insert(k, tick);
                        } else if let Some(on_tick) = active.remove(&k) {
                            let beats = quantize_beats((tick - on_tick) as f32 / ticks_per_beat);
                            timed.push((on_tick, k, beats));
                        }
                    }
                    midly::TrackEventKind::Midi {
                        message: midly::MidiMessage::NoteOff { key, .. },
                        ..
                    } => {
                        let k = key.as_int();
                        if let Some(on_tick) = active.remove(&k) {
                            let beats = quantize_beats((tick - on_tick) as f32 / ticks_per_beat);
                            timed.push((on_tick, k, beats));
                        }
                    }
                    _ => {}
                }
            }
            // Notes still active at end of track (no NoteOff) get a quarter-note duration.
            for (k, on_tick) in active {
                timed.push((on_tick, k, 1.0));
            }
        }

        if timed.is_empty() {
            return Err("No notes found in MIDI file".to_string());
        }

        timed.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));

        // Recorded chords are rarely struck on exactly the same tick, so notes
        // less than a 64th note apart count as one chord.
        let tolerance = ticks_per_beat as u64 / 16;
        let bars = BarMap::new(signatures, (ticks_per_beat as u64).max(1));
        let mut notes: Vec<Note> = Vec::with_capacity(timed.len());
        let mut chord_tick = timed[0].0;
        let mut onset = 0;
        for (tick, midi, beats) in timed {
            if tick > chord_tick + tolerance {
                chord_tick = tick;
                onset += 1;
            }
            notes.push(Note {
                midi,
                beats,
                // A note struck slightly ahead of a bar line belongs after it.
                bar: bars.bar_at(chord_tick + tolerance),
                onset,
                start: chord_tick as f32 / ticks_per_beat,
            });
        }

        Ok(Self {
            path: PathBuf::new(),
            filename,
            notes,
            index: 0,
            beats_per_measure,
            beat_unit,
            bpm,
        })
    }

    pub fn advance(&mut self) {
        if self.index < self.notes.len() {
            self.index += 1;
        }
    }

    /// See [`Song::go_back`].
    pub fn go_back(&mut self, undo: bool) -> usize {
        let from = self.index;
        self.index = previous_chord(&self.notes, from + usize::from(undo));
        from - self.index
    }

    pub fn is_complete(&self) -> bool {
        self.index >= self.notes.len()
    }

    pub fn progress(&self) -> (usize, usize) {
        (self.index, self.notes.len())
    }

    /// Up to `count` upcoming notes starting from the current position.
    pub fn peek(&self, count: usize) -> Vec<Note> {
        self.notes[self.index..]
            .iter()
            .take(count)
            .copied()
            .collect()
    }

    pub fn restart(&mut self) {
        self.index = 0;
    }
}

// ── Song (unified interface) ─────────────────────────────────────────────────

/// A sequence of notes to practise — either a real MIDI file or a virtual
/// random session.  Both variants share the same interface so the rest of the
/// app never needs to branch on which kind it is for note-delivery logic.
pub enum Song {
    Random(RandomSong),
    MidiFile(MidiFileSong),
}

impl Song {
    pub fn advance(&mut self) {
        match self {
            Song::Random(r) => r.advance(),
            Song::MidiFile(f) => f.advance(),
        }
    }

    /// Returns to the note or chord before.  With `undo`, the current note has
    /// just been played, so it is the one to return to, or the start of its
    /// chord.  Returns how many notes the position moved.
    pub fn go_back(&mut self, undo: bool) -> usize {
        match self {
            Song::Random(r) => r.go_back(undo),
            Song::MidiFile(f) => f.go_back(undo),
        }
    }

    pub fn is_complete(&self) -> bool {
        match self {
            Song::Random(r) => r.is_complete(),
            Song::MidiFile(f) => f.is_complete(),
        }
    }

    /// `Some((index, total))` for a finite song/session, `None` for an
    /// infinite random session.
    pub fn progress(&self) -> Option<(usize, usize)> {
        match self {
            Song::Random(r) => r.progress(),
            Song::MidiFile(f) => Some(f.progress()),
        }
    }

    /// Up to `count` upcoming notes from the current position.
    pub fn peek(&self, count: usize) -> Vec<Note> {
        match self {
            Song::Random(r) => r.peek(count),
            Song::MidiFile(f) => f.peek(count),
        }
    }

    /// The notes of a whole piece and its full-speed tempo, for practising it in
    /// stages.  A random session has no end, so it supplies a new short piece.
    pub fn practice_piece(&mut self) -> (Vec<Note>, f32) {
        match self {
            Song::Random(r) => (r.new_piece(), self.bpm()),
            Song::MidiFile(f) => (f.notes.clone(), f.bpm),
        }
    }

    /// The full-speed tempo in quarter notes per minute.
    pub fn bpm(&self) -> f32 {
        match self {
            Song::Random(_) => RANDOM_PIECE_BPM,
            Song::MidiFile(f) => f.bpm,
        }
    }

    /// Whether `midi` falls within the accepted input range for this song.
    /// Always `true` for a MIDI-file song (no range restriction).
    pub fn in_range(&self, midi: u8) -> bool {
        match self {
            Song::Random(r) => r.in_range(midi),
            Song::MidiFile(_) => true,
        }
    }

    pub fn record_correct(&mut self, midi: u8, latency: Duration) {
        if let Song::Random(r) = self {
            r.record_correct(midi, latency);
        }
    }

    pub fn record_incorrect(&mut self, midi: u8) {
        if let Song::Random(r) = self {
            r.record_incorrect(midi);
        }
    }

    pub fn restart(&mut self) {
        match self {
            Song::Random(r) => r.restart(),
            Song::MidiFile(f) => f.restart(),
        }
    }

    pub fn as_random(&self) -> Option<&RandomSong> {
        if let Song::Random(r) = self {
            Some(r)
        } else {
            None
        }
    }

    pub fn as_midi_file(&self) -> Option<&MidiFileSong> {
        if let Song::MidiFile(f) = self {
            Some(f)
        } else {
            None
        }
    }

    pub fn beats_per_measure(&self) -> u8 {
        match self {
            Song::Random(r) => r.beats_per_measure,
            Song::MidiFile(f) => f.beats_per_measure,
        }
    }

    pub fn beat_unit(&self) -> u8 {
        match self {
            Song::Random(r) => r.beat_unit,
            Song::MidiFile(f) => f.beat_unit,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Test module is a child of song.rs so it can access private struct fields directly.
    fn make_midi_song(notes: Vec<u8>) -> MidiFileSong {
        let notes = notes.into_iter().map(Note::new).collect();
        MidiFileSong {
            path: PathBuf::new(),
            filename: "test.mid".to_string(),
            notes,
            index: 0,
            beats_per_measure: 4,
            beat_unit: 4,
            bpm: 120.0,
        }
    }

    /// Parses a single-track file with 96 ticks per quarter note.
    /// `notes` holds `(tick, midi, length in ticks)`.
    fn parse_file(
        metas: &[(u32, midly::MetaMessage<'static>)],
        notes: &[(u32, u8, u32)],
    ) -> MidiFileSong {
        use midly::{MidiMessage, TrackEvent, TrackEventKind};
        let mut events: Vec<(u32, TrackEventKind)> = metas
            .iter()
            .map(|&(tick, meta)| (tick, TrackEventKind::Meta(meta)))
            .collect();
        for &(tick, midi, len) in notes {
            for (tick, vel) in [(tick, 80), (tick + len, 0)] {
                let message = MidiMessage::NoteOn {
                    key: midi.into(),
                    vel: vel.into(),
                };
                events.push((
                    tick,
                    TrackEventKind::Midi {
                        channel: 0.into(),
                        message,
                    },
                ));
            }
        }
        events.sort_by_key(|e| e.0);
        let mut last = 0;
        let mut track: Vec<TrackEvent> = events
            .into_iter()
            .map(|(tick, kind)| {
                let delta = (tick - last).into();
                last = tick;
                TrackEvent { delta, kind }
            })
            .collect();
        track.push(TrackEvent {
            delta: 0.into(),
            kind: TrackEventKind::Meta(midly::MetaMessage::EndOfTrack),
        });
        let mut smf = midly::Smf::new(midly::Header::new(
            midly::Format::SingleTrack,
            midly::Timing::Metrical(96.into()),
        ));
        smf.tracks.push(track);
        let mut data = Vec::new();
        smf.write(&mut data).unwrap();
        MidiFileSong::parse(&data, "test.mid".to_string()).unwrap()
    }

    fn bars(song: &MidiFileSong) -> Vec<usize> {
        song.notes.iter().map(|n| n.bar).collect()
    }

    // ── Bars, chords and tempo ───────────────────────────────────────────────────

    #[test]
    fn midi_file_bars_count_rests_and_chords_correctly() {
        // A chord, then a rest until the last beat, then the next bar.
        let song = parse_file(
            &[],
            &[(0, 60, 96), (0, 64, 96), (288, 65, 96), (384, 67, 96)],
        );
        assert_eq!(bars(&song), vec![0, 0, 0, 1]);
        let onsets: Vec<usize> = song.notes.iter().map(|n| n.onset).collect();
        assert_eq!(onsets, vec![0, 0, 1, 2]);
        assert!((song.notes[3].start - 4.0).abs() < 1e-6);
    }

    #[test]
    fn midi_file_bars_follow_compound_and_changing_time_signatures() {
        // Two bars of 6/8 (288 ticks each), then 2/4 (192 ticks each).
        let song = parse_file(
            &[
                (0, midly::MetaMessage::TimeSignature(6, 3, 24, 8)),
                (576, midly::MetaMessage::TimeSignature(2, 2, 24, 8)),
            ],
            &[
                (0, 60, 48),
                (240, 62, 48),
                (288, 64, 48),
                (576, 65, 48),
                (767, 67, 48),
                (960, 69, 48),
            ],
        );
        // The note at 767 is a hair early for the bar line at 768.
        assert_eq!(bars(&song), vec![0, 0, 1, 2, 3, 4]);
        assert_eq!((song.beats_per_measure, song.beat_unit), (6, 8));
    }

    #[test]
    fn midi_file_notes_struck_almost_together_are_one_chord() {
        let song = parse_file(&[], &[(0, 60, 96), (4, 64, 96), (24, 67, 96)]);
        let onsets: Vec<usize> = song.notes.iter().map(|n| n.onset).collect();
        assert_eq!(onsets, vec![0, 0, 1]);
    }

    #[test]
    fn midi_file_tempo_is_read_with_120_as_default() {
        let notes = [(0, 60, 96)];
        assert!((parse_file(&[], &notes).bpm - 120.0).abs() < 1e-3);
        let slow = parse_file(&[(0, midly::MetaMessage::Tempo(1_000_000.into()))], &notes);
        assert!((slow.bpm - 60.0).abs() < 1e-3);
    }

    #[test]
    fn random_song_bars_continue_across_pages() {
        let mut song = RandomSong::new(60, 72, None);
        for _ in 0..3 {
            song.advance();
        }
        let bars: Vec<usize> = song.peek(6).iter().map(|n| n.bar).collect();
        assert_eq!(bars, vec![0, 1, 1, 1, 1, 2]);
    }

    #[test]
    fn random_practice_piece_is_whole_bars_and_keeps_the_session() {
        let mut song = Song::Random(RandomSong::new(60, 72, None));
        let before: Vec<u8> = song.peek(8).iter().map(|n| n.midi).collect();
        let (piece, _) = song.practice_piece();
        assert_eq!(piece.len(), RANDOM_PIECE_BARS * 4);
        assert_eq!(piece[piece.len() - 1].bar, RANDOM_PIECE_BARS - 1);
        let after: Vec<u8> = song.peek(8).iter().map(|n| n.midi).collect();
        assert_eq!(before, after);
    }

    // ── RandomSong ───────────────────────────────────────────────────────────────

    #[test]
    fn random_song_peek_count_respected() {
        let song = RandomSong::new(60, 72, None);
        assert_eq!(song.peek(3).len(), 3);
    }

    #[test]
    fn random_song_peek_at_most_queue_size() {
        let song = RandomSong::new(60, 72, None);
        assert!(song.peek(1000).len() <= LOOKAHEAD);
    }

    #[test]
    fn random_song_peek_notes_within_range() {
        let (lo, hi) = (60u8, 72u8);
        let song = RandomSong::new(lo, hi, None);
        for note in song.peek(LOOKAHEAD) {
            assert!(note.midi >= lo && note.midi <= hi);
        }
    }

    #[test]
    fn random_song_advance_increments_index() {
        let mut song = RandomSong::new(60, 72, None);
        assert_eq!(song.index, 0);
        song.advance();
        assert_eq!(song.index, 1);
        song.advance();
        assert_eq!(song.index, 2);
    }

    #[test]
    fn random_song_advance_shifts_peek() {
        let mut song = RandomSong::new(60, 72, None);
        let before = song.peek(2);
        song.advance();
        let after = song.peek(1);
        // First note before advance equals first note after, shifted by one.
        assert_eq!(before[1].midi, after[0].midi);
    }

    #[test]
    fn random_song_is_complete_infinite_never() {
        let mut song = RandomSong::new(60, 72, None);
        for _ in 0..50 {
            assert!(!song.is_complete());
            song.advance();
        }
    }

    #[test]
    fn random_song_is_complete_sized_after_exhaustion() {
        let mut song = RandomSong::new(60, 72, Some(4));
        for _ in 0..4 {
            assert!(!song.is_complete());
            song.advance();
        }
        assert!(song.is_complete());
    }

    #[test]
    fn random_song_sized_peek_limited_by_size() {
        let song = RandomSong::new(60, 72, Some(3));
        assert_eq!(song.peek(100).len(), 3);
    }

    #[test]
    fn random_song_progress_none_for_infinite() {
        let song = RandomSong::new(60, 72, None);
        assert!(song.progress().is_none());
    }

    #[test]
    fn random_song_progress_some_for_sized() {
        let mut song = RandomSong::new(60, 72, Some(5));
        assert_eq!(song.progress(), Some((0, 5)));
        song.advance();
        assert_eq!(song.progress(), Some((1, 5)));
    }

    #[test]
    fn random_song_in_range_accepts_endpoints() {
        let song = RandomSong::new(60, 72, None);
        assert!(song.in_range(60));
        assert!(song.in_range(72));
    }

    #[test]
    fn random_song_in_range_rejects_outside() {
        let song = RandomSong::new(60, 72, None);
        assert!(!song.in_range(59));
        assert!(!song.in_range(73));
    }

    #[test]
    fn random_song_restart_resets_index() {
        let mut song = RandomSong::new(60, 72, None);
        for _ in 0..10 {
            song.advance();
        }
        song.restart();
        assert_eq!(song.index, 0);
    }

    #[test]
    fn random_song_restart_refills_queue() {
        let mut song = RandomSong::new(60, 72, None);
        for _ in 0..10 {
            song.advance();
        }
        song.restart();
        assert_eq!(song.peek(LOOKAHEAD).len(), LOOKAHEAD);
    }

    #[test]
    fn random_song_sized_restart_allows_replay() {
        let mut song = RandomSong::new(60, 72, Some(3));
        for _ in 0..3 {
            song.advance();
        }
        assert!(song.is_complete());
        song.restart();
        assert!(!song.is_complete());
        assert_eq!(song.peek(3).len(), 3);
    }

    // ── MidiFileSong ─────────────────────────────────────────────────────────────

    #[test]
    fn midi_file_song_peek_returns_all_notes_from_start() {
        let song = make_midi_song(vec![60, 62, 64]);
        let midis: Vec<u8> = song.peek(3).iter().map(|n| n.midi).collect();
        assert_eq!(midis, vec![60, 62, 64]);
    }

    #[test]
    fn midi_file_song_peek_count_respected() {
        let song = make_midi_song(vec![60, 62, 64, 65]);
        assert_eq!(song.peek(2).len(), 2);
    }

    #[test]
    fn midi_file_song_peek_beyond_length_is_safe() {
        let song = make_midi_song(vec![60]);
        assert_eq!(song.peek(100).len(), 1);
    }

    #[test]
    fn midi_file_song_advance_shifts_peek() {
        let mut song = make_midi_song(vec![60, 62, 64]);
        song.advance();
        let midis: Vec<u8> = song.peek(3).iter().map(|n| n.midi).collect();
        assert_eq!(midis, vec![62, 64]);
    }

    #[test]
    fn midi_file_song_advance_increments_progress() {
        let mut song = make_midi_song(vec![60, 62, 64]);
        assert_eq!(song.progress(), (0, 3));
        song.advance();
        assert_eq!(song.progress(), (1, 3));
        song.advance();
        assert_eq!(song.progress(), (2, 3));
    }

    #[test]
    fn midi_file_song_is_complete_false_when_notes_remain() {
        let song = make_midi_song(vec![60, 62]);
        assert!(!song.is_complete());
    }

    #[test]
    fn midi_file_song_is_complete_after_all_advanced() {
        let mut song = make_midi_song(vec![60, 62]);
        song.advance();
        assert!(!song.is_complete());
        song.advance();
        assert!(song.is_complete());
    }

    #[test]
    fn midi_file_song_advance_past_end_is_safe() {
        let mut song = make_midi_song(vec![60]);
        song.advance();
        song.advance(); // should not panic
        assert!(song.is_complete());
    }

    #[test]
    fn midi_file_song_peek_empty_when_complete() {
        let mut song = make_midi_song(vec![60]);
        song.advance();
        assert!(song.peek(5).is_empty());
    }

    #[test]
    fn midi_file_song_restart_resets_to_start() {
        let mut song = make_midi_song(vec![60, 62, 64]);
        song.advance();
        song.advance();
        song.restart();
        assert_eq!(song.progress(), (0, 3));
        assert!(!song.is_complete());
        assert_eq!(song.peek(1)[0].midi, 60);
    }

    // ── Song (unified dispatch) ───────────────────────────────────────────────────

    #[test]
    fn song_midi_file_in_range_always_true() {
        let song = Song::MidiFile(make_midi_song(vec![60]));
        assert!(song.in_range(0));
        assert!(song.in_range(60));
        assert!(song.in_range(127));
    }

    #[test]
    fn song_random_progress_none_for_infinite() {
        let song = Song::Random(RandomSong::new(60, 72, None));
        assert!(song.progress().is_none());
    }

    #[test]
    fn song_midi_file_progress_some() {
        let song = Song::MidiFile(make_midi_song(vec![60, 62]));
        assert_eq!(song.progress(), Some((0, 2)));
    }

    #[test]
    fn song_peek_and_advance_consistent() {
        let mut song = Song::MidiFile(make_midi_song(vec![60, 62, 64]));
        assert_eq!(song.peek(1)[0].midi, 60);
        song.advance();
        assert_eq!(song.peek(1)[0].midi, 62);
        song.advance();
        assert_eq!(song.peek(1)[0].midi, 64);
    }

    #[test]
    fn song_is_complete_random_infinite_never() {
        let song = Song::Random(RandomSong::new(60, 72, None));
        assert!(!song.is_complete());
    }

    #[test]
    fn song_is_complete_midi_file_after_exhaustion() {
        let mut song = Song::MidiFile(make_midi_song(vec![60]));
        assert!(!song.is_complete());
        song.advance();
        assert!(song.is_complete());
    }

    #[test]
    fn song_restart_allows_replay() {
        let mut song = Song::MidiFile(make_midi_song(vec![60, 62]));
        song.advance();
        song.advance();
        assert!(song.is_complete());
        song.restart();
        assert!(!song.is_complete());
        assert_eq!(song.peek(1)[0].midi, 60);
    }

    #[test]
    fn song_page_flip_scenario() {
        // Simulates the paging logic in TrainerApp: play through a page,
        // then peek the next page and verify continuity.
        let mut song = Song::MidiFile(make_midi_song(vec![60, 62, 64, 65, 67]));
        let page1: Vec<u8> = song.peek(3).iter().map(|n| n.midi).collect();
        assert_eq!(page1, vec![60, 62, 64]);
        // Play through the page.
        song.advance();
        song.advance();
        song.advance();
        // Next peek should start from where we left off.
        let page2: Vec<u8> = song.peek(3).iter().map(|n| n.midi).collect();
        assert_eq!(page2, vec![65, 67]);
    }

    #[test]
    fn song_as_random_returns_some_for_random() {
        let song = Song::Random(RandomSong::new(60, 72, None));
        assert!(song.as_random().is_some());
        assert!(song.as_midi_file().is_none());
    }

    #[test]
    fn song_as_midi_file_returns_some_for_midi_file() {
        let song = Song::MidiFile(make_midi_song(vec![60]));
        assert!(song.as_midi_file().is_some());
        assert!(song.as_random().is_none());
    }
}
