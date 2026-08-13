//! Parses a Standard MIDI File into a flat, time-ordered list of playback
//! actions, each stamped with an absolute time in seconds from the start
//! of the song. Tempo changes (`MetaMessage::Tempo`) are honored so the
//! song plays back at the correct real-world speed regardless of how many
//! tempo changes it contains.

use anyhow::{bail, Context, Result};
use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};

#[derive(Debug, Clone, Copy)]
pub enum Action {
    NoteOn { note: u8, velocity: u8 },
    NoteOff { note: u8 },
    /// Sustain pedal (MIDI CC #64). `true` = down, `false` = up.
    Sustain(bool),
}

#[derive(Debug, Clone, Copy)]
pub struct ScheduledEvent {
    /// Seconds from the start of playback.
    pub time: f64,
    pub action: Action,
}

/// One raw (still tick-based) event pulled out of a track, before merging
/// tracks together and resolving tempo.
struct TickEvent<'a> {
    abs_tick: u64,
    kind: TrackEventKind<'a>,
}

pub fn load_timeline(path: impl AsRef<std::path::Path>) -> Result<Vec<ScheduledEvent>> {
    let path = path.as_ref();
    let bytes = std::fs::read(path)
        .with_context(|| format!("reading MIDI file at {}", path.display()))?;
    let smf = Smf::parse(&bytes)
        .with_context(|| format!("parsing MIDI file at {}", path.display()))?;

    let ticks_per_beat = match smf.header.timing {
        Timing::Metrical(tpb) => u16::from(tpb) as f64,
        Timing::Timecode(fps, subframe) => {
            // Timecode-based files tick at a fixed rate (fps * subframe
            // ticks/sec) and don't use tempo meta-events at all, so we
            // handle them as a fixed tick->seconds conversion instead of
            // going through the tempo-tracking path below.
            let ticks_per_second = fps.as_f32() as f64 * subframe as f64;
            return load_timecode_timeline(&smf, ticks_per_second);
        }
    };

    // Flatten every track into (absolute_tick, event) pairs, then merge
    // all tracks by absolute tick. `TrackEventKind` borrows from `bytes`
    // via `smf`, so this all has to stay inside this function's lifetime.
    let mut merged: Vec<TickEvent> = Vec::new();
    for track in &smf.tracks {
        let mut abs_tick: u64 = 0;
        for ev in track {
            abs_tick += u32::from(ev.delta) as u64;
            merged.push(TickEvent {
                abs_tick,
                kind: ev.kind,
            });
        }
    }
    // Stable sort so same-tick events keep their original (track, then
    // in-track) relative order, which matters for e.g. a tempo change
    // that's meant to apply to notes later in the same tick.
    merged.sort_by_key(|e| e.abs_tick);

    let mut timeline = Vec::new();
    let mut current_tick: u64 = 0;
    let mut current_time: f64 = 0.0;
    let mut micros_per_beat: f64 = 500_000.0; // default 120 BPM

    for ev in &merged {
        let delta_ticks = ev.abs_tick.saturating_sub(current_tick);
        current_time += delta_ticks as f64 / ticks_per_beat * micros_per_beat / 1_000_000.0;
        current_tick = ev.abs_tick;

        match ev.kind {
            TrackEventKind::Meta(MetaMessage::Tempo(t)) => {
                micros_per_beat = u32::from(t) as f64;
            }
            TrackEventKind::Midi { message, .. } => {
                if let Some(action) = midi_message_to_action(message) {
                    timeline.push(ScheduledEvent {
                        time: current_time,
                        action,
                    });
                }
            }
            _ => {}
        }
    }

    if timeline.is_empty() {
        bail!("MIDI file contained no note or sustain events");
    }
    log::info!(
        "parsed {} tracks, {} playable events, {:.1}s total",
        smf.tracks.len(),
        timeline.len(),
        timeline.last().map(|e| e.time).unwrap_or(0.0)
    );
    Ok(timeline)
}

fn load_timecode_timeline(smf: &Smf, ticks_per_second: f64) -> Result<Vec<ScheduledEvent>> {
    let mut merged: Vec<TickEvent> = Vec::new();
    for track in &smf.tracks {
        let mut abs_tick: u64 = 0;
        for ev in track {
            abs_tick += u32::from(ev.delta) as u64;
            merged.push(TickEvent {
                abs_tick,
                kind: ev.kind,
            });
        }
    }
    merged.sort_by_key(|e| e.abs_tick);

    let mut timeline = Vec::new();
    for ev in &merged {
        if let TrackEventKind::Midi { message, .. } = ev.kind {
            if let Some(action) = midi_message_to_action(message) {
                timeline.push(ScheduledEvent {
                    time: ev.abs_tick as f64 / ticks_per_second,
                    action,
                });
            }
        }
    }
    if timeline.is_empty() {
        bail!("MIDI file contained no note or sustain events");
    }
    Ok(timeline)
}

fn midi_message_to_action(message: MidiMessage) -> Option<Action> {
    match message {
        MidiMessage::NoteOn { key, vel } => {
            let note = u8::from(key);
            let velocity = u8::from(vel);
            if velocity == 0 {
                // By MIDI convention, NoteOn with velocity 0 means NoteOff.
                Some(Action::NoteOff { note })
            } else {
                Some(Action::NoteOn { note, velocity })
            }
        }
        MidiMessage::NoteOff { key, .. } => Some(Action::NoteOff { note: u8::from(key) }),
        MidiMessage::Controller { controller, value } if u8::from(controller) == 64 => {
            Some(Action::Sustain(u8::from(value) >= 64))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use midly::{num::u4, num::u7, Format, Header, Track, TrackEvent};

    /// Builds and writes a tiny synthetic SMF to `path`:
    ///   t=0.0s   tempo 120bpm, NoteOn  60 vel 100
    ///   t=0.5s   tempo change to 60bpm, NoteOff 60
    ///   t=1.5s   sustain down (CC64=127), NoteOn 62 vel 50
    ///   t=2.5s   sustain up  (CC64=0),   NoteOff 62
    /// (durations computed against whichever tempo is active at that point)
    fn write_synthetic_midi(path: &std::path::Path) {
        let ticks_per_beat: u16 = 480;
        let ch = u4::from(0);

        let mut track = Track::new();
        // tempo 500_000 us/beat = 120 BPM
        track.push(TrackEvent {
            delta: 0.into(),
            kind: TrackEventKind::Meta(MetaMessage::Tempo(500_000.into())),
        });
        track.push(TrackEvent {
            delta: 0.into(),
            kind: TrackEventKind::Midi {
                channel: ch,
                message: MidiMessage::NoteOn { key: u7::from(60), vel: u7::from(100) },
            },
        });
        // 1 beat later at 120bpm = 0.5s. delta = 480 ticks.
        track.push(TrackEvent {
            delta: 480.into(),
            kind: TrackEventKind::Meta(MetaMessage::Tempo(1_000_000.into())), // switch to 60 BPM
        });
        track.push(TrackEvent {
            delta: 0.into(),
            kind: TrackEventKind::Midi {
                channel: ch,
                message: MidiMessage::NoteOff { key: u7::from(60), vel: u7::from(0) },
            },
        });
        // 1 beat later at 60bpm = 1.0s. delta = 480 ticks.
        track.push(TrackEvent {
            delta: 480.into(),
            kind: TrackEventKind::Midi {
                channel: ch,
                message: MidiMessage::Controller {
                    controller: u7::from(64),
                    value: u7::from(127),
                },
            },
        });
        track.push(TrackEvent {
            delta: 0.into(),
            kind: TrackEventKind::Midi {
                channel: ch,
                message: MidiMessage::NoteOn { key: u7::from(62), vel: u7::from(50) },
            },
        });
        // another beat at 60bpm = 1.0s.
        track.push(TrackEvent {
            delta: 480.into(),
            kind: TrackEventKind::Midi {
                channel: ch,
                message: MidiMessage::Controller { controller: u7::from(64), value: u7::from(0) },
            },
        });
        track.push(TrackEvent {
            delta: 0.into(),
            kind: TrackEventKind::Midi {
                channel: ch,
                message: MidiMessage::NoteOff { key: u7::from(62), vel: u7::from(0) },
            },
        });
        track.push(TrackEvent {
            delta: 0.into(),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        });

        let smf = Smf {
            header: Header::new(Format::SingleTrack, Timing::Metrical(ticks_per_beat.into())),
            tracks: vec![track],
        };
        smf.save(path).expect("writing synthetic midi");
    }

    #[test]
    fn tempo_changes_are_honored_in_absolute_timing() {
        let dir = std::env::temp_dir();
        let path = dir.join("piano-mapper-test-synthetic.mid");
        write_synthetic_midi(&path);

        let timeline = load_timeline(&path).unwrap();
        std::fs::remove_file(&path).ok();

        // Expect: NoteOn60@0.0, NoteOff60@0.5, Sustain(true)@1.5,
        // NoteOn62@1.5, Sustain(false)@2.5, NoteOff62@2.5
        assert_eq!(timeline.len(), 6);

        let approx = |a: f64, b: f64| (a - b).abs() < 1e-6;

        assert!(approx(timeline[0].time, 0.0));
        assert!(matches!(timeline[0].action, Action::NoteOn { note: 60, velocity: 100 }));

        assert!(approx(timeline[1].time, 0.5));
        assert!(matches!(timeline[1].action, Action::NoteOff { note: 60 }));

        // Tempo dropped to 60bpm right after t=0.5, so the next 480-tick
        // gap takes a full 1.0s -> lands at 1.5s, not 1.0s.
        assert!(approx(timeline[2].time, 1.5));
        assert!(matches!(timeline[2].action, Action::Sustain(true)));

        assert!(approx(timeline[3].time, 1.5));
        assert!(matches!(timeline[3].action, Action::NoteOn { note: 62, velocity: 50 }));

        assert!(approx(timeline[4].time, 2.5));
        assert!(matches!(timeline[4].action, Action::Sustain(false)));

        assert!(approx(timeline[5].time, 2.5));
        assert!(matches!(timeline[5].action, Action::NoteOff { note: 62 }));
    }
}
