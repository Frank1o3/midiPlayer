//! MIDI file -> virtual keyboard piano auto-player & mixer with interactive TUI and global hotkeys.
//!
//! Features:
//!   - Non-blocking polyphonic key press batching & chunking via Linux evdev uinput
//!   - Protection against key rollover ghosting and accidental arrow-key transposition
//!   - Global Hotkeys usable while in-game (F9: Pause, F10: Transition, F11/F12: Speed)
//!   - Interactive Terminal UI (TUI) for song selection & queuing from `midis/` directory
//!   - Seamless song blending / crossfade transitions between MIDI tracks

mod global_hotkeys;
mod keymap;
mod keys;
mod midi;
mod player;
mod scheduler;
mod ui;

use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use keymap::{KeyMap, Layout};
use player::VirtualKeyboard;
use scheduler::PlaybackOptions;

struct Args {
    midi_path: Option<String>,
    keymap_path: String,
    midis_dir: String,
    layout: Layout,
    speed: f64,
    start_delay: f64,
    max_polyphony: usize,
    ui_mode: bool,
}

fn print_usage() {
    eprintln!(
        "Usage: midiPlayer [options]\n\
         \n\
         Options:\n\
         \x20 --midi <path>       Path to a .mid file to play immediately (headless mode)\n\
         \x20 --keymap <path>     Path to the keymap JSON (default: sample-keymap.json)\n\
         \x20 --midis-dir <dir>   Directory containing MIDI songs (default: midis)\n\
         \x20 --layout 88|61      Which note range to use (default: 88)\n\
         \x20 --speed <factor>    Playback speed multiplier (default: 1.0)\n\
         \x20 --max-polyphony <n> Max polyphonic keys per frame batch (default: 4)\n\
         \x20 --start-delay <s>   Seconds to wait before playing in CLI mode (default: 3.0)\n\
         \x20 --ui                Force interactive TUI mode (default when --midi is omitted)\n\
         \x20 -h, --help          Show this help"
    );
}

fn parse_args() -> Result<Args> {
    let mut midi_path = None;
    let mut keymap_path = String::from("sample-keymap.json");
    let mut midis_dir = String::from("midis");
    let mut layout = Layout::Full88;
    let mut speed = 1.0;
    let mut start_delay = 3.0;
    let mut max_polyphony = 8;
    let mut ui_mode = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--midi" => {
                midi_path = Some(args.next().context("--midi requires a path argument")?)
            }
            "--keymap" => {
                keymap_path = args.next().context("--keymap requires a path argument")?;
            }
            "--midis-dir" => {
                midis_dir = args.next().context("--midis-dir requires a directory path")?;
            }
            "--layout" => {
                let v = args.next().context("--layout requires 88 or 61")?;
                layout = match v.as_str() {
                    "88" => Layout::Full88,
                    "61" => Layout::Only61,
                    other => bail!("--layout must be 88 or 61, got {other:?}"),
                };
            }
            "--speed" => {
                let v = args.next().context("--speed requires a number")?;
                speed = v.parse().with_context(|| format!("invalid --speed value {v:?}"))?;
                if speed <= 0.0 {
                    bail!("--speed must be positive, got {speed}");
                }
            }
            "--max-polyphony" => {
                let v = args.next().context("--max-polyphony requires a number")?;
                max_polyphony = v.parse().with_context(|| format!("invalid --max-polyphony value {v:?}"))?;
            }
            "--start-delay" => {
                let v = args.next().context("--start-delay requires a number")?;
                start_delay = v
                    .parse()
                    .with_context(|| format!("invalid --start-delay value {v:?}"))?;
            }
            "--ui" => {
                ui_mode = true;
            }
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            other => bail!("unrecognized argument {other:?} (see --help)"),
        }
    }

    if midi_path.is_none() {
        ui_mode = true;
    }

    Ok(Args {
        midi_path,
        keymap_path,
        midis_dir,
        layout,
        speed,
        start_delay,
        max_polyphony,
        ui_mode,
    })
}

fn main() {
    env_logger::Builder::from_default_env()
        .filter_level(log::LevelFilter::Info)
        .parse_default_env()
        .init();

    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e:#}");
            print_usage();
            std::process::exit(2);
        }
    };

    if let Err(e) = run(args) {
        log::error!("fatal: {e:#}");
        std::process::exit(1);
    }
}

fn run(args: Args) -> Result<()> {
    if !Path::new(&args.keymap_path).exists() {
        bail!(
            "keymap JSON file '{}' not found. Specify a valid file with --keymap <path>",
            args.keymap_path
        );
    }

    let keymap = KeyMap::load(&args.keymap_path, args.layout)?;
    log::info!("creating virtual keyboard...");
    let mut keyboard = VirtualKeyboard::new()?;
    keyboard.set_max_polyphony(args.max_polyphony);
    log::info!("virtual keyboard ready (max_polyphony={}).", keyboard.max_polyphony());

    if args.ui_mode && args.midi_path.is_none() {
        let handle = scheduler::spawn_playback_engine(keymap, keyboard);
        handle.set_speed(args.speed);
        handle.set_start_delay(args.start_delay);
        
        // Spawn background global hotkey listener for in-game shortcuts (F9-F12)
        global_hotkeys::spawn_global_hotkey_listener(handle.clone());
        
        ui::run_ui(&args.midis_dir, handle)
    } else if let Some(midi_path) = args.midi_path {
        let timeline = midi::load_timeline(&midi_path)?;
        let opts = PlaybackOptions {
            speed: args.speed,
            start_delay: Duration::from_secs_f64(args.start_delay.max(0.0)),
        };
        scheduler::play(&timeline, &keymap, &mut keyboard, &opts)
    } else {
        bail!("No MIDI file specified and UI mode disabled");
    }
}
