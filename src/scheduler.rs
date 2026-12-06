//! Real-time multi-track MIDI playback engine with polyphonic key batching,
//! interactive transport controls, configurable start delay countdowns, pre-queued transitions, and global hotkeys.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use evdev::KeyCode;

use crate::keymap::KeyMap;
use crate::midi::{Action, ScheduledEvent};
use crate::player::{KeyOp, VirtualKeyboard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Stopped,
    Starting,
    Playing,
    Paused,
    Transitioning,
}

#[derive(Debug, Clone)]
pub struct PlaybackStatus {
    pub state: PlaybackState,
    pub active_song_title: String,
    pub transition_target_title: Option<String>,
    pub queued_target_title: Option<String>,
    pub current_time: f64,
    pub total_duration: f64,
    pub speed: f64,
    pub transition_progress: f64,
    pub transition_duration: f64,
    pub start_delay: f64,
    pub countdown_remaining: f64,
    pub max_polyphony: usize,
    pub held_keys_count: usize,
    pub recent_events: Vec<String>,
}

impl Default for PlaybackStatus {
    fn default() -> Self {
        Self {
            state: PlaybackState::Stopped,
            active_song_title: String::from("None"),
            transition_target_title: None,
            queued_target_title: None,
            current_time: 0.0,
            total_duration: 0.0,
            speed: 1.0,
            transition_progress: 0.0,
            transition_duration: 3.0,
            start_delay: 3.0,
            countdown_remaining: 0.0,
            max_polyphony: 4,
            held_keys_count: 0,
            recent_events: Vec::new(),
        }
    }
}

#[allow(dead_code)]
pub enum PlaybackCommand {
    PlaySong { title: String, timeline: Vec<ScheduledEvent> },
    TransitionTo { title: String, timeline: Vec<ScheduledEvent>, duration: Duration },
    QueueTransitionTarget { title: String, timeline: Vec<ScheduledEvent> },
    TriggerQueuedTransition,
    Pause,
    Resume,
    TogglePause,
    Stop,
    SetSpeed(f64),
    AdjustSpeed(f64),
    SetStartDelay(f64),
    AdjustStartDelay(f64),
    SetMaxPolyphony(usize),
    AdjustMaxPolyphony(isize),
}

/// Active track state inside the scheduler engine.
struct TrackState {
    title: String,
    timeline: Vec<ScheduledEvent>,
    index: usize,
    time: f64,
    total_duration: f64,
    held_notes: HashMap<u8, KeyCode>,
    current_velocity_tier: Option<KeyCode>,
    sustain_down: bool,
}

impl TrackState {
    fn new(title: String, timeline: Vec<ScheduledEvent>) -> Self {
        let total_duration = timeline.last().map(|e| e.time).unwrap_or(0.0);
        Self {
            title,
            timeline,
            index: 0,
            time: 0.0,
            total_duration,
            held_notes: HashMap::new(),
            current_velocity_tier: None,
            sustain_down: false,
        }
    }
}

struct TransitionState {
    incoming: TrackState,
    elapsed: f64,
    duration: f64,
}

pub struct PlaybackEngine {
    status: Arc<Mutex<PlaybackStatus>>,
    cmd_rx: std::sync::mpsc::Receiver<PlaybackCommand>,
}

#[derive(Clone)]
pub struct PlaybackHandle {
    pub status: Arc<Mutex<PlaybackStatus>>,
    pub cmd_tx: std::sync::mpsc::Sender<PlaybackCommand>,
}

impl PlaybackHandle {
    pub fn play_song(&self, title: String, timeline: Vec<ScheduledEvent>) {
        let _ = self.cmd_tx.send(PlaybackCommand::PlaySong { title, timeline });
    }

    #[allow(dead_code)]
    pub fn transition_to(&self, title: String, timeline: Vec<ScheduledEvent>, duration: Duration) {
        let _ = self.cmd_tx.send(PlaybackCommand::TransitionTo { title, timeline, duration });
    }

    pub fn queue_transition_target(&self, title: String, timeline: Vec<ScheduledEvent>) {
        let _ = self.cmd_tx.send(PlaybackCommand::QueueTransitionTarget { title, timeline });
    }

    pub fn trigger_queued_transition(&self) {
        let _ = self.cmd_tx.send(PlaybackCommand::TriggerQueuedTransition);
    }

    pub fn toggle_pause(&self) {
        let _ = self.cmd_tx.send(PlaybackCommand::TogglePause);
    }

    #[allow(dead_code)]
    pub fn pause(&self) {
        let _ = self.cmd_tx.send(PlaybackCommand::Pause);
    }

    #[allow(dead_code)]
    pub fn resume(&self) {
        let _ = self.cmd_tx.send(PlaybackCommand::Resume);
    }

    pub fn stop(&self) {
        let _ = self.cmd_tx.send(PlaybackCommand::Stop);
    }

    pub fn set_speed(&self, speed: f64) {
        let _ = self.cmd_tx.send(PlaybackCommand::SetSpeed(speed));
    }

    pub fn adjust_speed(&self, delta: f64) {
        let _ = self.cmd_tx.send(PlaybackCommand::AdjustSpeed(delta));
    }

    pub fn set_start_delay(&self, delay: f64) {
        let _ = self.cmd_tx.send(PlaybackCommand::SetStartDelay(delay));
    }

    pub fn adjust_start_delay(&self, delta: f64) {
        let _ = self.cmd_tx.send(PlaybackCommand::AdjustStartDelay(delta));
    }

    pub fn adjust_max_polyphony(&self, delta: isize) {
        let _ = self.cmd_tx.send(PlaybackCommand::AdjustMaxPolyphony(delta));
    }
}

pub fn spawn_playback_engine(
    keymap: KeyMap,
    mut keyboard: VirtualKeyboard,
) -> PlaybackHandle {
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
    let status = Arc::new(Mutex::new(PlaybackStatus::default()));
    let status_clone = Arc::clone(&status);

    thread::spawn(move || {
        let engine = PlaybackEngine {
            status: status_clone,
            cmd_rx,
        };
        if let Err(e) = engine.run(&keymap, &mut keyboard) {
            log::error!("playback engine error: {e:#}");
        }
    });

    PlaybackHandle {
        status,
        cmd_tx,
    }
}

impl PlaybackEngine {
    fn run(self, keymap: &KeyMap, keyboard: &mut VirtualKeyboard) -> Result<()> {
        let mut active_track: Option<TrackState> = None;
        let mut transition: Option<TransitionState> = None;
        let mut queued_target: Option<(String, Vec<ScheduledEvent>)> = None;

        let mut is_paused = false;
        let mut speed = 1.0;
        let mut start_delay = 3.0;
        let mut countdown_remaining = 0.0;
        let default_transition_duration = 3.0;

        let mut last_tick = Instant::now();

        loop {
            // 1. Process incoming commands
            while let Ok(cmd) = self.cmd_rx.try_recv() {
                match cmd {
                    PlaybackCommand::PlaySong { title, timeline } => {
                        keyboard.release_all().ok();
                        active_track = Some(TrackState::new(title.clone(), timeline));
                        transition = None;
                        is_paused = false;
                        if start_delay > 0.0 {
                            countdown_remaining = start_delay;
                            self.log_event(format!("Starting '{title}' in {start_delay:.1}s..."));
                        } else {
                            countdown_remaining = 0.0;
                            self.log_event(format!("Playing song: {title}"));
                        }
                    }
                    PlaybackCommand::TransitionTo { title, timeline, duration } => {
                        let duration_secs = duration.as_secs_f64().max(0.1);
                        if active_track.is_some() {
                            self.log_event(format!("Transitioning to: {title} ({duration_secs:.1}s blend)"));
                            transition = Some(TransitionState {
                                incoming: TrackState::new(title, timeline),
                                elapsed: 0.0,
                                duration: duration_secs,
                            });
                        } else {
                            active_track = Some(TrackState::new(title.clone(), timeline));
                            transition = None;
                            is_paused = false;
                            if start_delay > 0.0 {
                                countdown_remaining = start_delay;
                                self.log_event(format!("Starting '{title}' in {start_delay:.1}s..."));
                            } else {
                                countdown_remaining = 0.0;
                                self.log_event(format!("Playing song: {title}"));
                            }
                        }
                    }
                    PlaybackCommand::QueueTransitionTarget { title, timeline } => {
                        self.log_event(format!("Queued transition target: {title}"));
                        queued_target = Some((title, timeline));
                    }
                    PlaybackCommand::TriggerQueuedTransition => {
                        if let Some((title, timeline)) = queued_target.take() {
                            if active_track.is_some() {
                                self.log_event(format!("Triggered queued transition: {title}"));
                                transition = Some(TransitionState {
                                    incoming: TrackState::new(title, timeline),
                                    elapsed: 0.0,
                                    duration: default_transition_duration,
                                });
                            } else {
                                active_track = Some(TrackState::new(title.clone(), timeline));
                                transition = None;
                                is_paused = false;
                                if start_delay > 0.0 {
                                    countdown_remaining = start_delay;
                                    self.log_event(format!("Starting '{title}' in {start_delay:.1}s..."));
                                } else {
                                    countdown_remaining = 0.0;
                                    self.log_event(format!("Playing song: {title}"));
                                }
                            }
                        } else {
                            self.log_event("No queued transition target set (press Tab on a song to queue)".into());
                        }
                    }
                    PlaybackCommand::Pause => {
                        if active_track.is_some() {
                            is_paused = true;
                            keyboard.release_all().ok();
                            self.log_event("Playback paused".into());
                        }
                    }
                    PlaybackCommand::Resume => {
                        if active_track.is_some() {
                            is_paused = false;
                            self.log_event("Playback resumed".into());
                        }
                    }
                    PlaybackCommand::TogglePause => {
                        if active_track.is_some() {
                            if countdown_remaining > 0.0 {
                                // Fast skip countdown
                                countdown_remaining = 0.0;
                                self.log_event("Countdown skipped, playing now".into());
                            } else {
                                is_paused = !is_paused;
                                if is_paused {
                                    keyboard.release_all().ok();
                                    self.log_event("Playback paused".into());
                                } else {
                                    self.log_event("Playback resumed".into());
                                }
                            }
                        }
                    }
                    PlaybackCommand::Stop => {
                        keyboard.release_all().ok();
                        active_track = None;
                        transition = None;
                        countdown_remaining = 0.0;
                        is_paused = false;
                        self.log_event("Playback stopped".into());
                    }
                    PlaybackCommand::SetSpeed(s) => {
                        speed = s.clamp(0.1, 5.0);
                        self.log_event(format!("Speed set to {speed:.2}x"));
                    }
                    PlaybackCommand::AdjustSpeed(delta) => {
                        speed = (speed + delta).clamp(0.1, 5.0);
                        self.log_event(format!("Speed set to {speed:.2}x"));
                    }
                    PlaybackCommand::SetStartDelay(delay) => {
                        start_delay = delay.max(0.0);
                        self.log_event(format!("Start delay set to {start_delay:.1}s"));
                    }
                    PlaybackCommand::AdjustStartDelay(delta) => {
                        start_delay = (start_delay + delta).clamp(0.0, 10.0);
                        self.log_event(format!("Start delay set to {start_delay:.1}s"));
                    }
                    PlaybackCommand::SetMaxPolyphony(max) => {
                        keyboard.set_max_polyphony(max);
                        self.log_event(format!("Max polyphony per frame set to {}", keyboard.max_polyphony()));
                    }
                    PlaybackCommand::AdjustMaxPolyphony(delta) => {
                        let cur = keyboard.max_polyphony() as isize;
                        let new_val = (cur + delta).clamp(1, 16) as usize;
                        keyboard.set_max_polyphony(new_val);
                        self.log_event(format!("Max polyphony per frame set to {}", keyboard.max_polyphony()));
                    }
                }
            }

            let now = Instant::now();
            let dt_real = now.duration_since(last_tick).as_secs_f64();
            last_tick = now;

            if !is_paused && (active_track.is_some() || transition.is_some()) {
                if countdown_remaining > 0.0 {
                    // Tick down start delay countdown before notes begin
                    countdown_remaining = (countdown_remaining - dt_real).max(0.0);
                } else {
                    let dt_song = dt_real * speed;
                    let mut batch_ops = Vec::new();

                    // 2. Advance Transition progress if active
                    let mut transition_finished = false;
                    if let Some(trans) = &mut transition {
                        trans.elapsed += dt_real;
                        let fade_in_vol = (trans.elapsed / trans.duration).clamp(0.0, 1.0);
                        let fade_out_vol = 1.0 - fade_in_vol;

                        // Advance incoming track
                        trans.incoming.time += dt_song;
                        Self::step_track(
                            &mut trans.incoming,
                            keymap,
                            keyboard,
                            fade_in_vol,
                            &mut batch_ops,
                        );

                        // Advance outgoing track
                        if let Some(track) = &mut active_track {
                            track.time += dt_song;
                            Self::step_track(
                                track,
                                keymap,
                                keyboard,
                                fade_out_vol,
                                &mut batch_ops,
                            );
                        }

                        if trans.elapsed >= trans.duration {
                            transition_finished = true;
                        }
                    } else if let Some(track) = &mut active_track {
                        track.time += dt_song;
                        Self::step_track(
                            track,
                            keymap,
                            keyboard,
                            1.0,
                            &mut batch_ops,
                        );
                    }

                    // Execute polyphonic key batch atomically
                    if let Err(e) = keyboard.emit_batch(&batch_ops) {
                        log::warn!("failed emitting evdev key batch: {e:#}");
                    }

                    // Handle transition completion
                    if transition_finished {
                        if let Some(trans) = transition.take() {
                            if let Some(mut old_track) = active_track.take() {
                                let mut release_ops = Vec::new();
                                for (_, code) in old_track.held_notes.drain() {
                                    release_ops.push(KeyOp::Release(code));
                                }
                                if old_track.sustain_down {
                                    release_ops.push(KeyOp::Release(keymap.sustain_key.0));
                                }
                                keyboard.emit_batch(&release_ops).ok();
                            }
                            active_track = Some(trans.incoming);
                            self.log_event("Transition complete".into());
                        }
                    }

                    // Check if main active track has ended
                    if let Some(track) = &active_track {
                        if track.index >= track.timeline.len() && transition.is_none() {
                            self.log_event(format!("Song finished: {}", track.title));
                            keyboard.release_all().ok();
                            active_track = None;
                        }
                    }
                }
            }

            // 3. Update status snapshot for UI
            {
                let mut st = self.status.lock().unwrap();
                st.speed = speed;
                st.start_delay = start_delay;
                st.countdown_remaining = countdown_remaining;
                st.held_keys_count = keyboard.held_count();
                st.max_polyphony = keyboard.max_polyphony();
                st.transition_duration = default_transition_duration;
                st.queued_target_title = queued_target.as_ref().map(|(title, _)| title.clone());

                if countdown_remaining > 0.0 {
                    st.state = PlaybackState::Starting;
                    st.active_song_title = active_track.as_ref().map(|t| t.title.clone()).unwrap_or_default();
                    st.transition_target_title = None;
                    st.transition_progress = 0.0;
                    st.current_time = 0.0;
                    st.total_duration = active_track.as_ref().map(|t| t.total_duration).unwrap_or(0.0);
                } else if let Some(trans) = &transition {
                    st.state = PlaybackState::Transitioning;
                    st.active_song_title = active_track.as_ref().map(|t| t.title.clone()).unwrap_or_default();
                    st.transition_target_title = Some(trans.incoming.title.clone());
                    st.transition_progress = (trans.elapsed / trans.duration).clamp(0.0, 1.0);
                    st.current_time = trans.incoming.time;
                    st.total_duration = trans.incoming.total_duration;
                } else if let Some(track) = &active_track {
                    st.state = if is_paused { PlaybackState::Paused } else { PlaybackState::Playing };
                    st.active_song_title = track.title.clone();
                    st.transition_target_title = None;
                    st.transition_progress = 0.0;
                    st.current_time = track.time;
                    st.total_duration = track.total_duration;
                } else {
                    st.state = PlaybackState::Stopped;
                    st.active_song_title = String::from("None");
                    st.transition_target_title = None;
                    st.current_time = 0.0;
                    st.total_duration = 0.0;
                }
            }

            thread::sleep(Duration::from_millis(2));
        }
    }

    fn step_track(
        track: &mut TrackState,
        keymap: &KeyMap,
        keyboard: &mut VirtualKeyboard,
        volume_scale: f64,
        batch_ops: &mut Vec<KeyOp>,
    ) {
        let current_time = track.time;
        while track.index < track.timeline.len() {
            let ev = &track.timeline[track.index];
            if ev.time > current_time {
                break;
            }
            track.index += 1;

            match ev.action {
                Action::NoteOn { note, velocity } => {
                    let scaled_vel = (velocity as f64 * volume_scale) as u8;
                    if scaled_vel == 0 {
                        continue;
                    }
                    let Some(target) = keymap.notes.get(&note).copied() else {
                        continue;
                    };

                    if let Some(tier_target) = keymap.velocity_tier_for(scaled_vel) {
                        if track.current_velocity_tier != Some(tier_target.0) {
                            keyboard.tap_velocity_tier(keymap.velocity_modifier_key, tier_target).ok();
                            track.current_velocity_tier = Some(tier_target.0);
                        }
                    }

                    batch_ops.push(KeyOp::Press(target));
                    track.held_notes.insert(note, target.0);
                }
                Action::NoteOff { note } => {
                    if let Some(code) = track.held_notes.remove(&note) {
                        batch_ops.push(KeyOp::Release(code));
                    }
                }
                Action::Sustain(down) => {
                    if down != track.sustain_down {
                        if down {
                            batch_ops.push(KeyOp::Hold(keymap.sustain_key));
                        } else {
                            batch_ops.push(KeyOp::Release(keymap.sustain_key.0));
                        }
                        track.sustain_down = down;
                    }
                }
            }
        }
    }

    fn log_event(&self, msg: String) {
        if let Ok(mut st) = self.status.lock() {
            st.recent_events.push(msg);
            if st.recent_events.len() > 20 {
                st.recent_events.remove(0);
            }
        }
    }
}

/// Headless non-blocking or blocking playback compatibility wrapper.
pub fn play(
    timeline: &[ScheduledEvent],
    keymap: &KeyMap,
    keyboard: &mut VirtualKeyboard,
    opts: &PlaybackOptions,
) -> Result<()> {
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

    let mut idx = 0;
    while idx < timeline.len() {
        let ev = &timeline[idx];
        let target_time = start + Duration::from_secs_f64(ev.time / opts.speed);
        sleep_until(target_time);

        let mut batch_ops = Vec::new();

        while idx < timeline.len() {
            let cur_ev = &timeline[idx];
            if (cur_ev.time - ev.time).abs() > 1e-4 {
                break;
            }
            idx += 1;

            match cur_ev.action {
                Action::NoteOn { note, velocity } => {
                    let Some(target) = keymap.notes.get(&note).copied() else {
                        continue;
                    };

                    if let Some(tier_target) = keymap.velocity_tier_for(velocity) {
                        if current_velocity_tier != Some(tier_target.0) {
                            keyboard.tap_velocity_tier(keymap.velocity_modifier_key, tier_target).ok();
                            current_velocity_tier = Some(tier_target.0);
                        }
                    }

                    batch_ops.push(KeyOp::Press(target));
                    held_notes.insert(note, target.0);
                }
                Action::NoteOff { note } => {
                    if let Some(code) = held_notes.remove(&note) {
                        batch_ops.push(KeyOp::Release(code));
                    }
                }
                Action::Sustain(down) => {
                    if down != sustain_down {
                        if down {
                            batch_ops.push(KeyOp::Hold(keymap.sustain_key));
                        } else {
                            batch_ops.push(KeyOp::Release(keymap.sustain_key.0));
                        }
                        sustain_down = down;
                    }
                }
            }
        }

        keyboard.emit_batch(&batch_ops)?;
    }

    keyboard.release_all()?;
    log::info!("playback finished");
    Ok(())
}

pub struct PlaybackOptions {
    pub speed: f64,
    pub start_delay: Duration,
}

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
