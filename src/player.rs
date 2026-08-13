//! Virtual keyboard output via evdev's uinput support.
//!
//! Structured the same way as a real hardware keyboard: every "press" is a
//! `(KeyCode, value)` event on a device that advertises the full set of
//! keys it might use. Because this is a *virtual* device with no physical
//! rollover limit, we're free to hold as many keys down at once as a chord
//! needs -- something a real keyboard often can't do.

use std::collections::HashSet;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use evdev::{uinput::VirtualDevice, AttributeSet, EventType, InputEvent, InputId, KeyCode, BusType};

use crate::keymap::KeyTarget;
use crate::keys::all_possible_keys;

/// How long to hold a key down / how long to wait between the press and
/// release halves of a synthetic "tap" (e.g. the alt+velocity-key combo).
/// Real keyboards and most input pipelines need *some* nonzero gap between
/// a keydown and keyup for the two to register as distinct events.
const TAP_HOLD: Duration = Duration::from_millis(15);

pub struct VirtualKeyboard {
    device: VirtualDevice,
    held: HashSet<KeyCode>,
    shift_down: bool,
}

impl VirtualKeyboard {
    pub fn new() -> Result<Self> {
        let mut keys = AttributeSet::<KeyCode>::new();
        for k in all_possible_keys() {
            keys.insert(k);
        }

        // A generic "Standard" keyboard-shaped USB HID device. There's no
        // specific real product we need to impersonate here (unlike the
        // gamepad case) -- most input pipelines are happy with any device
        // that reports EV_KEY support for the keys it sends.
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
        })
    }

    fn emit_key(&mut self, code: KeyCode, pressed: bool) -> Result<()> {
        self.device
            .emit(&[InputEvent::new(EventType::KEY.0, code.0, pressed as i32)])
            .with_context(|| format!("emitting {code:?} {}", if pressed { "down" } else { "up" }))
    }

    fn ensure_shift(&mut self, want: bool) -> Result<()> {
        if want != self.shift_down {
            self.emit_key(KeyCode::KEY_LEFTSHIFT, want)?;
            self.shift_down = want;
        }
        Ok(())
    }

    /// Presses `target`, first setting shift state to match. If the key is
    /// already held (e.g. a fast repeated note), releases and re-presses
    /// it so the target application sees a fresh keydown transition
    /// instead of a no-op.
    pub fn press(&mut self, target: KeyTarget) -> Result<()> {
        let (code, shift) = target;
        if self.held.contains(&code) {
            self.emit_key(code, false)?;
            self.held.remove(&code);
        }
        self.ensure_shift(shift)?;
        self.emit_key(code, true)?;
        self.held.insert(code);
        Ok(())
    }

    /// Releases `code` if currently held. No-op otherwise (e.g. a NoteOff
    /// for a note we never had a key mapping for).
    pub fn release(&mut self, code: KeyCode) -> Result<()> {
        if self.held.remove(&code) {
            self.emit_key(code, false)?;
        }
        Ok(())
    }

    /// Holds `target` down without regard for whether it's already held
    /// (used for the sustain pedal, which is a level not an event).
    pub fn hold(&mut self, target: KeyTarget) -> Result<()> {
        let (code, shift) = target;
        if !self.held.contains(&code) {
            self.ensure_shift(shift)?;
            self.emit_key(code, true)?;
            self.held.insert(code);
        }
        Ok(())
    }

    /// Quick press-then-release, used for the alt+velocity-tier combo: the
    /// modifier is held down around a brief tap of the tier-select key.
    pub fn tap_with_modifier(&mut self, modifier: KeyTarget, target: KeyTarget) -> Result<()> {
        self.hold(modifier)?;
        thread::sleep(TAP_HOLD);
        self.press(target)?;
        thread::sleep(TAP_HOLD);
        self.release(target.0)?;
        self.release(modifier.0)?;
        Ok(())
    }
}
