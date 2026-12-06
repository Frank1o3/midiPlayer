//! Terminal User Interface (TUI) for interactive MIDI file browsing,
//! real-time playback controls, configurable start delay countdowns, queued transition targeting, and global hotkeys.

use std::fs;
use std::io::Stdout;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Gauge, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Terminal;

use crate::midi::{self, ScheduledEvent};
use crate::scheduler::{PlaybackHandle, PlaybackState, PlaybackStatus};

pub struct MidiFileItem {
    #[allow(dead_code)]
    pub path: PathBuf,
    pub filename: String,
    pub size_bytes: u64,
    pub duration_secs: f64,
    pub timeline: Option<Vec<ScheduledEvent>>,
}

pub struct App {
    midis_dir: PathBuf,
    midi_files: Vec<MidiFileItem>,
    list_state: ListState,
    playback_handle: PlaybackHandle,
    #[allow(dead_code)]
    transition_duration_secs: f64,
}

impl App {
    pub fn new(midis_dir: impl AsRef<Path>, playback_handle: PlaybackHandle) -> Result<Self> {
        let midis_dir = midis_dir.as_ref().to_path_buf();
        let mut app = Self {
            midis_dir,
            midi_files: Vec::new(),
            list_state: ListState::default(),
            playback_handle,
            transition_duration_secs: 3.0,
        };
        app.refresh_midi_files()?;
        if !app.midi_files.is_empty() {
            app.list_state.select(Some(0));
        }
        Ok(app)
    }

    pub fn refresh_midi_files(&mut self) -> Result<()> {
        self.midi_files.clear();
        if !self.midis_dir.exists() {
            fs::create_dir_all(&self.midis_dir)
                .with_context(|| format!("creating directory {}", self.midis_dir.display()))?;
        }

        let entries = fs::read_dir(&self.midis_dir)
            .with_context(|| format!("reading directory {}", self.midis_dir.display()))?;

        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
                if ext == "mid" || ext == "midi" {
                    let filename = path.file_name().unwrap_or_default().to_string_lossy().to_string();
                    let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    
                    let timeline = midi::load_timeline(&path).ok();
                    let duration_secs = timeline
                        .as_ref()
                        .and_then(|t| t.last())
                        .map(|e| e.time)
                        .unwrap_or(0.0);

                    self.midi_files.push(MidiFileItem {
                        path,
                        filename,
                        size_bytes,
                        duration_secs,
                        timeline,
                    });
                }
            }
        }

        self.midi_files.sort_by(|a, b| a.filename.cmp(&b.filename));
        if let Some(sel) = self.list_state.selected() {
            if sel >= self.midi_files.len() && !self.midi_files.is_empty() {
                self.list_state.select(Some(self.midi_files.len() - 1));
            }
        } else if !self.midi_files.is_empty() {
            self.list_state.select(Some(0));
        }

        Ok(())
    }

    fn select_next(&mut self) {
        if self.midi_files.is_empty() {
            return;
        }
        let i = match self.list_state.selected() {
            Some(i) => (i + 1) % self.midi_files.len(),
            None => 0,
        };
        self.list_state.select(Some(i));
    }

    fn select_prev(&mut self) {
        if self.midi_files.is_empty() {
            return;
        }
        let i = match self.list_state.selected() {
            Some(i) => {
                if i == 0 {
                    self.midi_files.len() - 1
                } else {
                    i - 1
                }
            }
            None => 0,
        };
        self.list_state.select(Some(i));
    }

    fn selected_file(&self) -> Option<&MidiFileItem> {
        self.list_state.selected().and_then(|i| self.midi_files.get(i))
    }

    fn play_selected(&mut self) {
        if let Some(item) = self.selected_file() {
            if let Some(timeline) = &item.timeline {
                self.playback_handle.play_song(item.filename.clone(), timeline.clone());
            }
        }
    }

    fn queue_selected_target(&mut self) {
        if let Some(item) = self.selected_file() {
            if let Some(timeline) = &item.timeline {
                self.playback_handle.queue_transition_target(item.filename.clone(), timeline.clone());
            }
        }
    }

    fn trigger_transition(&mut self) {
        self.playback_handle.trigger_queued_transition();
    }
}

pub fn run_ui(midis_dir: impl AsRef<Path>, playback_handle: PlaybackHandle) -> Result<()> {
    enable_raw_mode().context("enabling terminal raw mode")?;
    let mut stdout = std::io::stdout();
    execute!(stdout, EnterAlternateScreen).context("entering alternate screen")?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).context("initializing ratatui terminal")?;

    let app = App::new(midis_dir, playback_handle);
    let res = main_loop(&mut terminal, app);

    disable_raw_mode().ok();
    execute!(terminal.backend_mut(), LeaveAlternateScreen).ok();
    terminal.show_cursor().ok();

    res
}

fn main_loop(terminal: &mut Terminal<CrosstermBackend<Stdout>>, app: Result<App>) -> Result<()> {
    let mut app = app?;

    loop {
        let status = {
            let lock = app.playback_handle.status.lock().unwrap();
            lock.clone()
        };

        terminal.draw(|f| draw_ui(f, &mut app, &status))?;

        if event::poll(Duration::from_millis(40))? {
            if let Event::Key(key) = event::read()? {
                match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => break,
                    KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,

                    KeyCode::Up | KeyCode::Char('k') => app.select_prev(),
                    KeyCode::Down | KeyCode::Char('j') => app.select_next(),

                    KeyCode::Enter => app.play_selected(),
                    KeyCode::Tab => app.queue_selected_target(),
                    KeyCode::Char('t') | KeyCode::Char('b') => app.trigger_transition(),

                    KeyCode::Char(' ') | KeyCode::Char('p') => app.playback_handle.toggle_pause(),
                    KeyCode::Char('s') => app.playback_handle.stop(),

                    KeyCode::Char('+') | KeyCode::Char('=') | KeyCode::Right => {
                        app.playback_handle.adjust_speed(0.1);
                    }
                    KeyCode::Char('-') | KeyCode::Left => {
                        app.playback_handle.adjust_speed(-0.1);
                    }

                    KeyCode::Char('{') => {
                        app.playback_handle.adjust_start_delay(-0.5);
                    }
                    KeyCode::Char('}') => {
                        app.playback_handle.adjust_start_delay(0.5);
                    }

                    KeyCode::Char('[') => {
                        app.playback_handle.adjust_max_polyphony(-1);
                    }
                    KeyCode::Char(']') => {
                        app.playback_handle.adjust_max_polyphony(1);
                    }

                    KeyCode::Char('r') => {
                        app.refresh_midi_files().ok();
                    }
                    _ => {}
                }
            }
        }
    }

    Ok(())
}

fn draw_ui(f: &mut ratatui::Frame, app: &mut App, status: &PlaybackStatus) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Header
            Constraint::Min(10),   // Main content
            Constraint::Length(3), // Footer keybinds
        ])
        .split(f.area());

    // 1. Header
    let header_block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .title(" Virtual Piano MIDI Auto-Player & Blend Mixer ");
    
    let header_text = vec![Line::from(vec![
        Span::styled("Status: ", Style::default().fg(Color::Gray)),
        match status.state {
            PlaybackState::Stopped => Span::styled("STOPPED", Style::default().fg(Color::DarkGray)),
            PlaybackState::Starting => Span::styled(format!("STARTING ({:.1}s)", status.countdown_remaining), Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
            PlaybackState::Playing => Span::styled("PLAYING", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
            PlaybackState::Paused => Span::styled("PAUSED", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            PlaybackState::Transitioning => Span::styled("TRANSITIONING", Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD)),
        },
        Span::raw("  |  "),
        Span::styled("Speed: ", Style::default().fg(Color::Gray)),
        Span::styled(format!("{:.2}x", status.speed), Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
        Span::raw("  |  "),
        Span::styled("Start Delay: ", Style::default().fg(Color::Gray)),
        Span::styled(format!("{:.1}s ({{ / }})", status.start_delay), Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
        Span::raw("  |  "),
        Span::styled("Max Polyphony/Frame: ", Style::default().fg(Color::Gray)),
        Span::styled(format!("{} ([ / ])", status.max_polyphony), Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
        Span::raw("  |  "),
        Span::styled("Polyphony Held: ", Style::default().fg(Color::Gray)),
        Span::styled(format!("{}", status.held_keys_count), Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
    ])];
    
    let header_paragraph = Paragraph::new(header_text).block(header_block);
    f.render_widget(header_paragraph, chunks[0]);

    // 2. Main Content Split (Left: MIDI Explorer, Right: Transport & Details)
    let main_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(40), Constraint::Percentage(60)])
        .split(chunks[1]);

    // Left Panel: MIDI File List
    let items: Vec<ListItem> = app
        .midi_files
        .iter()
        .map(|item| {
            let is_active = status.active_song_title == item.filename;
            let is_target = status.transition_target_title.as_ref() == Some(&item.filename);
            let is_queued = status.queued_target_title.as_ref() == Some(&item.filename);

            let prefix = if is_target {
                " [BLENDING] "
            } else if is_active && status.state == PlaybackState::Starting {
                " [COUNTDOWN]"
            } else if is_active {
                " [PLAYING]  "
            } else if is_queued {
                " [QUEUED]   "
            } else {
                "   "
            };

            let style = if is_target {
                Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD)
            } else if is_active {
                Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
            } else if is_queued {
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };

            let duration_fmt = format_seconds(item.duration_secs);
            let size_kb = item.size_bytes as f64 / 1024.0;

            let line = Line::from(vec![
                Span::styled(prefix, style),
                Span::styled(item.filename.clone(), style),
                Span::styled(format!(" ({duration_fmt}, {size_kb:.1}KB)"), Style::default().fg(Color::DarkGray)),
            ]);

            ListItem::new(line)
        })
        .collect();

    let list_block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Blue))
        .title(format!(" MIDI Songs in `{}` ({}) ", app.midis_dir.display(), app.midi_files.len()));

    let list_widget = List::new(items)
        .block(list_block)
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");

    f.render_stateful_widget(list_widget, main_chunks[0], &mut app.list_state);

    // Right Panel Split
    let right_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(7), Constraint::Length(6), Constraint::Min(4)])
        .split(main_chunks[1]);

    // Transport Box
    let transport_block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Green))
        .title(" Transport & Progress ");

    let (gauge_title, progress_ratio, gauge_color) = if status.state == PlaybackState::Starting {
        let label = format!(
            "Starting in {:.1}s... Alt-Tab to focus piano window! - {}",
            status.countdown_remaining, status.active_song_title
        );
        let ratio = if status.start_delay > 0.0 {
            (1.0 - (status.countdown_remaining / status.start_delay)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        (label, ratio, Color::Cyan)
    } else {
        let cur_fmt = format_seconds(status.current_time);
        let tot_fmt = format_seconds(status.total_duration);
        let ratio = if status.total_duration > 0.0 {
            (status.current_time / status.total_duration).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let label = format!("{} / {} - {}", cur_fmt, tot_fmt, status.active_song_title);
        (label, ratio, Color::Green)
    };

    let progress_gauge = Gauge::default()
        .block(transport_block)
        .gauge_style(Style::default().fg(gauge_color).bg(Color::Black))
        .label(gauge_title)
        .ratio(progress_ratio);

    f.render_widget(progress_gauge, right_chunks[0]);

    // Transition Blend Gauge Box
    let blend_block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Magenta))
        .title(" Song Transition / Blend Engine ");

    let blend_label = if let Some(target) = &status.transition_target_title {
        format!(
            "Crossfading: {} -> {} ({:.0}%)",
            status.active_song_title,
            target,
            status.transition_progress * 100.0
        )
    } else if let Some(queued) = &status.queued_target_title {
        format!("Queued Target: {queued} (Press F10 or 't' to start blend)")
    } else {
        String::from("No queued target (Press 'Tab' on a song to queue it, then F10 to blend)")
    };

    let blend_gauge = Gauge::default()
        .block(blend_block)
        .gauge_style(Style::default().fg(Color::Magenta).bg(Color::Black))
        .label(blend_label)
        .ratio(status.transition_progress);

    f.render_widget(blend_gauge, right_chunks[1]);

    // Log & Event Monitor Box
    let log_block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(" Live Playback & Hotkey Log ");

    let log_lines: Vec<Line> = status
        .recent_events
        .iter()
        .rev()
        .take(10)
        .map(|msg| Line::from(Span::styled(msg, Style::default().fg(Color::Gray))))
        .collect();

    let log_paragraph = Paragraph::new(log_lines)
        .block(log_block)
        .wrap(Wrap { trim: true });

    f.render_widget(log_paragraph, right_chunks[2]);

    // 3. Footer Keybind Legend
    let footer_block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow));

    let keybinds = vec![Line::from(vec![
        Span::styled("[In-Game Hotkeys]: ", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
        Span::styled("F9", Style::default().fg(Color::Cyan)),
        Span::raw(" Pause | "),
        Span::styled("F10", Style::default().fg(Color::Magenta)),
        Span::raw(" Blend | "),
        Span::styled("F11/F12", Style::default().fg(Color::Yellow)),
        Span::raw(" Speed | "),
        Span::styled("[TUI]: ", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
        Span::styled("Tab", Style::default().fg(Color::Cyan)),
        Span::raw(" Queue | "),
        Span::styled("Enter", Style::default().fg(Color::Green)),
        Span::raw(" Play | "),
        Span::styled("{ / }", Style::default().fg(Color::Cyan)),
        Span::raw(" Delay | "),
        Span::styled("[ / ]", Style::default().fg(Color::Cyan)),
        Span::raw(" Poly | "),
        Span::styled("q", Style::default().fg(Color::Red)),
        Span::raw(" Quit"),
    ])];

    let footer_paragraph = Paragraph::new(keybinds).block(footer_block);
    f.render_widget(footer_paragraph, chunks[2]);
}

fn format_seconds(seconds: f64) -> String {
    let total_secs = seconds.max(0.0) as u64;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{:02}:{:02}", mins, secs)
}
