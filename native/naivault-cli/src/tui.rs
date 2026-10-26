//! Ratatui dashboard for the headless server: connection details, a live
//! request feed, and running counters. `q`, Esc, Ctrl+C or SIGTERM quits
//! cleanly and releases ports.

use std::io::{Stdout, stdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, Paragraph},
};

use naivault_core as core;

use crate::Served;
use crate::args::Options;

const FEED_CAPACITY: usize = 200;
const TICK_MS: u64 = 100;

struct FeedState {
    lines: Vec<String>,
    requests: u64,
    auths: u64,
    bytes: u64,
}

impl FeedState {
    fn new() -> Self {
        Self {
            lines: Vec::with_capacity(FEED_CAPACITY),
            requests: 0,
            auths: 0,
            bytes: 0,
        }
    }

    fn push(&mut self, line: String) {
        if self.lines.len() >= FEED_CAPACITY {
            self.lines.remove(0);
        }
        self.lines.push(line);
    }

    fn observe(&mut self, event: &core::server::ServerEvent) {
        match event {
            core::server::ServerEvent::Authenticated { .. } => self.auths += 1,
            core::server::ServerEvent::Request { bytes, .. } => {
                self.requests += 1;
                self.bytes += bytes;
            }
        }
        self.push(crate::logging::event_line(event));
    }
}

pub fn serve(
    served: &[Served],
    options: &Options,
    events: core::server::ServerEventReceiver,
    shutdown: &AtomicBool,
) {
    let mut terminal = match setup_terminal() {
        Ok(terminal) => terminal,
        // A terminal that cannot enter raw mode (redirected output races,
        // restricted TTYs) still deserves a working server.
        Err(_) => return crate::logging::serve(served, options, events, shutdown),
    };

    let mut feed = FeedState::new();
    let mut pairing = Vec::new();
    let mut header = Vec::new();

    // Raw mode turns Ctrl+C into a key event; SIGTERM still arrives as a signal.
    while !shutdown.load(Ordering::Relaxed) {
        // Drain everything that arrived during the last tick, then redraw.
        let mut received = false;
        while let Some(event) = events.recv_timeout(Duration::from_millis(0)) {
            feed.observe(&event);
            received = true;
        }
        // Polling also rotates an expired code; the countdown text changes
        // once a second, which is when the header needs a redraw.
        let statuses: Vec<_> = served
            .iter()
            .map(|vault| vault.mount.pairing_status())
            .collect();
        let codes: Vec<_> = statuses.iter().map(crate::logging::pairing_code).collect();
        if header.is_empty() || codes != pairing {
            header = header_lines(served, &statuses, &codes, options);
            pairing = codes;
            received = true;
        }
        if crossterm::event::poll(Duration::from_millis(TICK_MS)).unwrap_or(false)
            && let Ok(Event::Key(key)) = crossterm::event::read()
            && is_quit_key(&key)
        {
            break;
        }
        if received || feed.lines.is_empty() {
            let _ = terminal.draw(|frame| draw(frame, &header, &feed));
        }
    }

    restore_terminal(&mut terminal).ok();
}

fn is_quit_key(key: &KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && match key.code {
            KeyCode::Char('q') | KeyCode::Esc => true,
            KeyCode::Char('c') => key.modifiers.contains(KeyModifiers::CONTROL),
            _ => false,
        }
}

fn setup_terminal() -> std::io::Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = stdout();
    crossterm::execute!(stdout, EnterAlternateScreen)?;
    Terminal::new(CrosstermBackend::new(stdout))
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> std::io::Result<()> {
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    Ok(())
}

fn header_lines(
    served: &[Served],
    statuses: &[core::server::PairingStatus],
    codes: &[Option<String>],
    options: &Options,
) -> Vec<Line<'static>> {
    let mut lines = vec![detail("access", options.acl.as_str())];
    // One port for every vault.
    if let Some(info) = served.first().map(|vault| vault.mount.info()) {
        if let Some(port) = info.port {
            lines.push(detail("port", &port.to_string()));
        }
        if let Some(local) = &info.local_address {
            lines.push(detail("local", local));
        }
        for address in &info.network_addresses {
            lines.push(detail("network", address));
        }
        if let Some(discoverable) = &info.discoverable_as {
            lines.push(detail("discover", discoverable));
        }
    }
    for ((vault, status), code) in served.iter().zip(statuses).zip(codes) {
        lines.push(detail("vault", &vault.path));
        lines.push(detail(
            "  auth",
            &crate::logging::auth_summary(vault.mount.info().auth_mode),
        ));
        if let Some(code) = code {
            lines.push(Line::from(vec![
                Span::styled(format!("{:<8} ", "  code"), label_style()),
                Span::styled(
                    code.clone(),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
        }
        if let Some(note) = crate::logging::pairing_note(options, status) {
            lines.push(detail("  note", note));
        }
    }
    lines
}

fn detail(key: &str, value: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{key:<8} "), label_style()),
        Span::raw(value.to_string()),
    ])
}

fn label_style() -> Style {
    Style::default().fg(Color::Cyan)
}

fn draw(frame: &mut Frame, header: &[Line<'static>], feed: &FeedState) {
    let [header_area, counters_area, feed_area, hint_area] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(u16::try_from(header.len()).unwrap_or(6).saturating_add(2)),
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(1),
        ])
        .horizontal_margin(1)
        .areas(frame.area());

    frame.render_widget(
        Paragraph::new(header.to_vec()).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" naivault-headless "),
        ),
        header_area,
    );

    let counters = Line::from(vec![
        Span::styled(" requests ", Style::default().add_modifier(Modifier::BOLD)),
        Span::raw(feed.requests.to_string()),
        Span::raw("   "),
        Span::styled("auths ", Style::default().add_modifier(Modifier::BOLD)),
        Span::raw(feed.auths.to_string()),
        Span::raw("   "),
        Span::styled("bytes ", Style::default().add_modifier(Modifier::BOLD)),
        Span::raw(feed.bytes.to_string()),
    ]);
    frame.render_widget(
        Paragraph::new(counters).block(Block::default().borders(Borders::ALL)),
        counters_area,
    );

    let items: Vec<ListItem> = feed
        .lines
        .iter()
        .map(|line| ListItem::new(Line::from(line.as_str())))
        .collect();
    frame.render_widget(
        List::new(items).block(Block::default().borders(Borders::ALL).title(" activity ")),
        feed_area,
    );

    frame.render_widget(
        Paragraph::new(Span::styled(
            "q / Ctrl+C: stop server",
            Style::default().fg(Color::DarkGray),
        ))
        .alignment(ratatui::layout::Alignment::Right),
        hint_area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn q_esc_and_ctrl_c_quit_but_plain_c_does_not() {
        let press = |code, modifiers| KeyEvent::new(code, modifiers);
        assert!(is_quit_key(&press(KeyCode::Char('q'), KeyModifiers::NONE)));
        assert!(is_quit_key(&press(KeyCode::Esc, KeyModifiers::NONE)));
        assert!(is_quit_key(&press(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL
        )));
        assert!(!is_quit_key(&press(KeyCode::Char('c'), KeyModifiers::NONE)));
        let mut release = press(KeyCode::Char('q'), KeyModifiers::NONE);
        release.kind = KeyEventKind::Release;
        assert!(!is_quit_key(&release));
    }
}
