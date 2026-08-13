//! Walks the parsed MIDI timeline in real time, translating each action
//! into virtual keyboard presses at the right moment.

use std::collections::HashMap;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use evdev::KeyCode;

use crate::keymap::KeyMap;
use crate::midi::{Action, ScheduledEvent};
use crate::player::VirtualKeyboard;

pub struct PlaybackOptions {
    /// 1.0 = normal speed, 2.0 = double speed, 0.5 = half speed, etc.
    pub speed: f64,
    /// Delay before the first event fires, giving you time to alt-tab
    /// into the game window and focus the piano.
    pub start_delay: Duration,
}

pub fn play(
    timeline: &[ScheduledEvent],
    keymap: &KeyMap,
    keyboard: &mut VirtualKeyboard,
    opts: &PlaybackOptions,
) -> Result<()> {
    // Which physical key is currently held *for a given MIDI note*, so a
    // NoteOff releases the same key its matching NoteOn pressed -- this
    // matters because the current velocity tier (and therefore the key's
    // shift state) can change between a note's on and off.
    let mut held_notes: HashMap<u8, KeyCode> = HashMap::new();
    let mut current_velocity_tier: Option<KeyCode> = None;
    let mut sustain_down = false;

    let start = Instant::now() + opts.start_delay;
    log::info!(
        "playback starting in {:.1}s ({} events, speed={:.2}x)",
        opts.start_delay.as_secs_f64(),
        timeline.len(),
        opts.speed
    );

    for ev in timeline {
        sleep_until(start + Duration::from_secs_f64(ev.time / opts.speed));

        match ev.action {
            Action::NoteOn { note, velocity } => {
                let Some(target) = keymap.notes.get(&note).copied() else {
                    log::debug!("note {note} has no key mapping, skipping");
                    continue;
                };

                if let Some(tier_target) = keymap.velocity_tier_for(velocity) {
                    if current_velocity_tier != Some(tier_target.0) {
                        if let Err(e) =
                            keyboard.tap_with_modifier(keymap.velocity_modifier_key, tier_target)
                        {
                            log::warn!("failed to switch velocity tier: {e:#}");
                        } else {
                            current_velocity_tier = Some(tier_target.0);
                        }
                    }
                }

                if let Err(e) = keyboard.press(target) {
                    log::warn!("failed to press note {note}: {e:#}");
                    continue;
                }
                held_notes.insert(note, target.0);
            }
            Action::NoteOff { note } => {
                if let Some(code) = held_notes.remove(&note) {
                    if let Err(e) = keyboard.release(code) {
                        log::warn!("failed to release note {note}: {e:#}");
                    }
                }
            }
            Action::Sustain(down) => {
                if down != sustain_down {
                    let result = if down {
                        keyboard.hold(keymap.sustain_key)
                    } else {
                        keyboard.release(keymap.sustain_key.0)
                    };
                    if let Err(e) = result {
                        log::warn!("failed to update sustain pedal: {e:#}");
                    } else {
                        sustain_down = down;
                    }
                }
            }
        }
    }

    // Song ended: release anything still physically held so a truncated
    // or malformed file doesn't leave stuck keys behind.
    for (_, code) in held_notes.drain() {
        let _ = keyboard.release(code);
    }
    if sustain_down {
        let _ = keyboard.release(keymap.sustain_key.0);
    }

    log::info!("playback finished");
    Ok(())
}

/// Sleeps until `target`, using a coarse `thread::sleep` for the bulk of
/// the wait and then spin-waiting the last ~1.5ms for tighter precision
/// than `thread::sleep`'s OS-scheduler-dependent granularity can promise.
/// If `target` is already in the past (e.g. we fell behind), returns
/// immediately.
fn sleep_until(target: Instant) {
    const SPIN_THRESHOLD: Duration = Duration::from_micros(1500);
    loop {
        let now = Instant::now();
        if now >= target {
            return;
        }
        let remaining = target - now;
        if remaining > SPIN_THRESHOLD {
            thread::sleep(remaining - SPIN_THRESHOLD);
        } else {
            std::hint::spin_loop();
        }
    }
}
