use crate::staff::Note;
use std::collections::VecDeque;
use std::time::Instant;

/// How far back the measured tempo looks, in quarter notes.  Long enough to
/// even out single notes, short enough to follow a change of speed.
const WINDOW_BEATS: f32 = 4.0;

/// Measures how fast the player is actually playing.
#[derive(Default)]
pub struct PlayedTempo {
    /// `(start of the note in the piece, when it was played, number of notes)`,
    /// one per chord.
    played: VecDeque<(f32, Instant, u16)>,
    /// Quarter notes per minute.
    bpm: Option<f32>,
    notes_per_minute: Option<f32>,
}

impl PlayedTempo {
    pub fn record(&mut self, note: &Note, now: Instant) {
        match self.played.back_mut() {
            // Another note of the same chord.
            Some((start, _, count)) if note.start <= *start => *count += 1,
            _ => self.played.push_back((note.start, now, 1)),
        }
        // Keep the shortest run of notes that still spans the window.
        while self.played.len() > 2 && note.start - self.played[1].0 >= WINDOW_BEATS {
            self.played.pop_front();
        }
        let (start, when, _) = self.played[0];
        let (end, last, _) = self.played[self.played.len() - 1];
        let seconds = last.saturating_duration_since(when).as_secs_f32();
        if self.played.len() > 1 && seconds > 0.0 {
            self.bpm = Some((end - start) * 60.0 / seconds);
            // The first chord only starts the clock.
            let notes: u16 = self.played.iter().skip(1).map(|p| p.2).sum();
            self.notes_per_minute = Some(f32::from(notes) * 60.0 / seconds);
        }
    }

    /// Starts a new measurement, for when playing does not continue from the
    /// last note.  The last result stays available until there is a new one.
    pub fn interrupt(&mut self) {
        self.played.clear();
    }

    pub fn bpm(&self) -> Option<f32> {
        self.bpm
    }

    /// Reading speed: every note counts, also within a chord.
    pub fn notes_per_minute(&self) -> Option<f32> {
        self.notes_per_minute
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn play(tempo: &mut PlayedTempo, t0: Instant, notes: &[(f32, u64)]) {
        for &(start, ms) in notes {
            tempo.record(
                &Note {
                    start,
                    ..Note::new(60)
                },
                t0 + Duration::from_millis(ms),
            );
        }
    }

    fn assert_bpm(tempo: &PlayedTempo, expected: f32) {
        let bpm = tempo.bpm().unwrap();
        assert!(
            (bpm - expected).abs() < 0.1,
            "expected {expected}, got {bpm}"
        );
    }

    #[test]
    fn one_note_or_chord_has_no_tempo() {
        let mut tempo = PlayedTempo::default();
        play(&mut tempo, Instant::now(), &[(0.0, 0), (0.0, 20)]);
        assert!(tempo.bpm().is_none());
    }

    #[test]
    fn mixed_note_lengths_and_chords_give_a_steady_tempo() {
        let mut tempo = PlayedTempo::default();
        play(
            &mut tempo,
            Instant::now(),
            &[(0.0, 0), (1.0, 1000), (1.0, 1030), (1.5, 1500), (3.5, 3500)],
        );
        assert_bpm(&tempo, 60.0);
        // Four notes in the 3.5 seconds after the first one.
        assert!((tempo.notes_per_minute().unwrap() - 4.0 * 60.0 / 3.5).abs() < 0.1);
    }

    #[test]
    fn follows_a_change_of_speed() {
        let mut tempo = PlayedTempo::default();
        let slow = (0..5u8).map(|i| (f32::from(i), u64::from(i) * 1000));
        let fast = (1..5u8).map(|i| (4.0 + f32::from(i), 4000 + u64::from(i) * 500));
        play(
            &mut tempo,
            Instant::now(),
            &slow.chain(fast).collect::<Vec<_>>(),
        );
        assert_bpm(&tempo, 120.0);
    }

    #[test]
    fn interruption_keeps_the_last_result_but_not_the_gap() {
        let mut tempo = PlayedTempo::default();
        let t0 = Instant::now();
        play(&mut tempo, t0, &[(0.0, 0), (1.0, 1000)]);
        tempo.interrupt();
        play(&mut tempo, t0, &[(0.0, 60_000)]);
        assert_bpm(&tempo, 60.0);
        play(&mut tempo, t0, &[(1.0, 60_500)]);
        assert_bpm(&tempo, 120.0);
    }
}
