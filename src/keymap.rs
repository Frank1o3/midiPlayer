//! Loads and normalizes the piano keymap JSON (note -> key char, velocity
//! tier -> key char, sustain/velocity modifier keys).

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use evdev::KeyCode;
use serde::Deserialize;

use crate::keys::{char_to_keycode, named_key_to_keycode};

#[derive(Debug, Deserialize)]
struct RawRoot {
    #[serde(rename = "pianoMap")]
    piano_map: RawPianoMap,
    #[serde(rename = "sustainKey")]
    sustain_key: String,
    #[serde(rename = "velosityKey")]
    velocity_key: String,
}

#[derive(Debug, Deserialize)]
struct RawPianoMap {
    #[serde(rename = "88keyMap")]
    map_88: Raw88KeyMap,
    #[serde(rename = "61keyMap")]
    map_61: HashMap<String, String>,
    #[serde(rename = "velocityMap")]
    velocity_map: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct Raw88KeyMap {
    #[serde(rename = "lowNotes")]
    low_notes: HashMap<String, String>,
    #[serde(rename = "highNotes")]
    high_notes: HashMap<String, String>,
}

/// Which sub-range of the JSON's note map to use. `Full88` merges
/// `lowNotes` + `61keyMap` + `highNotes` into one 21..=108 table; `Only61`
/// uses just the `61keyMap` (36..=96), which is what you want if the
/// in-game instrument only has 61 keys and the extra low/high notes have
/// no key to land on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Full88,
    Only61,
}

/// A single resolved key press target: the physical key plus whether
/// shift needs to be held for it.
pub type KeyTarget = (KeyCode, bool);

pub struct KeyMap {
    /// MIDI note number -> key to press.
    pub notes: HashMap<u8, KeyTarget>,
    /// Velocity tier thresholds, ascending, e.g. `[(0, key), (4, key), ...]`.
    /// To find the tier for a given velocity, take the last entry whose
    /// threshold is `<= velocity`.
    pub velocity_tiers: Vec<(u8, KeyTarget)>,
    pub sustain_key: KeyTarget,
    pub velocity_modifier_key: KeyTarget,
}

impl KeyMap {
    pub fn load(path: impl AsRef<Path>, layout: Layout) -> Result<Self> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading keymap JSON at {}", path.display()))?;
        let raw: RawRoot = serde_json::from_str(&text)
            .with_context(|| format!("parsing keymap JSON at {}", path.display()))?;

        let mut notes = HashMap::new();
        match layout {
            Layout::Full88 => {
                merge_note_entries(&raw.piano_map.map_88.low_notes, &mut notes)?;
                merge_note_entries(&raw.piano_map.map_61, &mut notes)?;
                merge_note_entries(&raw.piano_map.map_88.high_notes, &mut notes)?;
            }
            Layout::Only61 => {
                merge_note_entries(&raw.piano_map.map_61, &mut notes)?;
            }
        }
        if notes.is_empty() {
            anyhow::bail!("keymap JSON produced an empty note map for layout {layout:?}");
        }

        let mut velocity_tiers: Vec<(u8, KeyTarget)> = raw
            .piano_map
            .velocity_map
            .iter()
            .map(|(k, v)| -> Result<(u8, KeyTarget)> {
                let threshold: u8 = k
                    .parse()
                    .with_context(|| format!("velocityMap key {k:?} is not a valid u8"))?;
                let target = resolve_single_char(v)
                    .with_context(|| format!("velocityMap value {v:?} for tier {k}"))?;
                Ok((threshold, target))
            })
            .collect::<Result<_>>()?;
        velocity_tiers.sort_by_key(|(threshold, _)| *threshold);

        let sustain_key = named_key_to_keycode(&raw.sustain_key)
            .with_context(|| format!("sustainKey {:?} not recognized", raw.sustain_key))?;
        let velocity_modifier_key = named_key_to_keycode(&raw.velocity_key)
            .with_context(|| format!("velosityKey {:?} not recognized", raw.velocity_key))?;

        log::info!(
            "loaded keymap: {} notes, {} velocity tiers, layout={:?}",
            notes.len(),
            velocity_tiers.len(),
            layout
        );

        Ok(Self {
            notes,
            velocity_tiers,
            sustain_key,
            velocity_modifier_key,
        })
    }

    /// Finds the key to press for the given MIDI velocity (0..=127), i.e.
    /// the highest tier threshold that is `<= velocity`. Returns `None`
    /// only if `velocity_tiers` is empty.
    pub fn velocity_tier_for(&self, velocity: u8) -> Option<KeyTarget> {
        self.velocity_tiers
            .iter()
            .rev()
            .find(|(threshold, _)| *threshold <= velocity)
            .map(|(_, target)| *target)
            .or_else(|| self.velocity_tiers.first().map(|(_, t)| *t))
    }
}

fn merge_note_entries(
    src: &HashMap<String, String>,
    dst: &mut HashMap<u8, KeyTarget>,
) -> Result<()> {
    for (note_str, key_str) in src {
        let note: u8 = note_str
            .parse()
            .with_context(|| format!("note key {note_str:?} is not a valid u8 (0..=127)"))?;
        let target = resolve_single_char(key_str)
            .with_context(|| format!("key value {key_str:?} for note {note}"))?;
        dst.insert(note, target);
    }
    Ok(())
}

fn resolve_single_char(s: &str) -> Result<KeyTarget> {
    let mut chars = s.chars();
    let c = chars
        .next()
        .with_context(|| "empty string can't map to a key")?;
    if chars.next().is_some() {
        anyhow::bail!("expected a single character, got {s:?}");
    }
    char_to_keycode(c).with_context(|| format!("no key mapping known for character {c:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_sample_keymap_88_and_merges_ranges() {
        let km = KeyMap::load("sample-keymap.json", Layout::Full88).unwrap();
        // 15 (low) + 61 (core) + 12 (high) = 88 distinct notes.
        assert_eq!(km.notes.len(), 88);
        // Low range note 21 -> "1" -> KEY_1, no shift.
        assert_eq!(km.notes[&21], (KeyCode::KEY_1, false));
        // Core range note 37 -> "!" -> KEY_1 + shift.
        assert_eq!(km.notes[&37], (KeyCode::KEY_1, true));
        // High range note 108 -> "j" -> KEY_J, no shift.
        assert_eq!(km.notes[&108], (KeyCode::KEY_J, false));
        assert_eq!(km.sustain_key, (KeyCode::KEY_SPACE, false));
        assert_eq!(km.velocity_modifier_key, (KeyCode::KEY_LEFTALT, false));
    }

    #[test]
    fn loads_sample_keymap_61_only() {
        let km = KeyMap::load("sample-keymap.json", Layout::Only61).unwrap();
        assert_eq!(km.notes.len(), 61);
        assert!(!km.notes.contains_key(&21));
        assert!(!km.notes.contains_key(&108));
    }

    #[test]
    fn velocity_tier_picks_highest_threshold_at_or_below() {
        let km = KeyMap::load("sample-keymap.json", Layout::Full88).unwrap();
        // Tier thresholds are 0,4,8,...124 mapped to "1","2","3",...
        assert_eq!(km.velocity_tier_for(0), Some((KeyCode::KEY_1, false)));
        assert_eq!(km.velocity_tier_for(3), Some((KeyCode::KEY_1, false)));
        assert_eq!(km.velocity_tier_for(4), Some((KeyCode::KEY_2, false)));
        assert_eq!(km.velocity_tier_for(127), Some((KeyCode::KEY_C, false))); // tier 124 -> "c"
    }
}
