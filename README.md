# MIDI Staff Trainer

A desktop app for learning to read sheet music with a MIDI keyboard. Notes are displayed on a grand staff (treble and bass clefs); play the matching key to advance. Supports both a random note trainer with spaced repetition and playback of MIDI files.

## Features

### Staff display
- Grand staff with both treble and bass clefs, rendered using the Noto Music font glyphs (authentic engraved style)
- Notes placed on whichever clef fits: middle C and above on the treble staff, below on the bass staff
- Multi-note staff display with horizontal paging — see upcoming notes at a glance
- Whole, half, quarter, eighth, and sixteenth note heads with stems and flags
- Ledger lines above and below each staff as needed
- Time signature display parsed from MIDI files (fallback 4/4), shown on both staves
- Beat-accurate bar lines across mixed note values and page flips, spanning both staves
- Played notes dim to grey; active note is gold; upcoming notes are medium grey

### Piano keyboard visualization
- Full 88-key keyboard (A0–C8) at the bottom of the window, show/hide with **k**
- Gold key = expected note, shown once you have played it or made a mistake, so that it does not give the answer away. The same goes for the note's name below the keyboard
- Green flash (~500 ms) = correct answer
- Red flash (~500 ms) = wrong answer
- Keys outside the active training range shown slightly dimmer
- Boundary triangles mark the active training range (random mode) or full keyboard range (MIDI file mode)

### Input and feedback
- Connects to any ALSA MIDI input device (USB or hardware MIDI)
- Correct answers flash green and auto-advance after ~1 second
- Playing the next note during the green flash immediately advances
- Wrong answers flash red and prompt you to try again
- The wrong note you played appears on the staff at its own pitch for ~1.5 s (red, crossed out, labelled with its name), next to the expected note, which turns green to show what you should have played
- Wrong notes outside the active training range are shown on the staff the same way, without counting as an attempt, as long as they are at most two notes above or below a staff (E2 to A5, including middle C); notes further out are only named in the status line. In bar-by-bar practice every wrong note is shown and counts as a mistake

### Random trainer
- Configurable note range to match non-full-sized keyboards
- Set range interactively: press **r**, then play any two keys
- Leitner spaced-repetition scheduler: 5 box levels; weaker notes appear more often
- Response latency tracking: fast answers (< 1500 ms) advance the note up a box; slow correct answers stay; wrong answers reset to box 0

### MIDI file mode
- Open any `.mid` or `.midi` file with the **Load MIDI** button
- Note durations (whole/half/quarter/eighth/sixteenth) preserved from the file
- Time signature read from the file

### Bar-by-bar practice
Press **b** to learn the loaded MIDI file in stages:

1. Every bar on its own
2. Every pair of neighbouring bars (1–2, 2–3, …), then every group of three, and so on up to the whole piece
3. The whole piece in time, at 50% of its own tempo and then 10% faster each time, up to full tempo. The allowed timing error shrinks along the way from 35% to 25% of the time between notes, and then to 20% and 15% at full tempo. You can [change how tight it is](#practice-timing)

The header shows where you are in the whole process:

- The current stage out of all stages and what to play, such as `Practice 6/18: bars 2–3`
- The part you are in and how far along it is, such as `Part 1 of 2, notes only: 2 bars at a time (2 of 3)`
- A progress bar with one segment for each number of bars, then, after a gap, one for each timed step. Green segments are behind you, the gold one is where you are, and grey ones are still to come. Stages you skip also count as behind you

How it works:

- One run without mistakes completes a stage; any mistake goes back to the start of the current stage. That includes a wrong key while the last note is still shown in green
- Stages 1 and 2 only check the notes, so take all the time you need
- In stage 3 the first note starts the clock, and a moving line shows when to play the next one. Notes played too early or too late count as mistakes
- The notes of a chord may be played in any order
- **<** and **>** move one stage back or on; **<<** and **>>** change the number of bars, or the timed stage
- Without a MIDI file, practice uses a new random piece of 4 bars, with a full tempo of 80 BPM

### Without a MIDI keyboard
Press **Space** to play the note shown on the staff, and **p** to go back:

- Name the note in your head, then press Space to check: the name appears at the bottom, and the note and its key turn green until your next press
- Press Space on the beat, when you think you have the note. The top right shows your reading speed in notes per minute, and whether you are keeping up with the beat of the piece (80 BPM for random notes) or falling behind. Every note of a chord counts towards the reading speed
- In the timed stages of [bar-by-bar practice](#bar-by-bar-practice) the beat is that of the stage, and you also see how early or late each press was. It never counts as a mistake. Press **>>** to jump to those stages
- One press plays a whole chord
- Space completes practice stages, but leaves the score and the spaced-repetition boxes alone, because it cannot tell whether you read the note correctly
- Going back is never a mistake, and hides the answer again. In a timed stage it stops the beat until you play the next note. If you play that stage on a MIDI keyboard, you then have to play it once more without going back
- In bar-by-bar practice, going back stops at the start of the stage

### General
- The tempo you are playing at, in quarter notes per minute, is shown at the top right of the staff
- Score tracking (correct / total attempts, accuracy %)
- Restart current song/session: **Ctrl+R** or the Restart button
- Continues where you left off, see [Stopping and starting](#stopping-and-starting)

### Stopping and starting
The program saves its state in `~/.cache/midi-staff-trainer/state.toml` after every change, and continues from there the next time it starts. The state covers:

- The training range, the box of every note, and the upcoming notes
- The open MIDI file and your place in it. If the file cannot be opened, the random trainer starts instead, and the file comes back at a later start once it is available again
- The practice stage, which starts again from its first note
- The score, until you restart the song or session
- Whether the piano keyboard is shown

It closes in an orderly way on SIGTERM (which `systemctl stop` sends), SIGINT (Ctrl+C) and SIGHUP. If the window does not close within 3 seconds, the program exits without waiting for it. Because every change is saved at once, a crash or a forced kill loses at most the note being played.

## Keyboard shortcuts

| Key | Action |
|-----|--------|
| **Space** | Play the current note or chord without a MIDI keyboard |
| **p** | Go back one note or chord |
| **r** | Set training range (random mode) |
| **Ctrl+R** | Restart current song / session |
| **k** | Toggle piano keyboard display |
| **b** | Start / leave bar-by-bar practice |
| **Esc** | Cancel range-setting, leave practice, or exit the song |

## Requirements

- Linux with ALSA
- A MIDI keyboard connected via USB or hardware MIDI
- [Nix](https://nixos.org/) (recommended), or Rust 1.96 or newer with the system libraries below

System libraries required (all provided automatically by `nix develop` / `nix run`):

| Library | Purpose |
|---------|---------|
| `alsa-lib` | MIDI input via ALSA |
| `libxkbcommon` | Keyboard input handling |
| `libx11`, `libxcursor`, `libxrandr`, `libxi` | X11 window integration |
| `wayland` | Wayland window integration |
| `libGL` | OpenGL rendering (egui back-end) |
| `dbus` | File picker, through the desktop's XDG portal (`zenity` is used if there is no portal) |
| `fontconfig` | Finds a system font for characters the built-in fonts lack (optional) |

## Installing

With Nix, run the latest version without installing it:

```sh
nix run github:rickprice/midi-staff-trainer
```

Or install the latest release from [crates.io](https://crates.io/crates/midi-staff-trainer) with Cargo, after installing the [system libraries](#requirements):

```sh
cargo install --locked midi-staff-trainer
```

## Building

### With Nix (recommended)

Run the app from your clone:

```sh
nix run
```

Or enter the development shell and build with Cargo:

```sh
nix develop
cargo run --release
```

With [direnv](https://direnv.net/), run `direnv allow` once and the development shell loads automatically whenever you `cd` into the project.

### Without Nix

Install the system libraries (on Debian and Ubuntu `pkg-config`, `libasound2-dev`, `libxkbcommon-x11-0`, `libxcursor1`, `libxrandr2`, `libxi6`, `libgl1`, `libegl1` and `libdbus-1-3`; other distros have equivalents), then:

```sh
cargo build --release
./target/release/midi-staff-trainer
```

## Testing

```sh
nix develop
cargo test
```

## Configuration

On first launch a config file is written to `~/.config/midi-staff-trainer/config.toml`:

```toml
midi_low = 41   # F2 — lowest note your keyboard can send
midi_high = 72  # C5 — highest note your keyboard can send
midi_port = "A-PRO 1"  # substring of MIDI port name to connect to
timing_margin_start = 35  # allowed timing error in the first timed practice stage, in %
timing_margin_end = 15    # allowed timing error in the last timed practice stage, in %
```

Set `midi_low` and `midi_high` to the actual physical range of your keyboard using [MIDI note numbers](https://en.wikipedia.org/wiki/Scientific_pitch_notation) (middle C = 60). If `midi_port` is not set, the first available port is used automatically.

If the file has an error, the app prints it in the terminal and uses the default settings until you correct it.

Common keyboard ranges:

| Keys | Low | High | Example |
|------|-----|------|---------|
| 25   | 60 (C4) | 84 (C6) | mini controllers |
| 32   | 41 (F2) | 72 (C5) | Roland Cakewalk A300-PRO |
| 49   | 48 (C3) | 84 (C6) | Arturia MiniLab |
| 61   | 36 (C2) | 96 (C7) | Alesis Q61 |
| 88   | 21 (A0) | 108 (C8) | full piano |

### Practice timing

The two `timing_margin` settings set how closely you have to keep time in [bar-by-bar practice](#bar-by-bar-practice). Each is a percentage of the time between two notes, from 1 to 99, and lower is stricter. At 60 BPM, 15% lets a quarter note come up to 0.15 seconds early or late.

The margin moves from `timing_margin_start` to `timing_margin_end` as you go through the timed stages. Set both to the same number to keep it constant. Notes always get at least 0.05 seconds, however strict the settings are.

A config file from an older version does not have these settings. Add the two lines to change them, then restart the app.

## Architecture

| File | Responsibility |
|------|---------------|
| `src/app.rs` | egui application — staff drawing, piano keyboard, MIDI polling, feedback state |
| `src/song.rs` | `Song` enum unifying `RandomSong` and `MidiFileSong` — note delivery, restart, range |
| `src/practice.rs` | `Practice` — stages of bar-by-bar practice, timing of notes |
| `src/tempo.rs` | `PlayedTempo` — measures the tempo being played |
| `src/staff.rs` | `Note` type — letter names, octaves, staff positions |
| `src/scheduler.rs` | Leitner spaced-repetition scheduler — box levels, weighted draws, latency tracking |
| `src/config.rs` | TOML config — load / save / defaults (`~/.config/…/config.toml`) |
| `src/state.rs` | Runtime state persisted across sessions (`~/.cache/…/state.toml`) |
| `src/shutdown.rs` | Closes the window on SIGTERM, SIGINT and SIGHUP |
| `src/midi.rs` | ALSA MIDI input connection and port listing |
| `src/main.rs` | Entry point |

## License

BSD 3-Clause — see [LICENSE](LICENSE).
