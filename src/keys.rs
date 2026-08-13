//! Maps the *characters* that appear in the keymap JSON (single chars like
//! `"q"`, `"Q"`, `"!"`, `"5"`, or word-names like `"space"` / `"alt"`) to a
//! physical `(KeyCode, needs_shift)` pair.
//!
//! Important subtlety: on a real keyboard (and identically here, since we
//! emit raw evdev scancodes) there is no such thing as a distinct "shifted
//! key" — `Q` and `q` are the *same* physical key (`KEY_Q`); the character
//! that ends up on screen depends on whether `KEY_LEFTSHIFT` is down at the
//! same time. So `'Q'` and `'!'` both resolve to a base `KeyCode` plus a
//! `shift: bool` flag, and the caller (`player.rs`) is responsible for
//! toggling `KEY_LEFTSHIFT` to match before pressing the base key.

use evdev::KeyCode;

/// Resolves a single character (as used in the note/velocity maps) to the
/// physical key that produces it, plus whether shift must be held.
pub fn char_to_keycode(c: char) -> Option<(KeyCode, bool)> {
    let out = match c {
        // Digits (unshifted) and their shifted symbols, US QWERTY layout.
        '1' => (KeyCode::KEY_1, false),
        '!' => (KeyCode::KEY_1, true),
        '2' => (KeyCode::KEY_2, false),
        '@' => (KeyCode::KEY_2, true),
        '3' => (KeyCode::KEY_3, false),
        '#' => (KeyCode::KEY_3, true),
        '4' => (KeyCode::KEY_4, false),
        '$' => (KeyCode::KEY_4, true),
        '5' => (KeyCode::KEY_5, false),
        '%' => (KeyCode::KEY_5, true),
        '6' => (KeyCode::KEY_6, false),
        '^' => (KeyCode::KEY_6, true),
        '7' => (KeyCode::KEY_7, false),
        '&' => (KeyCode::KEY_7, true),
        '8' => (KeyCode::KEY_8, false),
        '*' => (KeyCode::KEY_8, true),
        '9' => (KeyCode::KEY_9, false),
        '(' => (KeyCode::KEY_9, true),
        '0' => (KeyCode::KEY_0, false),
        ')' => (KeyCode::KEY_0, true),

        // Letters: lowercase = unshifted, uppercase = shifted.
        'a'..='z' => (letter_keycode(c.to_ascii_uppercase()), false),
        'A'..='Z' => (letter_keycode(c), true),

        ' ' => (KeyCode::KEY_SPACE, false),
        '-' => (KeyCode::KEY_MINUS, false),
        '_' => (KeyCode::KEY_MINUS, true),
        '=' => (KeyCode::KEY_EQUAL, false),
        '+' => (KeyCode::KEY_EQUAL, true),
        '.' => (KeyCode::KEY_DOT, false),
        ',' => (KeyCode::KEY_COMMA, false),
        ';' => (KeyCode::KEY_SEMICOLON, false),
        '\'' => (KeyCode::KEY_APOSTROPHE, false),
        '/' => (KeyCode::KEY_SLASH, false),
        '[' => (KeyCode::KEY_LEFTBRACE, false),
        ']' => (KeyCode::KEY_RIGHTBRACE, false),

        _ => return None,
    };
    Some(out)
}

fn letter_keycode(upper: char) -> KeyCode {
    match upper {
        'A' => KeyCode::KEY_A,
        'B' => KeyCode::KEY_B,
        'C' => KeyCode::KEY_C,
        'D' => KeyCode::KEY_D,
        'E' => KeyCode::KEY_E,
        'F' => KeyCode::KEY_F,
        'G' => KeyCode::KEY_G,
        'H' => KeyCode::KEY_H,
        'I' => KeyCode::KEY_I,
        'J' => KeyCode::KEY_J,
        'K' => KeyCode::KEY_K,
        'L' => KeyCode::KEY_L,
        'M' => KeyCode::KEY_M,
        'N' => KeyCode::KEY_N,
        'O' => KeyCode::KEY_O,
        'P' => KeyCode::KEY_P,
        'Q' => KeyCode::KEY_Q,
        'R' => KeyCode::KEY_R,
        'S' => KeyCode::KEY_S,
        'T' => KeyCode::KEY_T,
        'U' => KeyCode::KEY_U,
        'V' => KeyCode::KEY_V,
        'W' => KeyCode::KEY_W,
        'X' => KeyCode::KEY_X,
        'Y' => KeyCode::KEY_Y,
        'Z' => KeyCode::KEY_Z,
        _ => unreachable!("letter_keycode called with non-letter"),
    }
}

/// Resolves the word-style key names used for `sustainKey` / `velosityKey`
/// in the config (`"space"`, `"alt"`, ...), falling back to treating the
/// string as a single literal character if it isn't a recognized name.
pub fn named_key_to_keycode(name: &str) -> Option<(KeyCode, bool)> {
    let lower = name.trim().to_ascii_lowercase();
    let out = match lower.as_str() {
        "space" | "spacebar" => (KeyCode::KEY_SPACE, false),
        "alt" | "leftalt" | "lalt" => (KeyCode::KEY_LEFTALT, false),
        "shift" | "leftshift" | "lshift" => (KeyCode::KEY_LEFTSHIFT, false),
        "ctrl" | "control" | "leftctrl" | "lctrl" => (KeyCode::KEY_LEFTCTRL, false),
        "tab" => (KeyCode::KEY_TAB, false),
        "enter" | "return" => (KeyCode::KEY_ENTER, false),
        _ => {
            let mut chars = name.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                // More than one char and not a known name: we don't know
                // how to press a "combo" as a single key.
                return None;
            }
            return char_to_keycode(c);
        }
    };
    Some(out)
}

/// The full set of physical keys the virtual device needs to advertise
/// support for, so uinput/the kernel/the target app accept events for all
/// of them. Covers every key `char_to_keycode` and `named_key_to_keycode`
/// can produce.
pub fn all_possible_keys() -> Vec<KeyCode> {
    vec![
        KeyCode::KEY_1,
        KeyCode::KEY_2,
        KeyCode::KEY_3,
        KeyCode::KEY_4,
        KeyCode::KEY_5,
        KeyCode::KEY_6,
        KeyCode::KEY_7,
        KeyCode::KEY_8,
        KeyCode::KEY_9,
        KeyCode::KEY_0,
        KeyCode::KEY_A,
        KeyCode::KEY_B,
        KeyCode::KEY_C,
        KeyCode::KEY_D,
        KeyCode::KEY_E,
        KeyCode::KEY_F,
        KeyCode::KEY_G,
        KeyCode::KEY_H,
        KeyCode::KEY_I,
        KeyCode::KEY_J,
        KeyCode::KEY_K,
        KeyCode::KEY_L,
        KeyCode::KEY_M,
        KeyCode::KEY_N,
        KeyCode::KEY_O,
        KeyCode::KEY_P,
        KeyCode::KEY_Q,
        KeyCode::KEY_R,
        KeyCode::KEY_S,
        KeyCode::KEY_T,
        KeyCode::KEY_U,
        KeyCode::KEY_V,
        KeyCode::KEY_W,
        KeyCode::KEY_X,
        KeyCode::KEY_Y,
        KeyCode::KEY_Z,
        KeyCode::KEY_SPACE,
        KeyCode::KEY_MINUS,
        KeyCode::KEY_EQUAL,
        KeyCode::KEY_DOT,
        KeyCode::KEY_COMMA,
        KeyCode::KEY_SEMICOLON,
        KeyCode::KEY_APOSTROPHE,
        KeyCode::KEY_SLASH,
        KeyCode::KEY_LEFTBRACE,
        KeyCode::KEY_RIGHTBRACE,
        KeyCode::KEY_LEFTSHIFT,
        KeyCode::KEY_LEFTALT,
        KeyCode::KEY_LEFTCTRL,
        KeyCode::KEY_TAB,
        KeyCode::KEY_ENTER,
    ]
}
