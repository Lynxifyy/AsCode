//! The terminal pane: one pty plus the VT screen that renders it.
//!
//! The pane owns both halves so the rest of the workbench only has to call
//! [`show`], which polls the pty, resizes it to the space it was given, paints
//! the grid and forwards keystrokes.

use std::path::Path;

use ascode_terminal::{char_width, Color, CursorStyle, Grid, PtySize, Session, Terminal};
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Ui, Vec2};

use crate::chrome::Colors;

/// One terminal tab.
pub struct Pane {
    /// Name shown in the tab strip when the shell has not set a title.
    pub name: String,
    pub term: Terminal,
    session: Option<Session>,
    /// Size last sent to the pty, so it is only resized when it changes.
    size: (usize, usize),
    dead: bool,
}

impl Pane {
    /// Spawn `$SHELL` (or `/bin/sh`) in `cwd`.
    pub fn spawn(cwd: &Path, name: impl Into<String>) -> Pane {
        let size = PtySize { rows: 24, cols: 80 };
        let mut term = Terminal::new(80, 24);
        let session = match Session::spawn(None, size, Some(&cwd.to_string_lossy())) {
            Ok(session) => Some(session),
            Err(error) => {
                term.feed(format!("terminal failed: {error}\r\n").as_bytes());
                None
            }
        };
        Pane {
            name: name.into(),
            term,
            session,
            size: (80, 24),
            dead: false,
        }
    }

    /// Tab label: the shell's own title when it sets one.
    pub fn label(&self) -> String {
        let title = self.term.title().trim();
        if title.is_empty() {
            self.name.clone()
        } else {
            title.to_string()
        }
    }

    pub fn is_dead(&self) -> bool {
        self.session.is_none()
    }

    /// Drain the pty into the screen and answer anything the application asked.
    pub fn poll(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        for _ in 0..64 {
            match session.read_available() {
                Ok(bytes) if bytes.is_empty() => break,
                Ok(bytes) => self.term.feed(&bytes),
                Err(_) => {
                    self.dead = true;
                    break;
                }
            }
        }
        let responses = self.term.take_responses();
        if !responses.is_empty() {
            let _ = session.write(&responses);
        }
        if self.dead {
            self.term.feed(b"\r\n[process exited]\r\n");
            self.session = None;
        }
    }

    /// Send keystrokes to the shell.
    pub fn write(&mut self, bytes: &[u8]) {
        if let Some(session) = self.session.as_mut() {
            let _ = session.write(bytes);
        }
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        if (cols, rows) == self.size {
            return;
        }
        self.size = (cols, rows);
        self.term.resize(cols, rows);
        if let Some(session) = self.session.as_mut() {
            let _ = session.resize(PtySize {
                rows: rows.min(u16::MAX as usize) as u16,
                cols: cols.min(u16::MAX as usize) as u16,
            });
        }
    }

    pub fn kill(&mut self) {
        if let Some(session) = self.session.as_mut() {
            session.kill();
        }
        self.session = None;
    }
}

/// Where a click landed, in grid cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellHit {
    pub row: usize,
    pub col: usize,
}

/// Translate a point inside the grid into a cell.
pub fn cell_at(rect: Rect, origin: Pos2, cell: Vec2, point: Pos2) -> Option<CellHit> {
    if !rect.contains(point) || cell.x <= 0.0 || cell.y <= 0.0 {
        return None;
    }
    let col = ((point.x - origin.x) / cell.x).floor();
    let row = ((point.y - origin.y) / cell.y).floor();
    if col < 0.0 || row < 0.0 {
        return None;
    }
    Some(CellHit {
        row: row as usize,
        col: col as usize,
    })
}

/// Everything one frame of the terminal pane needs from the workbench.
pub struct TerminalView<'a> {
    pub panes: &'a mut Vec<Pane>,
    pub active: &'a mut usize,
    pub focus: &'a mut bool,
    /// Text field buffer; it exists only so Android raises the soft keyboard.
    pub input: &'a mut String,
    pub cwd: &'a Path,
    pub colors: &'a Colors,
    pub font_size: f32,
}

/// Draw the terminal: tab strip, grid, and the hidden field that owns the
/// keyboard.
pub fn show(ui: &mut Ui, view: &mut TerminalView<'_>) {
    let colors = *view.colors;
    if view.panes.is_empty() {
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new("No terminal is open. Press + to start a shell.")
                .size(12.0)
                .color(colors.muted),
        );
        return;
    }
    *view.active = (*view.active).min(view.panes.len() - 1);

    let mut select: Option<usize> = None;
    let mut close: Option<usize> = None;
    let mut add = false;
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        for (index, pane) in view.panes.iter().enumerate() {
            let label = pane.label();
            let text = if pane.is_dead() {
                egui::RichText::new(format!("{label} (exited)"))
                    .size(11.5)
                    .color(colors.muted)
            } else {
                egui::RichText::new(label).size(11.5)
            };
            if ui.selectable_label(index == *view.active, text).clicked() {
                select = Some(index);
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(6.0);
            if ui
                .small_button("×")
                .on_hover_text("Close terminal")
                .clicked()
            {
                close = Some(*view.active);
            }
            if ui.small_button("+").on_hover_text("New terminal").clicked() {
                add = true;
            }
        });
    });
    if let Some(index) = select {
        *view.active = index;
        *view.focus = true;
    }
    if add {
        let name = format!("Terminal {}", view.panes.len() + 1);
        view.panes.push(Pane::spawn(view.cwd, name));
        *view.active = view.panes.len() - 1;
        *view.focus = true;
    }
    if let Some(index) = close {
        if index < view.panes.len() {
            let mut pane = view.panes.remove(index);
            pane.kill();
        }
        *view.active = (*view.active).min(view.panes.len().saturating_sub(1));
        return;
    }

    let pane = &mut view.panes[*view.active];
    pane.poll();

    let font = FontId::monospace(view.font_size);
    let cell_w = ui.fonts_mut(|fonts| fonts.glyph_width(&font, 'M')).max(4.0);
    let cell_h = ui.fonts_mut(|fonts| fonts.row_height(&font)).max(8.0);
    let available = ui.available_size();
    let cols = (((available.x - 2.0) / cell_w).floor() as usize).max(10);
    let rows = (((available.y - 2.0) / cell_h).floor() as usize).max(3);
    pane.resize(cols, rows);

    let size = Vec2::new(cols as f32 * cell_w, rows as f32 * cell_h);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, colors.editor);

    let origin = rect.left_top();
    let snapshot = pane.term.snapshot();
    for (row_index, row) in snapshot.iter().enumerate() {
        let y = origin.y + row_index as f32 * cell_h;
        for run in Grid::runs(row) {
            let x = origin.x + run.col as f32 * cell_w;
            let (fg, bg) = resolve(&run.pen, &colors);
            if bg != colors.editor {
                let width: usize = run.text.chars().map(char_width).sum();
                painter.rect_filled(
                    Rect::from_min_size(Pos2::new(x, y), Vec2::new(width as f32 * cell_w, cell_h)),
                    0.0,
                    bg,
                );
            }
            painter.text(
                Pos2::new(x, y),
                Align2::LEFT_TOP,
                &run.text,
                font.clone(),
                fg,
            );
        }
    }

    // A click outside the grid hands the keyboard back to the editor; while
    // focused the hidden field is re-focused every frame, so this has to run
    // before that.
    if ui.input(|input| input.pointer.any_click()) && !response.hovered() {
        *view.focus = false;
    }
    if response.clicked() {
        *view.focus = true;
    }
    if pane.term.grid().modes().mouse_reporting {
        let point = response.interact_pointer_pos();
        if let Some(point) = point {
            if let Some(hit) = cell_at(rect, origin, Vec2::new(cell_w, cell_h), point) {
                let button = if response.clicked() { 0 } else { 32 };
                let report = format!("\x1b[<{};{};{}M", button, hit.col + 1, hit.row + 1);
                pane.write(report.as_bytes());
            }
        }
        if response.drag_stopped() {
            if let Some(hit) = cell_at(
                rect,
                origin,
                Vec2::new(cell_w, cell_h),
                response.interact_pointer_pos().unwrap_or(origin),
            ) {
                let report = format!("\x1b[<0;{};{}m", hit.col + 1, hit.row + 1);
                pane.write(report.as_bytes());
            }
        }
    }
    if response.hovered() {
        let scroll = ui.input(|input| input.smooth_scroll_delta.y);
        if scroll > 1.0 {
            pane.term.scroll_view_up(3);
        } else if scroll < -1.0 {
            pane.term.scroll_view_down(3);
        }
    }

    if *view.focus && pane.term.scroll_offset() == 0 && pane.term.grid().modes().cursor_visible {
        let cursor = pane.term.grid().cursor();
        let x = origin.x + cursor.col as f32 * cell_w;
        let y = origin.y + cursor.row as f32 * cell_h;
        let color = colors.accent.gamma_multiply(0.45);
        match pane.term.grid().cursor_style() {
            CursorStyle::Block => painter.rect_filled(
                Rect::from_min_size(Pos2::new(x, y), Vec2::new(cell_w, cell_h)),
                2.0,
                color,
            ),
            CursorStyle::Underline => painter.rect_filled(
                Rect::from_min_size(Pos2::new(x, y + cell_h - 2.0), Vec2::new(cell_w, 2.0)),
                0.0,
                color,
            ),
            CursorStyle::Bar => painter.rect_filled(
                Rect::from_min_size(Pos2::new(x, y), Vec2::new(2.0, cell_h)),
                0.0,
                color,
            ),
        };
    }

    if pane.term.scroll_offset() > 0 {
        let text = format!("{} lines back", pane.term.scroll_offset());
        painter.text(
            rect.right_bottom() - Vec2::new(8.0, 6.0),
            Align2::RIGHT_BOTTOM,
            text,
            FontId::proportional(11.0),
            colors.muted,
        );
    }

    // Keyboard: text and paste are taken from the queue here so the hidden
    // field below never mangles them, and control keys are translated to the
    // sequences a shell expects.
    if *view.focus {
        let (text, pastes) = ui.input_mut(|input| {
            let mut text = String::new();
            let mut pastes: Vec<String> = Vec::new();
            input.events.retain(|event| match event {
                egui::Event::Text(chunk) => {
                    text.push_str(chunk);
                    false
                }
                egui::Event::Paste(chunk) => {
                    pastes.push(chunk.clone());
                    false
                }
                _ => true,
            });
            (text, pastes)
        });
        let mut bytes: Vec<u8> = Vec::new();
        bytes.extend_from_slice(text.as_bytes());
        let bracketed = pane.term.grid().modes().bracketed_paste;
        for paste in pastes {
            if bracketed {
                bytes.extend_from_slice(b"\x1b[200~");
                bytes.extend_from_slice(paste.as_bytes());
                bytes.extend_from_slice(b"\x1b[201~");
            } else {
                bytes.extend_from_slice(paste.as_bytes());
            }
        }
        let cursor_keys = pane.term.grid().modes().cursor_keys;
        let keys = ui.input(|input| key_sequences(input, cursor_keys));
        bytes.extend_from_slice(&keys);
        if !bytes.is_empty() {
            pane.write(&bytes);
            // Typing while scrolled back returns to the live screen.
            pane.term.scroll_to_bottom();
        }
        view.input.clear();
        ui.memory_mut(|memory| memory.request_focus(field_id()));
        ui.add_sized(
            [1.0, 1.0],
            egui::TextEdit::singleline(view.input)
                .id(field_id())
                .frame(false)
                .desired_width(1.0),
        );
    }
}

fn field_id() -> egui::Id {
    egui::Id::new("terminal-keyboard")
}

/// Keys that do not produce text: the sequences a terminal sends for them.
pub fn key_sequences(input: &egui::InputState, cursor_keys: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    for event in &input.events {
        let egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            continue;
        };
        // Ctrl chords become control bytes; Ctrl+Shift is left to the
        // workbench (copy, paste, palette).
        if modifiers.ctrl && !modifiers.shift && !modifiers.alt {
            if let Some(byte) = control_byte(*key) {
                bytes.push(byte);
                continue;
            }
        }
        if modifiers.ctrl || modifiers.alt {
            continue;
        }
        let arrow = |final_byte: u8| -> Vec<u8> {
            if cursor_keys {
                vec![0x1b, b'O', final_byte]
            } else {
                vec![0x1b, b'[', final_byte]
            }
        };
        match key {
            egui::Key::Enter => bytes.push(b'\r'),
            egui::Key::Tab => bytes.push(b'\t'),
            egui::Key::Backspace => bytes.push(0x7f),
            egui::Key::Escape => bytes.push(0x1b),
            egui::Key::ArrowUp => bytes.extend(arrow(b'A')),
            egui::Key::ArrowDown => bytes.extend(arrow(b'B')),
            egui::Key::ArrowRight => bytes.extend(arrow(b'C')),
            egui::Key::ArrowLeft => bytes.extend(arrow(b'D')),
            egui::Key::Home => bytes.extend_from_slice(b"\x1b[H"),
            egui::Key::End => bytes.extend_from_slice(b"\x1b[F"),
            egui::Key::PageUp => bytes.extend_from_slice(b"\x1b[5~"),
            egui::Key::PageDown => bytes.extend_from_slice(b"\x1b[6~"),
            egui::Key::Delete => bytes.extend_from_slice(b"\x1b[3~"),
            egui::Key::Insert => bytes.extend_from_slice(b"\x1b[2~"),
            _ => {}
        }
    }
    bytes
}

fn control_byte(key: egui::Key) -> Option<u8> {
    let byte = match key {
        egui::Key::A => 0x01,
        egui::Key::B => 0x02,
        egui::Key::C => 0x03,
        egui::Key::D => 0x04,
        egui::Key::E => 0x05,
        egui::Key::F => 0x06,
        egui::Key::G => 0x07,
        egui::Key::H => 0x08,
        egui::Key::I => 0x09,
        egui::Key::J => 0x0a,
        egui::Key::K => 0x0b,
        egui::Key::L => 0x0c,
        egui::Key::M => 0x0d,
        egui::Key::N => 0x0e,
        egui::Key::O => 0x0f,
        egui::Key::P => 0x10,
        egui::Key::Q => 0x11,
        egui::Key::R => 0x12,
        egui::Key::S => 0x13,
        egui::Key::T => 0x14,
        egui::Key::U => 0x15,
        egui::Key::V => 0x16,
        egui::Key::W => 0x17,
        egui::Key::X => 0x18,
        egui::Key::Y => 0x19,
        egui::Key::Z => 0x1a,
        egui::Key::Space => 0x00,
        egui::Key::OpenBracket => 0x1b,
        egui::Key::Backslash => 0x1c,
        egui::Key::CloseBracket => 0x1d,
        _ => return None,
    };
    Some(byte)
}

/// Resolve a pen to colours, applying reverse and dim.
fn resolve(pen: &ascode_terminal::Pen, colors: &Colors) -> (Color32, Color32) {
    let mut fg = color_of(pen.fg, colors.text);
    let mut bg = color_of(pen.bg, colors.editor);
    if pen.attrs.reverse {
        std::mem::swap(&mut fg, &mut bg);
    }
    if pen.attrs.bold {
        fg = brighten(fg);
    }
    if pen.attrs.dim {
        fg = fg.gamma_multiply(0.6);
    }
    if pen.attrs.hidden {
        fg = bg;
    }
    (fg, bg)
}

fn color_of(color: Color, default: Color32) -> Color32 {
    match color {
        Color::Default => default,
        Color::Indexed(index) => {
            let (r, g, b) = Color::palette(index);
            Color32::from_rgb(r, g, b)
        }
        Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    }
}

fn brighten(color: Color32) -> Color32 {
    let lift = |value: u8| value.saturating_add(40);
    Color32::from_rgb(lift(color.r()), lift(color.g()), lift(color.b()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: egui::Key, modifiers: egui::Modifiers) -> egui::InputState {
        let mut input = egui::InputState::default();
        input.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
        input
    }

    #[test]
    fn arrows_follow_the_cursor_key_mode() {
        let input = press(egui::Key::ArrowUp, egui::Modifiers::NONE);
        assert_eq!(key_sequences(&input, false), b"\x1b[A");
        assert_eq!(key_sequences(&input, true), b"\x1bOA");
    }

    #[test]
    fn enter_backspace_and_tab_map_to_their_control_bytes() {
        assert_eq!(
            key_sequences(&press(egui::Key::Enter, egui::Modifiers::NONE), false),
            b"\r"
        );
        assert_eq!(
            key_sequences(&press(egui::Key::Backspace, egui::Modifiers::NONE), false),
            b"\x7f"
        );
        assert_eq!(
            key_sequences(&press(egui::Key::Tab, egui::Modifiers::NONE), false),
            b"\t"
        );
    }

    #[test]
    fn ctrl_letters_become_control_bytes() {
        assert_eq!(
            key_sequences(&press(egui::Key::C, egui::Modifiers::CTRL), false),
            b"\x03"
        );
        assert_eq!(
            key_sequences(&press(egui::Key::D, egui::Modifiers::CTRL), false),
            b"\x04"
        );
    }

    #[test]
    fn ctrl_shift_chords_are_left_for_the_workbench() {
        let modifiers = egui::Modifiers::CTRL | egui::Modifiers::SHIFT;
        assert!(key_sequences(&press(egui::Key::C, modifiers), false).is_empty());
    }

    #[test]
    fn navigation_keys_use_the_xterm_sequences() {
        assert_eq!(
            key_sequences(&press(egui::Key::Delete, egui::Modifiers::NONE), false),
            b"\x1b[3~"
        );
        assert_eq!(
            key_sequences(&press(egui::Key::Home, egui::Modifiers::NONE), false),
            b"\x1b[H"
        );
    }

    #[test]
    fn a_point_maps_to_the_cell_under_it() {
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(80.0, 40.0));
        let cell = Vec2::new(8.0, 20.0);
        let hit = cell_at(rect, rect.min, cell, Pos2::new(10.0 + 17.0, 20.0 + 21.0)).unwrap();
        assert_eq!(hit, CellHit { row: 1, col: 2 });
        assert!(cell_at(rect, rect.min, cell, Pos2::new(0.0, 0.0)).is_none());
    }
}
