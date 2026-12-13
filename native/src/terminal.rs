//! Project terminal: a local PTY (portable-pty, the WezTerm PTY library) in the
//! project directory, emulated by alacritty_terminal (the Alacritty VT core).
//! This module only bridges bytes and paints the grid with egui; parsing,
//! scrollback, cursor and modes belong to the mature components.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use portable_pty::{native_pty_system, CommandBuilder, PtySize};

const MAX_HISTORY: usize = 10_000;

#[derive(Clone)]
struct EventProxy {
    wake: egui::Context,
    title: Arc<Mutex<Option<String>>>,
}

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        match event {
            Event::Wakeup | Event::MouseCursorDirty | Event::CursorBlinkingChange => {
                self.wake.request_repaint();
            }
            Event::Title(title) => *self.title.lock().unwrap() = Some(title),
            Event::ResetTitle => *self.title.lock().unwrap() = None,
            Event::Exit => self.wake.request_repaint(),
            _ => {}
        }
    }
}

pub struct Terminal {
    term: Arc<FairMutex<Term<EventProxy>>>,
    title: Arc<Mutex<Option<String>>>,
    size: TermSize,
    pub connected: bool,
    pub closed: Arc<AtomicBool>,
    pub error: Option<String>,
    out: Option<Receiver<Vec<u8>>>,
    pty: Option<Pty>,
    reader: Option<JoinHandle<()>>,
    last_resize: Option<Instant>,
    pending_size: Option<(u16, u16)>,
}

struct Pty {
    master: Box<dyn portable_pty::MasterPty + Send>,
    writer: Box<dyn std::io::Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
}

impl Default for Terminal {
    fn default() -> Self {
        Self::new()
    }
}

impl Terminal {
    pub fn new() -> Self {
        Self::with_size(80, 24)
    }

    fn with_size(cols: usize, rows: usize) -> Self {
        let ctx = egui::Context::default();
        let title = Arc::new(Mutex::new(None));
        let proxy = EventProxy {
            wake: ctx,
            title: title.clone(),
        };
        let config = Config {
            scrolling_history: MAX_HISTORY,
            ..Default::default()
        };
        let size = TermSize::new(cols, rows);
        Self {
            term: Arc::new(FairMutex::new(Term::new(config, &size, proxy))),
            title,
            size,
            connected: false,
            closed: Arc::new(AtomicBool::new(false)),
            error: None,
            out: None,
            pty: None,
            reader: None,
            last_resize: None,
            pending_size: None,
        }
    }

    /// Bind the repaint context once the real UI context exists.
    pub fn bind_context(&mut self, ctx: &egui::Context) {
        let title = self.title.clone();
        let proxy = EventProxy {
            wake: ctx.clone(),
            title,
        };
        let config = Config {
            scrolling_history: MAX_HISTORY,
            ..Default::default()
        };
        let size = TermSize::new(self.size.columns, self.size.screen_lines);
        self.term = Arc::new(FairMutex::new(Term::new(config, &size, proxy)));
    }

    pub fn idle(&self) -> bool {
        self.out.is_none()
    }

    pub fn title(&self) -> Option<String> {
        self.title.lock().unwrap().clone()
    }

    /// Spawn the project shell on a local PTY; a reader thread feeds bytes.
    pub fn connect(&mut self, directory: String) {
        self.disconnect();
        self.error = None;
        self.closed = Arc::new(AtomicBool::new(false));
        let system = native_pty_system();
        let size = PtySize {
            rows: self.size.screen_lines as u16,
            cols: self.size.columns as u16,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pair = match system.openpty(size) {
            Ok(pair) => pair,
            Err(error) => {
                self.error = Some(format!("启动终端失败: {error}"));
                return;
            }
        };
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_owned());
        let mut cmd = CommandBuilder::new(&shell);
        if shell.ends_with("zsh") {
            cmd.args(["-o", "NO_PROMPT_SP", "-i"]);
        }
        cmd.cwd(directory);
        cmd.env("TERM", "xterm-256color");
        let child = match pair.slave.spawn_command(cmd) {
            Ok(child) => child,
            Err(error) => {
                self.error = Some(format!("启动 shell 失败: {error}"));
                return;
            }
        };
        drop(pair.slave);
        let writer = match pair.master.take_writer() {
            Ok(writer) => writer,
            Err(error) => {
                self.error = Some(format!("终端写入端失败: {error}"));
                return;
            }
        };
        let mut reader = match pair.master.try_clone_reader() {
            Ok(reader) => reader,
            Err(error) => {
                self.error = Some(format!("终端读取端失败: {error}"));
                return;
            }
        };
        let (out_tx, out_rx) = channel::<Vec<u8>>();
        let closed = self.closed.clone();
        self.out = Some(out_rx);
        self.pty = Some(Pty {
            master: pair.master,
            writer,
            child,
        });
        self.connected = true;
        self.reader = Some(std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                if closed.load(Ordering::SeqCst) {
                    return;
                }
                match reader.read(&mut buf) {
                    Ok(0) => {
                        closed.store(true, Ordering::SeqCst);
                        return;
                    }
                    Ok(n) => {
                        if out_tx.send(buf[..n].to_vec()).is_err() {
                            return;
                        }
                    }
                    Err(_) => {
                        closed.store(true, Ordering::SeqCst);
                        return;
                    }
                }
            }
        }));
    }

    pub fn disconnect(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(mut pty) = self.pty.take() {
            let _ = pty.child.kill();
            let _ = pty.child.wait();
        }
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
        self.out = None;
        self.connected = false;
    }

    /// Raw bytes straight to the PTY (binary frame). Offline demo mode echoes
    /// locally so direct typing is visible without a backend.
    pub fn send_input(&mut self, data: &str) {
        if let Some(pty) = &mut self.pty {
            let _ = pty.writer.write_all(data.as_bytes());
            let _ = pty.writer.flush();
        } else {
            self.feed(&data.replace('\r', "\r\n"));
        }
    }

    /// Debounced resize: scrollbar appearance changes the available width by a
    /// few pixels, and resizing on every such flip makes the shell redraw in a
    /// feedback loop. Apply at most every 150ms, and only real changes.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        if cols as usize == self.size.columns && rows as usize == self.size.screen_lines {
            self.pending_size = None;
            return;
        }
        self.pending_size = Some((cols, rows));
        self.apply_pending_resize();
    }

    fn apply_pending_resize(&mut self) {
        let Some((cols, rows)) = self.pending_size else {
            return;
        };
        if let Some(last) = self.last_resize {
            if last.elapsed() < Duration::from_millis(150) {
                return;
            }
        }
        self.pending_size = None;
        self.last_resize = Some(Instant::now());
        let size = TermSize::new(cols as usize, rows as usize);
        self.size = TermSize::new(size.columns, size.screen_lines);
        self.term.lock().resize(size);
        if let Some(pty) = &self.pty {
            let _ = pty.master.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
        }
    }

    pub fn poll(&mut self) {
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        if let Some(out) = &self.out {
            while let Ok(bytes) = out.try_recv() {
                chunks.push(bytes);
            }
        }
        if !chunks.is_empty() {
            let mut term = self.term.lock();
            let mut processor = alacritty_terminal::vte::ansi::Processor::<
                alacritty_terminal::vte::ansi::StdSyncHandler,
            >::new();
            for bytes in chunks {
                processor.advance(&mut *term, &bytes);
            }
        }
        self.apply_pending_resize();
        if self.closed.load(Ordering::SeqCst) {
            self.connected = false;
        }
    }

    pub fn feed(&mut self, text: &str) {
        let mut term = self.term.lock();
        let mut processor = alacritty_terminal::vte::ansi::Processor::<
            alacritty_terminal::vte::ansi::StdSyncHandler,
        >::new();
        processor.advance(&mut *term, text.as_bytes());
    }

    pub fn clear(&mut self) {
        self.term.lock().scroll_display(Scroll::Bottom);
        self.term.lock().grid_mut().reset();
    }

    pub fn is_empty(&self) -> bool {
        self.output_text().trim().is_empty()
    }

    /// Whole scrollback as plain text, for copy and find.
    pub fn output_text(&self) -> String {
        self.buffer_lines().join("\n")
    }

    fn buffer_lines(&self) -> Vec<String> {
        let term = self.term.lock();
        let grid = term.grid();
        let mut lines = Vec::new();
        for line in grid.topmost_line().0..=grid.bottommost_line().0 {
            let row = &grid[Line(line)];
            let mut text = String::new();
            for col in 0..grid.columns() {
                let cell = &row[Column(col)];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                text.push(cell.c);
            }
            lines.push(text.trim_end().to_owned());
        }
        lines
    }

    pub fn find_matches(&self, query: &str) -> Vec<usize> {
        if query.is_empty() {
            return Vec::new();
        }
        let needle = query.to_lowercase();
        self.buffer_lines()
            .iter()
            .enumerate()
            .filter(|(_, line)| line.to_lowercase().contains(&needle))
            .map(|(index, _)| index)
            .collect()
    }

    pub fn scroll_to_line(&mut self, line: usize) {
        let term = self.term.lock();
        let grid = term.grid();
        let offset =
            (grid.bottommost_line().0 - grid.topmost_line().0 - line as i32).max(0) as usize;
        let current = term.grid().display_offset();
        drop(term);
        self.term
            .lock()
            .scroll_display(Scroll::Delta(offset as i32 - current as i32));
    }

    pub fn scroll_to_bottom(&mut self) {
        self.term.lock().scroll_display(Scroll::Bottom);
    }

    pub fn at_bottom(&self) -> bool {
        self.term.lock().grid().display_offset() == 0
    }

    /// Escape sequence for a navigation key, honouring application cursor mode.
    pub fn key_seq(&self, key: egui::Key) -> Option<String> {
        let app = self.term.lock().mode().contains(TermMode::APP_CURSOR);
        let seq = match key {
            egui::Key::Enter => "\r".to_owned(),
            egui::Key::Backspace => "\x7f".to_owned(),
            egui::Key::Tab => "\t".to_owned(),
            egui::Key::Escape => "\x1b".to_owned(),
            egui::Key::ArrowUp => if app { "\x1bOA" } else { "\x1b[A" }.to_owned(),
            egui::Key::ArrowDown => if app { "\x1bOB" } else { "\x1b[B" }.to_owned(),
            egui::Key::ArrowRight => if app { "\x1bOC" } else { "\x1b[C" }.to_owned(),
            egui::Key::ArrowLeft => if app { "\x1bOD" } else { "\x1b[D" }.to_owned(),
            egui::Key::Home => "\x1b[H".to_owned(),
            egui::Key::End => "\x1b[F".to_owned(),
            egui::Key::Delete => "\x1b[3~".to_owned(),
            egui::Key::PageUp => "\x1b[5~".to_owned(),
            egui::Key::PageDown => "\x1b[6~".to_owned(),
            egui::Key::Insert => "\x1b[2~".to_owned(),
            _ => return None,
        };
        Some(seq)
    }

    /// Paint the VT grid. Returns the painted rect so the host can focus it.
    pub fn size(&self) -> (usize, usize) {
        (self.size.columns, self.size.screen_lines)
    }

    pub fn has_selection(&self) -> bool {
        self.term
            .lock()
            .selection
            .as_ref()
            .is_some_and(|selection| !selection.is_empty())
    }

    pub fn clear_selection(&mut self) {
        self.term.lock().selection = None;
    }

    /// Selected text, line-wise, trailing blanks trimmed.
    pub fn selection_text(&self) -> String {
        let term = self.term.lock();
        let Some(range) = term.selection.as_ref().and_then(|s| s.to_range(&term)) else {
            return String::new();
        };
        let grid = term.grid();
        let mut lines = Vec::new();
        for line in range.start.line.0..=range.end.line.0 {
            let row = &grid[Line(line)];
            let start = if line == range.start.line.0 {
                range.start.column.0
            } else {
                0
            };
            let end = if line == range.end.line.0 {
                range.end.column.0
            } else {
                grid.columns() - 1
            };
            let mut text = String::new();
            for col in start..=end.min(grid.columns() - 1) {
                let cell = &row[Column(col)];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                text.push(cell.c);
            }
            lines.push(text.trim_end().to_owned());
        }
        lines.join("\n")
    }

    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        focused: bool,
        font: &egui::FontId,
        query: &str,
    ) -> egui::Rect {
        let theme = danmo_ui::theme(ui.ctx());
        let palette = theme.palette;
        let sample =
            ui.painter()
                .layout_no_wrap("M".to_owned(), font.clone(), palette.label_primary);
        let cell_w = sample.size().x.max(1.0);
        let cell_h = sample.size().y.max(1.0);
        let avail = ui.available_size();
        let cols = ((avail.x - 8.0) / cell_w).floor().max(20.0) as usize;
        let rows = ((avail.y - 8.0) / cell_h).floor().max(5.0) as usize;
        self.resize(cols as u16, rows as u16);
        let rect = ui
            .allocate_exact_size(
                egui::vec2(cols as f32 * cell_w + 8.0, rows as f32 * cell_h + 8.0),
                egui::Sense::hover(),
            )
            .0;
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(
            rect,
            egui::CornerRadius::same(theme.radius.card),
            palette.bg_base,
        );
        let origin = rect.min + egui::vec2(4.0, 4.0);

        // Wheel scrolls the scrollback while the pointer is over the grid.
        if ui.rect_contains_pointer(rect) {
            let delta = ui.input(|input| input.smooth_scroll_delta.y);
            if delta.abs() > 0.0 {
                let lines = (delta / cell_h).round() as i32;
                self.term.lock().scroll_display(Scroll::Delta(lines));
            }
        }

        // Mouse drag selects; the selection survives release for copying.
        let pointer = ui.input(|input| {
            (
                input.pointer.press_origin(),
                input.pointer.interact_pos(),
                input.pointer.any_down(),
            )
        });
        if let (Some(origin_press), Some(pos), true) = pointer {
            if rect.contains(origin_press) && rect.contains(pos) {
                let to_point = |pos: egui::Pos2| {
                    let col = (((pos.x - origin.x) / cell_w).floor() as usize)
                        .min(cols.saturating_sub(1));
                    let display_line =
                        (((pos.y - origin.y) / cell_h).floor() as i32).clamp(0, rows as i32 - 1);
                    let offset = self.term.lock().grid().display_offset() as i32;
                    let side = if (pos.x - origin.x) % cell_w < cell_w / 2.0 {
                        Side::Left
                    } else {
                        Side::Right
                    };
                    (Point::new(Line(display_line - offset), Column(col)), side)
                };
                let (point, side) = to_point(pos);
                let mut term = self.term.lock();
                let offset_now = term.grid().display_offset();
                match &mut term.selection {
                    Some(selection) if offset_now == 0 => {
                        selection.update(point, side);
                    }
                    _ => term.selection = Some(Selection::new(SelectionType::Simple, point, side)),
                }
            }
        }

        let display_offset = self.term.lock().grid().display_offset() as i32;
        let topmost = self.term.lock().grid().topmost_line().0;
        let mut highlights: Vec<(i32, Vec<(usize, usize)>)> = Vec::new();
        if !query.is_empty() {
            let needle: Vec<char> = query.to_lowercase().chars().collect();
            let lines = self.buffer_lines();
            for display_line in 0..rows as i32 {
                let index = (display_line - display_offset - topmost) as usize;
                let Some(text) = lines.get(index) else {
                    continue;
                };
                let chars: Vec<char> = text.to_lowercase().chars().collect();
                if chars.len() < needle.len() {
                    continue;
                }
                let mut ranges = Vec::new();
                for start in 0..=chars.len() - needle.len() {
                    if chars[start..start + needle.len()] == needle[..] {
                        ranges.push((start, start + needle.len()));
                    }
                }
                if !ranges.is_empty() {
                    highlights.push((display_line, ranges));
                }
            }
        }

        let term = self.term.lock();
        let content = term.renderable_content();
        let selection = content.selection;
        let mut jobs: Vec<(i32, egui::text::LayoutJob)> = Vec::new();
        let mut backgrounds: Vec<(egui::Rect, egui::Color32)> = Vec::new();
        let mut current_line = i32::MIN;
        for indexed in content.display_iter {
            let cell = indexed.cell;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            // Scrollback lines carry negative grid lines; map to display rows.
            let line = indexed.point.line.0 + display_offset;
            if line != current_line {
                current_line = line;
                jobs.push((line, egui::text::LayoutJob::default()));
            }
            let job = &mut jobs.last_mut().unwrap().1;
            let (mut fg, mut bg) = (ansi_color(cell.fg, &theme), ansi_color(cell.bg, &theme));
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            let hidden = cell.flags.contains(Flags::HIDDEN);
            let column = indexed.point.column.0;
            let in_selection = selection.as_ref().is_some_and(|range| {
                indexed.point.line.0 >= range.start.line.0
                    && indexed.point.line.0 <= range.end.line.0
                    && (indexed.point.line.0 != range.start.line.0
                        || column >= range.start.column.0)
                    && (indexed.point.line.0 != range.end.line.0 || column <= range.end.column.0)
            });
            let in_highlight = highlights.iter().any(|(line, ranges)| {
                *line == indexed.point.line.0
                    && ranges
                        .iter()
                        .any(|(start, end)| column >= *start && column < *end)
            });
            if in_selection {
                bg = palette.accent_tint_strong;
            } else if in_highlight {
                bg = palette.accent_tint;
            }
            if bg != palette.bg_base && !hidden {
                let x = origin.x + indexed.point.column.0 as f32 * cell_w;
                let y = origin.y + line as f32 * cell_h;
                let width = if cell.flags.contains(Flags::WIDE_CHAR) {
                    cell_w * 2.0
                } else {
                    cell_w
                };
                backgrounds.push((
                    egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, cell_h)),
                    bg,
                ));
            }
            if hidden || cell.c == ' ' && bg == palette.bg_base {
                // keep advance without painting glyphs
                job.append(
                    " ",
                    0.0,
                    egui::TextFormat {
                        font_id: font.clone(),
                        color: egui::Color32::TRANSPARENT,
                        ..Default::default()
                    },
                );
                continue;
            }
            job.append(
                &cell.c.to_string(),
                0.0,
                egui::TextFormat {
                    font_id: font.clone(),
                    color: fg,
                    ..Default::default()
                },
            );
        }
        for (rect, color) in backgrounds {
            painter.rect_filled(rect, 0.0, color);
        }
        for (line, job) in jobs {
            if job.text.is_empty() {
                continue;
            }
            let y = origin.y + line as f32 * cell_h;
            let text = job.text.clone();
            let galley = painter.layout_job(job);
            painter.galley(egui::pos2(origin.x, y), galley, palette.label_primary);
            let line_rect = egui::Rect::from_min_size(
                egui::pos2(origin.x, y),
                egui::vec2(cols as f32 * cell_w, cell_h),
            );
            ui.interact(
                line_rect,
                ui.scope_id().with(("term-line", line)),
                egui::Sense::hover(),
            )
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text.clone()));
        }
        let cursor = content.cursor;
        let show_cursor = term.mode().contains(TermMode::SHOW_CURSOR);
        let cursor_row = cursor.point.line.0 + display_offset;
        if focused && show_cursor && cursor_row >= 0 && cursor_row < rows as i32 {
            let x = origin.x + cursor.point.column.0 as f32 * cell_w;
            let y = origin.y + cursor_row as f32 * cell_h;
            let color = palette.label_primary;
            match cursor.shape {
                CursorShape::Underline => {
                    painter.rect_filled(
                        egui::Rect::from_min_size(
                            egui::pos2(x, y + cell_h - 2.0),
                            egui::vec2(cell_w, 2.0),
                        ),
                        0.0,
                        color,
                    );
                }
                CursorShape::Beam => {
                    painter.rect_filled(
                        egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(2.0, cell_h)),
                        0.0,
                        color,
                    );
                }
                _ => {
                    let block =
                        egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(cell_w, cell_h));
                    painter.rect_filled(block, 0.0, color);
                    let grid = term.grid();
                    let cell = if cursor.point.line.0 >= grid.topmost_line().0
                        && cursor.point.line.0 <= grid.bottommost_line().0
                        && cursor.point.column.0 < grid.columns()
                    {
                        grid[cursor.point].c
                    } else {
                        ' '
                    };
                    if cell != ' ' {
                        let galley =
                            painter.layout_no_wrap(cell.to_string(), font.clone(), palette.bg_base);
                        painter.galley(
                            egui::pos2(x, y + (cell_h - galley.size().y) / 2.0),
                            galley,
                            palette.bg_base,
                        );
                    }
                }
            }
        }
        rect
    }
}

/// ANSI colour to palette: named colours use semantic tokens, indexed colours
/// use the xterm 256 cube, truecolor passes through.
fn ansi_color(color: Color, theme: &danmo_ui::Theme) -> egui::Color32 {
    let palette = &theme.palette;
    match color {
        Color::Spec(Rgb { r, g, b }) => egui::Color32::from_rgb(r, g, b),
        Color::Indexed(index) => indexed_color(index, theme),
        Color::Named(named) => match named {
            NamedColor::Black | NamedColor::BrightBlack => palette.label_tertiary,
            NamedColor::Red | NamedColor::BrightRed => palette.danger,
            NamedColor::Green | NamedColor::BrightGreen => palette.success,
            NamedColor::Yellow | NamedColor::BrightYellow => palette.warning,
            NamedColor::Blue | NamedColor::BrightBlue => palette.accent,
            NamedColor::Magenta | NamedColor::BrightMagenta => palette.accent,
            NamedColor::Cyan | NamedColor::BrightCyan => palette.accent,
            NamedColor::White | NamedColor::BrightWhite => palette.label_primary,
            NamedColor::Foreground | NamedColor::BrightForeground => palette.label_primary,
            NamedColor::Background => palette.bg_base,
            _ => palette.label_secondary,
        },
    }
}

fn indexed_color(index: u8, theme: &danmo_ui::Theme) -> egui::Color32 {
    match index {
        0..=15 => ansi_color(
            Color::Named(match index {
                0 => NamedColor::Black,
                1 => NamedColor::Red,
                2 => NamedColor::Green,
                3 => NamedColor::Yellow,
                4 => NamedColor::Blue,
                5 => NamedColor::Magenta,
                6 => NamedColor::Cyan,
                7 => NamedColor::White,
                8 => NamedColor::BrightBlack,
                9 => NamedColor::BrightRed,
                10 => NamedColor::BrightGreen,
                11 => NamedColor::BrightYellow,
                12 => NamedColor::BrightBlue,
                13 => NamedColor::BrightMagenta,
                14 => NamedColor::BrightCyan,
                _ => NamedColor::BrightWhite,
            }),
            theme,
        ),
        16..=231 => {
            let cube = index - 16;
            let level = |value: u8| if value == 0 { 0 } else { 55 + value * 40 };
            egui::Color32::from_rgb(level(cube / 36), level((cube / 6) % 6), level(cube % 6))
        }
        _ => {
            let gray = 8 + (index - 232) * 10;
            egui::Color32::from_rgb(gray, gray, gray)
        }
    }
}
