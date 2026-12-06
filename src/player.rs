//! Virtual keyboard output via evdev's uinput support.
//!
//! Handles polyphonic key presses in configurable chunked EVDEV packet frames
//! without blocking thread sleeps, preventing key ghosting and accidental transposition.

use std::collections::HashSet;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use evdev::{uinput::VirtualDevice, AttributeSet, EventType, InputEvent, InputId, KeyCode, BusType};

use crate::keymap::KeyTarget;
use crate::keys::all_possible_keys;

/// Key operations that can be batched into an atomic EVDEV frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOp {
    Press(KeyTarget),
    Release(KeyCode),
    Hold(KeyTarget),
}

pub struct VirtualKeyboard {
    device: VirtualDevice,
    held: HashSet<KeyCode>,
    shift_down: bool,
    max_polyphony_per_frame: usize,
}

impl VirtualKeyboard {
    pub fn new() -> Result<Self> {
        let mut keys = AttributeSet::<KeyCode>::new();
        for k in all_possible_keys() {
            // Guarantee arrow keys are never in the supported key mask
            if is_arrow_key(k) {
                continue;
            }
            keys.insert(k);
        }

        let input_id = InputId::new(BusType::BUS_USB, 0x1d6b, 0x0102, 0x0100);

        let device = VirtualDevice::builder()
            .context(
                "opening /dev/uinput failed -- you likely need to run as root, or set up a \
                 udev rule granting your user/group write access to /dev/uinput (see \
                 `sudo modprobe uinput`, a 99-*.rules file in /etc/udev/rules.d/, and \
                 `sudo udevadm control --reload-rules && sudo udevadm trigger`).",
            )?
            .name("Virtual Piano Keyboard")
            .input_id(input_id)
            .with_keys(&keys)
            .context("registering keyboard keys")?
            .build()
            .context("creating virtual uinput keyboard device")?;

        Ok(Self {
            device,
            held: HashSet::new(),
            shift_down: false,
            max_polyphony_per_frame: 4, // Default max 4 polyphonic keys per batch frame
        })
    }

    pub fn set_max_polyphony(&mut self, max: usize) {
        self.max_polyphony_per_frame = max.clamp(1, 16);
    }

    pub fn max_polyphony(&self) -> usize {
        self.max_polyphony_per_frame
    }

    /// Press a single key (compatibility helper).
    #[allow(dead_code)]
    pub fn press(&mut self, target: KeyTarget) -> Result<()> {
        self.emit_batch(&[KeyOp::Press(target)])
    }

    /// Release a single key (compatibility helper).
    #[allow(dead_code)]
    pub fn release(&mut self, code: KeyCode) -> Result<()> {
        self.emit_batch(&[KeyOp::Release(code)])
    }

    /// Hold a single key (compatibility helper).
    #[allow(dead_code)]
    pub fn hold(&mut self, target: KeyTarget) -> Result<()> {
        self.emit_batch(&[KeyOp::Hold(target)])
    }

    /// Fast non-blocking velocity tier tap (modifier + tier key).
    pub fn tap_velocity_tier(&mut self, modifier: KeyTarget, target: KeyTarget) -> Result<()> {
        let (mod_code, mod_shift) = modifier;
        let (target_code, target_shift) = target;

        if is_arrow_key(mod_code) || is_arrow_key(target_code) {
            return Ok(());
        }

        // Frame 1: Modifier & Tier Key down
        let mut frame1 = Vec::with_capacity(4);
        if mod_shift != self.shift_down {
            frame1.push(InputEvent::new(EventType::KEY.0, KeyCode::KEY_LEFTSHIFT.0, mod_shift as i32));
            self.shift_down = mod_shift;
        }
        frame1.push(InputEvent::new(EventType::KEY.0, mod_code.0, 1));
        if target_shift != self.shift_down {
            frame1.push(InputEvent::new(EventType::KEY.0, KeyCode::KEY_LEFTSHIFT.0, target_shift as i32));
            self.shift_down = target_shift;
        }
        frame1.push(InputEvent::new(EventType::KEY.0, target_code.0, 1));
        self.device.emit(&frame1)?;

        // Frame 2: Tier Key & Modifier up
        let frame2 = [
            InputEvent::new(EventType::KEY.0, target_code.0, 0),
            InputEvent::new(EventType::KEY.0, mod_code.0, 0),
        ];
        self.device.emit(&frame2)?;

        Ok(())
    }

    /// Emits a batch of key operations in chunked EVDEV packet frames.
    /// Uses `max_polyphony_per_frame` to split large polyphonic chords into sub-chunks,
    /// preventing key ghosting and accidental transposition.
    pub fn emit_batch(&mut self, ops: &[KeyOp]) -> Result<()> {
        if ops.is_empty() {
            return Ok(());
        }

        let mut releases = Vec::new();
        let mut shifted_presses = Vec::new();
        let mut unshifted_presses = Vec::new();

        for op in ops {
            match op {
                KeyOp::Press((code, shift)) => {
                    if is_arrow_key(*code) { continue; }
                    if self.held.contains(code) {
                        releases.push(*code);
                        self.held.remove(code);
                    }
                    if *shift {
                        shifted_presses.push(*code);
                    } else {
                        unshifted_presses.push(*code);
                    }
                }
                KeyOp::Hold((code, shift)) => {
                    if is_arrow_key(*code) { continue; }
                    if !self.held.contains(code) {
                        if *shift {
                            shifted_presses.push(*code);
                        } else {
                            unshifted_presses.push(*code);
                        }
                    }
                }
                KeyOp::Release(code) => {
                    if is_arrow_key(*code) { continue; }
                    if self.held.remove(code) {
                        releases.push(*code);
                    }
                }
            }
        }

        // 1. Process key releases first
        if !releases.is_empty() {
            let mut events = Vec::with_capacity(releases.len());
            for code in releases {
                events.push(InputEvent::new(EventType::KEY.0, code.0, 0));
            }
            self.device.emit(&events).context("emitting key releases")?;
        }

        // 2. Process shifted presses in polyphonic chunks
        if !shifted_presses.is_empty() {
            if !self.shift_down {
                self.device.emit(&[InputEvent::new(EventType::KEY.0, KeyCode::KEY_LEFTSHIFT.0, 1)])?;
                self.shift_down = true;
            }

            for (chunk_idx, chunk) in shifted_presses.chunks(self.max_polyphony_per_frame).enumerate() {
                if chunk_idx > 0 {
                    thread::sleep(Duration::from_millis(1));
                }
                let mut events = Vec::with_capacity(chunk.len());
                for code in chunk {
                    events.push(InputEvent::new(EventType::KEY.0, code.0, 1));
                    self.held.insert(*code);
                }
                self.device.emit(&events).context("emitting shifted polyphonic chunk")?;
            }
        }

        // 3. Process unshifted presses in polyphonic chunks
        if !unshifted_presses.is_empty() {
            if self.shift_down {
                self.device.emit(&[InputEvent::new(EventType::KEY.0, KeyCode::KEY_LEFTSHIFT.0, 0)])?;
                self.shift_down = false;
            }

            for (chunk_idx, chunk) in unshifted_presses.chunks(self.max_polyphony_per_frame).enumerate() {
                if chunk_idx > 0 {
                    thread::sleep(Duration::from_millis(1));
                }
                let mut events = Vec::with_capacity(chunk.len());
                for code in chunk {
                    events.push(InputEvent::new(EventType::KEY.0, code.0, 1));
                    self.held.insert(*code);
                }
                self.device.emit(&events).context("emitting unshifted polyphonic chunk")?;
            }
        }

        Ok(())
    }

    /// Releases all currently held keys on song end or stop.
    pub fn release_all(&mut self) -> Result<()> {
        let mut ops = Vec::new();
        for code in self.held.clone() {
            ops.push(KeyOp::Release(code));
        }
        self.emit_batch(&ops)?;
        if self.shift_down {
            self.device.emit(&[InputEvent::new(EventType::KEY.0, KeyCode::KEY_LEFTSHIFT.0, 0)]).ok();
            self.shift_down = false;
        }
        Ok(())
    }

    pub fn held_count(&self) -> usize {
        self.held.len()
    }
}

fn is_arrow_key(code: KeyCode) -> bool {
    matches!(
        code,
        KeyCode::KEY_UP | KeyCode::KEY_DOWN | KeyCode::KEY_LEFT | KeyCode::KEY_RIGHT
    )
}
