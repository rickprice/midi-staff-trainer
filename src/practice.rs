use crate::song::previous_chord;
use crate::staff::Note;
use crate::state::PracticeState;
use std::ops::Range;
use std::time::Instant;

/// The timed stages: speed as a percentage of the piece's own tempo, and how far
/// the timing margin has moved from its loosest (0) to its strictest value (100).
/// Speed goes up first, and then the timing at full speed gets stricter.
const TIMED_STEPS: [(u8, u8); 8] = [
    (50, 0),
    (60, 0),
    (70, 25),
    (80, 25),
    (90, 50),
    (100, 50),
    (100, 75),
    (100, 100),
];

/// How far off a note may be in the first and in the last timed stage, as a
/// percentage of the time since the previous note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimingMargins {
    pub start: u8,
    pub end: u8,
}

impl TimingMargins {
    /// Margin when `progress` percent of the way from `start` to `end`.
    fn at(self, progress: u8) -> u8 {
        let mix = u32::from(self.start) * u32::from(100 - progress)
            + u32::from(self.end) * u32::from(progress);
        // An average of two u8 values always fits.
        u8::try_from((mix + 50) / 100).unwrap_or(u8::MAX)
    }
}

/// The margin for a quarter note also limits other notes: short ones get at
/// least half of it, and long ones at most one and a half times as much.
const MARGIN_LIMITS: (f32, f32) = (0.5, 1.5);
/// Margin that is always given, because no one plays more exactly than this.
const MIN_MARGIN_SECS: f32 = 0.05;
/// How long after the first note of a chord the others may follow, in quarter notes.
const CHORD_MARGIN_BEATS: f32 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timing {
    OnTime,
    Early,
    Late,
}

/// Position in the whole practice.  A level is all stages with the same number
/// of bars, or one timed stage.  `level` and `stage` count from 0.
#[derive(Debug, PartialEq, Eq)]
pub struct Overview {
    /// Levels that only check the notes, one for each number of bars.
    pub note_levels: usize,
    /// Timed levels, which follow the note levels.
    pub timed_levels: usize,
    pub level: usize,
    /// Current stage within the level, out of `stages`.
    pub stage: usize,
    pub stages: usize,
}

impl Overview {
    /// Describes the current level, such as
    /// `Part 1 of 2, notes only: 2 bars at a time (3 of 7)`.
    pub fn describe(&self) -> String {
        if self.level >= self.note_levels {
            let step = self.level - self.note_levels + 1;
            return format!("Part 2 of 2, in time: step {step} of {}", self.timed_levels);
        }
        let bars = self.level + 1;
        let size = if bars == self.note_levels {
            return "Part 1 of 2, notes only: the whole piece".to_string();
        } else if bars == 1 {
            "1 bar".to_string()
        } else {
            format!("{bars} bars")
        };
        format!(
            "Part 1 of 2, notes only: {size} at a time ({} of {})",
            self.stage + 1,
            self.stages
        )
    }
}

/// Drills a piece in stages: every bar on its own, then every pair of
/// neighbouring bars, then every group of three, and so on until the whole
/// piece is played in one go.  A stage is passed by one run without mistakes.
///
/// Those stages only check the notes.  Then come timed stages of the whole
/// piece, starting slow and getting faster up to the piece's own tempo, with
/// less and less room for timing errors.
pub struct Practice {
    notes: Vec<Note>,
    /// Range of `notes` covered by each bar.  Bars without notes are left out.
    bars: Vec<Range<usize>>,
    /// Number of consecutive bars in the current stage.
    group: usize,
    /// Index into `bars` of the first bar in the current stage.
    first: usize,
    /// Index into `notes` of the note to play next.
    pos: usize,
    complete: bool,
    /// Full-speed tempo in quarter notes per minute.
    full_bpm: f32,
    margins: TimingMargins,
    /// Index into `TIMED_STEPS` during the timed stages.
    timed_step: Option<usize>,
    /// The chord played last in this run and when its first note was played.
    last_played: Option<(Note, Instant)>,
    /// Whether the player went back during this timed run.  The beat was broken,
    /// so the run cannot complete the stage.
    interrupted: bool,
}

impl Practice {
    /// `notes` must be in playing order.  Returns `None` if there are none.
    pub fn new(notes: Vec<Note>, full_bpm: f32, margins: TimingMargins) -> Option<Self> {
        let mut bars: Vec<Range<usize>> = Vec::new();
        for (i, note) in notes.iter().enumerate() {
            match bars.last_mut() {
                Some(bar) if notes[bar.start].bar == note.bar => bar.end = i + 1,
                _ => bars.push(i..i + 1),
            }
        }
        (!bars.is_empty()).then_some(Self {
            notes,
            bars,
            group: 1,
            first: 0,
            pos: 0,
            complete: false,
            full_bpm,
            margins,
            timed_step: None,
            last_played: None,
            interrupted: false,
        })
    }

    /// The current stage, for continuing in a later run of the program.
    pub fn state(&self) -> PracticeState {
        PracticeState {
            group: self.group,
            first: self.first,
            timed_step: self.timed_step,
            complete: self.complete,
        }
    }

    /// Goes to the start of a saved stage.  A stage that this piece does not
    /// have, because the piece has changed, is ignored.
    pub fn restore(&mut self, state: &PracticeState) {
        match state.timed_step {
            Some(step) if step < TIMED_STEPS.len() => {
                self.go_to_timed(step);
                if state.complete && !self.has_next_stage() {
                    self.pos = self.notes.len();
                    self.complete = true;
                }
            }
            None if state.group > 0
                && state.group <= self.bars.len()
                && state.first <= self.bars.len() - state.group =>
            {
                self.go_to(state.group, state.first);
            }
            _ => {}
        }
    }

    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    fn stage_notes(&self) -> Range<usize> {
        self.bars[self.first].start..self.bars[self.first + self.group - 1].end
    }

    fn go_to(&mut self, group: usize, first: usize) {
        self.group = group;
        self.first = first;
        self.timed_step = None;
        self.complete = false;
        self.restart_stage();
    }

    fn go_to_timed(&mut self, step: usize) {
        self.go_to(self.bars.len(), 0);
        self.timed_step = Some(step);
    }

    /// Back to the first note of the current stage.
    pub fn restart_stage(&mut self) {
        self.pos = self.stage_notes().start;
        self.last_played = None;
        self.interrupted = false;
    }

    /// Like [`crate::song::Song::go_back`], but not past the start of the stage.
    /// In a timed stage the next note played starts the clock again.
    pub fn go_back(&mut self, undo: bool) -> usize {
        let from = self.pos + usize::from(undo);
        if self.complete || from == self.stage_notes().start {
            return 0;
        }
        let target = previous_chord(&self.notes, from);
        let count = self.pos - target;
        self.pos = target;
        self.last_played = None;
        self.interrupted = self.timed_step.is_some();
        count
    }

    /// Lets the run complete the stage even though the player went back.
    pub fn forgive_interruption(&mut self) {
        self.interrupted = false;
    }

    pub fn is_interrupted(&self) -> bool {
        self.interrupted
    }

    /// Moves past the current note, and on to the next stage after the last one.
    /// An interrupted run leads back to the start of the stage instead.
    /// Returns `true` when a stage starts or the whole practice was completed.
    pub fn advance(&mut self) -> bool {
        if self.complete {
            return false;
        }
        self.pos += 1;
        if self.pos < self.stage_notes().end {
            return false;
        }
        if self.interrupted {
            self.restart_stage();
        } else if self.has_next_stage() {
            self.next_stage();
        } else {
            self.complete = true;
        }
        true
    }

    pub fn is_complete(&self) -> bool {
        self.complete
    }

    pub fn on_last_note(&self) -> bool {
        self.pos + 1 == self.stage_notes().end
    }

    pub fn has_next_stage(&self) -> bool {
        self.timed_step != Some(TIMED_STEPS.len() - 1)
    }

    /// Whether `midi` is in the first chord of the stage after this one.
    pub fn next_stage_starts_with(&self, midi: u8) -> bool {
        if !self.has_next_stage() {
            return false;
        }
        let start = if self.first + self.group < self.bars.len() {
            self.bars[self.first + 1].start
        } else {
            0 // longer groups and timed stages begin with the first bar
        };
        let notes = &self.notes[start..];
        notes
            .iter()
            .take_while(|n| n.onset == notes[0].onset)
            .any(|n| n.midi == midi)
    }

    pub fn has_previous_stage(&self) -> bool {
        self.group > 1 || self.first > 0 || self.timed_step.is_some()
    }

    pub fn next_stage(&mut self) {
        if self.first + self.group < self.bars.len() {
            self.go_to(self.group, self.first + 1);
        } else {
            self.next_level();
        }
    }

    pub fn previous_stage(&mut self) {
        if self.timed_step.is_none() && self.first > 0 {
            self.go_to(self.group, self.first - 1);
        } else {
            self.previous_level();
            // Of the groups with that many bars, the last one comes just before.
            if self.timed_step.is_none() {
                self.go_to(self.group, self.bars.len() - self.group);
            }
        }
    }

    /// Jumps to the first stage with one more bar, or to the next timed stage.
    pub fn next_level(&mut self) {
        match self.timed_step {
            Some(step) if step + 1 < TIMED_STEPS.len() => self.go_to_timed(step + 1),
            Some(_) => {}
            None if self.group < self.bars.len() => self.go_to(self.group + 1, 0),
            None => self.go_to_timed(0),
        }
    }

    /// Jumps to the first stage with one bar less, or to the timed stage before.
    pub fn previous_level(&mut self) {
        match self.timed_step {
            Some(0) => self.go_to(self.bars.len(), 0),
            Some(step) => self.go_to_timed(step - 1),
            None if self.group > 1 => self.go_to(self.group - 1, 0),
            None => self.go_to(1, 0),
        }
    }

    /// `(number of the current stage counted from 1, total stages)`.
    pub fn stage(&self) -> (usize, usize) {
        let bars = self.bars.len();
        // There are `bars - g + 1` stages for each group size g.
        let shorter: usize = (1..self.group).map(|g| bars - g + 1).sum();
        let timed = self.timed_step.map_or(0, |step| step + 1);
        (
            shorter + self.first + 1 + timed,
            bars * (bars + 1) / 2 + TIMED_STEPS.len(),
        )
    }

    /// Where the current stage is in the whole practice.
    pub fn overview(&self) -> Overview {
        let (level, stage, stages) = match self.timed_step {
            Some(step) => (self.bars.len() + step, 0, 1),
            None => (self.group - 1, self.first, self.bars.len() - self.group + 1),
        };
        Overview {
            note_levels: self.bars.len(),
            timed_levels: TIMED_STEPS.len(),
            level,
            stage,
            stages,
        }
    }

    /// Name of the current stage, such as `bar 3`, `bars 3–5` or
    /// `the whole piece at 60 BPM`.
    pub fn stage_name(&self) -> String {
        let range = self.stage_notes();
        let first = self.notes[range.start].bar + 1;
        let last = self.notes[range.end - 1].bar + 1;
        if let Some(bpm) = self.target_bpm() {
            format!("the whole piece at {bpm:.0} BPM")
        } else if self.group == self.bars.len() {
            "the whole piece".to_string()
        } else if first == last {
            format!("bar {first}")
        } else {
            format!("bars {first}–{last}")
        }
    }

    /// `(notes played, total notes)` within the current stage.
    pub fn progress(&self) -> (usize, usize) {
        let range = self.stage_notes();
        (self.pos - range.start, range.len())
    }

    /// Up to `count` upcoming notes, never past the end of the current stage.
    pub fn peek(&self, count: usize) -> Vec<Note> {
        if self.complete {
            return Vec::new();
        }
        self.notes[self.pos..self.stage_notes().end]
            .iter()
            .take(count)
            .copied()
            .collect()
    }

    /// The keys of a chord never arrive at exactly the same moment, so any order
    /// has to count as correct.  If `midi` belongs to the same chord as the
    /// current note, makes it the current note and returns `true`.
    pub fn bring_forward(&mut self, midi: u8) -> bool {
        let onset = self.notes[self.pos].onset;
        let found = self.notes[self.pos..self.stage_notes().end]
            .iter()
            .take_while(|n| n.onset == onset)
            .position(|n| n.midi == midi);
        if let Some(offset) = found {
            self.notes[self.pos..=self.pos + offset].rotate_right(1);
        }
        found.is_some()
    }

    /// Tempo to play at, or `None` while only the notes count.
    pub fn target_bpm(&self) -> Option<f32> {
        self.timed_step
            .map(|step| self.full_bpm * f32::from(TIMED_STEPS[step].0) / 100.0)
    }

    /// Allowed timing error as a percentage of the time between two notes, or
    /// `None` while only the notes count.
    pub fn margin_pct(&self) -> Option<u8> {
        self.timed_step
            .map(|step| self.margins.at(TIMED_STEPS[step].1))
    }

    /// Notes that the current note was played, so the next one can be timed.
    pub fn mark_played(&mut self, now: Instant) {
        let note = self.notes[self.pos];
        if self
            .last_played
            .is_none_or(|(last, _)| last.onset != note.onset)
        {
            self.last_played = Some((note, now));
        }
    }

    /// `(quarter notes from the previous note to the current one, quarter notes
    /// that have gone by since the previous one, target BPM)`.
    /// `None` unless a timed run is under way: the first note starts the clock.
    fn clock(&self, now: Instant) -> Option<(f32, f32, f32)> {
        if self.complete {
            return None;
        }
        let bpm = self.target_bpm()?;
        let (last, when) = self.last_played?;
        let elapsed = now.saturating_duration_since(when).as_secs_f32() * bpm / 60.0;
        Some((self.notes[self.pos].start - last.start, elapsed, bpm))
    }

    /// Whether playing the current note at `now` is in time.  Each note is timed
    /// from the one before it, so small deviations do not add up.
    pub fn timing(&self, now: Instant) -> Timing {
        let Some((gap, elapsed, bpm)) = self.clock(now) else {
            return Timing::OnTime;
        };
        let margin = f32::from(self.margin_pct().unwrap_or_default()) / 100.0;
        let tolerance = if gap > 0.0 {
            (gap * margin).clamp(margin * MARGIN_LIMITS.0, margin * MARGIN_LIMITS.1)
        } else {
            CHORD_MARGIN_BEATS
        }
        .max(MIN_MARGIN_SECS * bpm / 60.0);
        if elapsed < gap - tolerance {
            Timing::Early
        } else if elapsed > gap + tolerance {
            Timing::Late
        } else {
            Timing::OnTime
        }
    }

    /// How many seconds after its exact moment the current note would come at
    /// `now`; negative if early.  `None` when no timed run is under way.
    pub fn offset_secs(&self, now: Instant) -> Option<f32> {
        self.clock(now)
            .map(|(gap, elapsed, bpm)| (elapsed - gap) * 60.0 / bpm)
    }

    /// How far the beat has moved from the previous note (0) to the current one
    /// (1), or `None` when no timed run is under way.
    pub fn beat_position(&self, now: Instant) -> Option<f32> {
        self.clock(now).map(|(gap, elapsed, _)| {
            if gap > 0.0 {
                (elapsed / gap).min(1.0)
            } else {
                1.0
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const MARGINS: TimingMargins = TimingMargins { start: 35, end: 15 };

    /// One note per entry, given as `(midi, bar)`.
    fn practice(notes: &[(u8, usize)]) -> Practice {
        let notes = notes
            .iter()
            .enumerate()
            .map(|(onset, &(midi, bar))| Note {
                bar,
                onset,
                start: f32::from(u8::try_from(onset).unwrap()),
                ..Note::new(midi)
            })
            .collect();
        Practice::new(notes, 120.0, MARGINS).unwrap()
    }

    fn midis(p: &Practice) -> Vec<u8> {
        p.peek(100).iter().map(|n| n.midi).collect()
    }

    fn play_stage(p: &mut Practice) {
        while !p.advance() {}
    }

    #[test]
    fn no_notes_gives_no_practice() {
        assert!(Practice::new(Vec::new(), 120.0, MARGINS).is_none());
    }

    #[test]
    fn stages_cover_every_bar_then_longer_groups_then_the_piece() {
        let mut p = practice(&[(60, 0), (62, 0), (64, 1), (65, 2)]);
        let mut seen = Vec::new();
        while p.target_bpm().is_none() {
            seen.push((p.stage(), midis(&p)));
            play_stage(&mut p);
        }
        assert_eq!(
            seen,
            vec![
                ((1, 14), vec![60, 62]),
                ((2, 14), vec![64]),
                ((3, 14), vec![65]),
                ((4, 14), vec![60, 62, 64]),
                ((5, 14), vec![64, 65]),
                ((6, 14), vec![60, 62, 64, 65]),
            ]
        );
    }

    #[test]
    fn restart_stage_only_goes_back_to_the_start_of_the_stage() {
        let mut p = practice(&[(60, 0), (62, 1), (64, 1), (65, 1)]);
        play_stage(&mut p);
        p.advance();
        p.advance();
        assert_eq!(p.progress(), (2, 3));
        p.restart_stage();
        assert_eq!(p.progress(), (0, 3));
        assert_eq!(p.stage().0, 2);
    }

    #[test]
    fn previous_stage_reverses_next_stage() {
        let mut p = practice(&[(60, 0), (62, 1), (64, 2)]);
        assert!(!p.has_previous_stage());
        for expected in 2..=14 {
            p.next_stage();
            assert_eq!(p.stage().0, expected);
        }
        assert!(!p.has_next_stage());
        for expected in (1..=13).rev() {
            p.previous_stage();
            assert_eq!(p.stage().0, expected);
        }
    }

    #[test]
    fn every_stage_can_be_restored() {
        let notes = [(60, 0), (62, 1), (64, 1), (65, 2)];
        let mut p = practice(&notes);
        loop {
            let mut restored = practice(&notes);
            restored.restore(&p.state());
            assert_eq!(restored.stage(), p.stage());
            assert_eq!(restored.is_complete(), p.is_complete());
            assert_eq!(restored.progress(), p.progress());
            assert_eq!(midis(&restored), midis(&p));
            if p.is_complete() {
                break;
            }
            play_stage(&mut p);
        }
    }

    #[test]
    fn a_stage_the_piece_does_not_have_is_not_restored() {
        for (group, first, timed_step) in [
            (0, 0, None),
            (3, 0, None),
            (1, 2, None),
            (usize::MAX, usize::MAX, None),
            (2, 0, Some(8)),
        ] {
            let mut p = practice(&[(60, 0), (62, 1)]);
            p.restore(&PracticeState {
                group,
                first,
                timed_step,
                complete: true,
            });
            assert_eq!((p.stage().0, p.is_complete()), (1, false));
        }
    }

    #[test]
    fn level_jumps_stay_in_bounds() {
        let mut p = practice(&[(60, 0), (62, 1)]);
        p.previous_level();
        assert_eq!(p.stage(), (1, 11));
        for expected in [3, 4, 5, 6, 7, 8, 9, 10, 11, 11] {
            p.next_level();
            assert_eq!(p.stage().0, expected);
        }
        for expected in [10, 9, 8, 7, 6, 5, 4, 3, 1, 1] {
            p.previous_level();
            assert_eq!(p.stage().0, expected);
        }
    }

    #[test]
    fn timed_stages_speed_up_and_then_get_stricter() {
        let mut p = practice(&[(60, 0), (62, 0)]);
        assert!(p.target_bpm().is_none());
        play_stage(&mut p);
        let mut targets = Vec::new();
        while !p.is_complete() {
            targets.push((p.target_bpm().unwrap().round(), p.margin_pct().unwrap()));
            play_stage(&mut p);
        }
        assert_eq!(
            targets,
            vec![
                (60.0, 35),
                (72.0, 35),
                (84.0, 30),
                (96.0, 30),
                (108.0, 25),
                (120.0, 25),
                (120.0, 20),
                (120.0, 15),
            ]
        );
        assert!(p.peek(10).is_empty());
    }

    #[test]
    fn timed_notes_must_come_close_to_the_beat() {
        // The first timed stage of a 120 BPM piece runs at one beat a second.
        let mut p = practice(&[(60, 0), (62, 0), (64, 0)]);
        p.next_level();
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        assert_eq!(
            p.timing(at(60_000)),
            Timing::OnTime,
            "the first note may come any time"
        );
        p.mark_played(t0);
        p.advance();
        assert_eq!(p.timing(at(500)), Timing::Early);
        assert_eq!(p.timing(at(800)), Timing::OnTime);
        assert_eq!(p.timing(at(1200)), Timing::OnTime);
        assert_eq!(p.timing(at(1500)), Timing::Late);
        assert!((p.beat_position(at(500)).unwrap() - 0.5).abs() < 1e-3);
        // The next note is timed from when this one was really played.
        p.mark_played(at(1200));
        p.advance();
        assert_eq!(p.timing(at(2400)), Timing::OnTime);
        p.restart_stage();
        assert_eq!(p.timing(at(60_000)), Timing::OnTime);
    }

    #[test]
    fn later_timed_stages_reject_what_earlier_ones_allow() {
        // Each time the second note comes 20% of a beat late.
        let results: Vec<Timing> = [1, 8]
            .into_iter()
            .map(|level| {
                let mut p = practice(&[(60, 0), (62, 0)]);
                for _ in 0..level {
                    p.next_level();
                }
                let t0 = Instant::now();
                p.mark_played(t0);
                p.advance();
                p.timing(t0 + Duration::from_secs_f32(1.2 * 60.0 / p.target_bpm().unwrap()))
            })
            .collect();
        assert_eq!(results, vec![Timing::OnTime, Timing::Late]);
    }

    #[test]
    fn overview_describes_the_position_in_the_whole_practice() {
        let mut p = practice(&[(60, 0), (62, 1), (64, 2)]);
        assert_eq!(
            p.overview().describe(),
            "Part 1 of 2, notes only: 1 bar at a time (1 of 3)"
        );
        p.next_level();
        p.next_stage();
        assert_eq!(
            p.overview(),
            Overview {
                note_levels: 3,
                timed_levels: 8,
                level: 1,
                stage: 1,
                stages: 2
            }
        );
        assert_eq!(
            p.overview().describe(),
            "Part 1 of 2, notes only: 2 bars at a time (2 of 2)"
        );
        p.next_level();
        assert_eq!(
            p.overview().describe(),
            "Part 1 of 2, notes only: the whole piece"
        );
        p.next_level();
        p.next_level();
        assert_eq!(p.overview().level, 4);
        assert_eq!(p.overview().describe(), "Part 2 of 2, in time: step 2 of 8");
    }

    #[test]
    fn timing_margins_can_be_chosen() {
        let margins = TimingMargins { start: 50, end: 10 };
        let mut p = Practice::new(vec![Note::new(60)], 120.0, margins).unwrap();
        let mut seen = Vec::new();
        while p.has_next_stage() {
            p.next_level();
            seen.push(p.margin_pct().unwrap());
        }
        assert_eq!(seen, vec![50, 50, 40, 40, 30, 30, 20, 10]);
    }

    #[test]
    fn untimed_stages_never_count_as_late() {
        let mut p = practice(&[(60, 0), (62, 0)]);
        let t0 = Instant::now();
        p.mark_played(t0);
        p.advance();
        assert_eq!(p.timing(t0), Timing::OnTime);
        assert_eq!(p.timing(t0 + Duration::from_secs(60)), Timing::OnTime);
        assert!(p.beat_position(t0).is_none());
    }

    #[test]
    fn empty_bars_are_skipped_but_keep_their_numbers() {
        let mut p = practice(&[(60, 0), (62, 3), (64, 4)]);
        assert_eq!(p.stage_name(), "bar 1");
        p.next_stage();
        assert_eq!(p.stage_name(), "bar 4");
        p.next_level();
        assert_eq!(p.stage_name(), "bars 1–4");
        p.next_level();
        assert_eq!(p.stage_name(), "the whole piece");
    }

    #[test]
    fn chord_notes_are_accepted_in_any_order() {
        let chord = |midi| Note::new(midi);
        let after = Note {
            onset: 1,
            ..Note::new(72)
        };
        let mut p =
            Practice::new(vec![chord(60), chord(64), chord(67), after], 120.0, MARGINS).unwrap();
        assert!(!p.bring_forward(72));
        assert!(p.bring_forward(67));
        assert_eq!(midis(&p), vec![67, 60, 64, 72]);
        p.advance();
        assert!(!p.bring_forward(67));
        assert!(p.bring_forward(64));
        assert_eq!(midis(&p), vec![64, 60, 72]);
    }
}
