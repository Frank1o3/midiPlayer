//! MIDI file -> virtual keyboard piano auto-player.
//!
//! Pipeline:
//!
//!   .mid file --midi.rs--> Vec<ScheduledEvent> (absolute seconds, tempo-
//!                          aware) --scheduler.rs--> VirtualKeyboard
//!                          (uinput) presses, driven by keymap.rs's
//!                          note/velocity/sustain -> key resolution.
//!
//! Run with `--help` for usage.

mod keymap;
mod keys;
mod midi;
mod player;
mod scheduler;

use std::time::Duration;

use anyhow::{bail, Context, Result};
use keymap::{KeyMap, Layout};
use player::VirtualKeyboard;
use scheduler::PlaybackOptions;

struct Args {
    midi_path: String,
    keymap_path: String,
    layout: Layout,
    speed: f64,
    start_delay: f64,
}

fn print_usage() {
    eprintln!(
        "Usage: piano-mapper --midi <song.mid> --keymap <keymap.json> [options]\n\
         \n\
         Options:\n\
         \x20 --midi <path>       Path to the .mid file to play (required)\n\
         \x20 --keymap <path>     Path to the keymap JSON (required)\n\
         \x20 --layout 88|61      Which note range to use (default: 88)\n\
         \x20 --speed <factor>    Playback speed multiplier (default: 1.0)\n\
         \x20 --start-delay <s>   Seconds to wait before playing (default: 3.0)\n\
         \x20 -h, --help          Show this help"
    );
}

fn parse_args() -> Result<Args> {
    let mut midi_path = None;
    let mut keymap_path = None;
    let mut layout = Layout::Full88;
    let mut speed = 1.0;
    let mut start_delay = 3.0;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--midi" => {
                midi_path = Some(args.next().context("--midi requires a path argument")?)
            }
            "--keymap" => {
                keymap_path = Some(args.next().context("--keymap requires a path argument")?)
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
            "--start-delay" => {
                let v = args.next().context("--start-delay requires a number")?;
                start_delay = v
                    .parse()
                    .with_context(|| format!("invalid --start-delay value {v:?}"))?;
            }
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            other => bail!("unrecognized argument {other:?} (see --help)"),
        }
    }

    Ok(Args {
        midi_path: midi_path.context("missing required --midi <path>")?,
        keymap_path: keymap_path.context("missing required --keymap <path>")?,
        layout,
        speed,
        start_delay,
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
    let timeline = midi::load_timeline(&args.midi_path)?;
    let keymap = KeyMap::load(&args.keymap_path, args.layout)?;

    log::info!("creating virtual keyboard...");
    let mut keyboard = VirtualKeyboard::new()?;
    log::info!("virtual keyboard ready.");

    let opts = PlaybackOptions {
        speed: args.speed,
        start_delay: Duration::from_secs_f64(args.start_delay.max(0.0)),
    };
    scheduler::play(&timeline, &keymap, &mut keyboard, &opts)
}
