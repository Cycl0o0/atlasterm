// SPDX-License-Identifier: AGPL-3.0-only
//! Terminal setup, the event loop and terminal restoration.

use crate::app::{App, AppEvent};
use crate::ui;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, EventStream,
};
use crossterm::terminal::{
    BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
    disable_raw_mode, enable_raw_mode,
};
use crossterm::{cursor, execute, queue};
use futures::{FutureExt, StreamExt};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use std::io::{self, Stdout, Write};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

type Term = Terminal<CrosstermBackend<Stdout>>;

fn restore_terminal() -> io::Result<()> {
    disable_raw_mode()?;
    execute!(io::stdout(), DisableMouseCapture, DisableBracketedPaste, LeaveAlternateScreen, cursor::Show)
}

fn setup(mouse: bool) -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableBracketedPaste, cursor::Hide)?;
    if mouse {
        execute!(stdout, EnableMouseCapture)?;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = restore_terminal();
        previous(info);
    }));
    Ok(())
}

fn draw(terminal: &mut Term, app: &mut App) -> io::Result<()> {
    queue!(terminal.backend_mut(), BeginSynchronizedUpdate)?;
    if std::mem::take(&mut app.repaint) {
        // Resizing to the same size clears the screen and makes the next
        // frame a full one (ratatui's `clear` would first ask the terminal
        // for the cursor position).
        let size = terminal.size()?;
        terminal.resize(Rect::new(0, 0, size.width, size.height))?;
        app.map.invalidate_graphics();
    }
    terminal.draw(|frame| ui::draw(frame, app))?;
    let graphics = app.map.take_graphics_output();
    let extra = std::mem::take(&mut app.terminal_output);
    let backend = terminal.backend_mut();
    backend.write_all(&graphics)?;
    backend.write_all(&extra)?;
    queue!(backend, EndSynchronizedUpdate)?;
    backend.flush()
}

/// Runs the interactive application until the user quits.
pub async fn run(mut app: App, mut rx: UnboundedReceiver<AppEvent>) -> anyhow::Result<()> {
    let mouse = app.config.ui.mouse;
    setup(mouse)?;
    // Ask the terminal what it supports before the event reader starts, so
    // that graphics are only used where they work. This is done even when
    // the configured renderer is text, because it can be changed in the
    // settings view later.
    let kitty = app.map.caps().probe_kitty();
    if let Some(probe) = crate::map::caps::probe_terminal(Duration::from_millis(400), kitty) {
        tracing::debug!(target: "atlasterm::ui", ?probe, "terminal capabilities");
        app.map.apply_probe(probe);
        if let Some(note) = app.map.note().map(str::to_owned) {
            app.set_status(crate::app::Level::Warning, note);
        }
    }
    // A terminal that does not understand a query may print it: start from a
    // clean screen. The interface is created afterwards, so that its first
    // frame is drawn in full (ratatui's own clear would ask the terminal for
    // the cursor position, and fail on slow connections).
    let created = execute!(io::stdout(), Clear(ClearType::All), cursor::MoveTo(0, 0))
        .and_then(|()| Terminal::new(CrosstermBackend::new(io::stdout())));
    let mut terminal = match created {
        Ok(terminal) => terminal,
        Err(e) => {
            let _ = restore_terminal();
            return Err(e.into());
        }
    };
    let result = event_loop(&mut terminal, &mut app, &mut rx).await;
    let cleanup = app.map.clear_graphics();
    let _ = terminal.backend_mut().write_all(&cleanup);
    let _ = terminal.backend_mut().flush();
    restore_terminal()?;
    let _ = std::panic::take_hook();
    result
}

async fn event_loop(terminal: &mut Term, app: &mut App, rx: &mut UnboundedReceiver<AppEvent>) -> anyhow::Result<()> {
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    app.start();
    loop {
        if app.dirty {
            app.dirty = false;
            draw(terminal, app)?;
        }
        if app.quit {
            return Ok(());
        }
        tokio::select! {
            event = events.next() => match event {
                Some(Ok(event)) => app.on_terminal_event(event),
                Some(Err(e)) => return Err(e.into()),
                None => return Ok(()),
            },
            Some(event) = rx.recv() => app.on_event(event),
            _ = tick.tick() => app.on_tick(),
        }
        // Handle everything already queued before drawing again, so bursts
        // (key repeat, many tiles) cost one frame.
        while let Ok(event) = rx.try_recv() {
            app.on_event(event);
        }
        while let Some(Some(Ok(event))) = events.next().now_or_never() {
            app.on_terminal_event(event);
        }
        if let Some(enable) = app.mouse_capture_request.take() {
            if enable {
                execute!(terminal.backend_mut(), EnableMouseCapture)?;
            } else {
                execute!(terminal.backend_mut(), DisableMouseCapture)?;
            }
        }
    }
}
