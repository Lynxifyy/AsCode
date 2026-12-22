//! The AsCode workbench: one egui application shared by the desktop binary
//! and the Android activity. The UI is a thin layer over the platform-neutral
//! crates (`ascode-text`, `ascode-syntax`, `ascode-workspace`, ...), which is
//! what keeps both targets at feature parity.

mod accounts;
mod ai;
mod chrome;
mod clipboard;
mod completion;
mod editing;
mod extensions;
mod icons;
mod lsp;
mod merge;
mod presence;
mod projects;
mod run;
mod scm;
mod settings_view;
mod splash;
mod terminal_pane;
mod testing;
mod walkthrough;
mod wizard;

pub(crate) use chrome::Colors;

use std::path::{Path, PathBuf};

use ascode_commands::{default_commands, Command, Registry};
use ascode_config::Settings;
use ascode_keymap::{ContextMap, KeyChord, Keymap, Resolution, Resolver};
use ascode_scm::{ChangeKind, LineChange, LineDecoration};
use ascode_syntax::{Highlighter, Theme, TokenKind, TokenizedLine};
use ascode_text::{ops, CursorSet, Position, Range, Selection, TextBuffer};
use ascode_ui::{layout, Metrics, Rect, Tab, Tabs, WorkbenchVisibility};
use ascode_workspace::{file_tree, search, DocumentStore, SearchOptions, TreeEntry, TreeOptions};
use eframe::egui;
use egui::text::LayoutJob;
use egui::{Color32, FontId, TextFormat};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelTab {
    Problems,
    Output,
    Terminal,
}

/// The suggestion popup: the rows and which one the arrow keys are on.
struct CompletionState {
    items: Vec<completion::Item>,
    selected: usize,
}

/// The in-file find bar.
#[derive(Default)]
struct FindState {
    open: bool,
    query: String,
    replace: String,
    matches: Vec<usize>,
    current: usize,
    focus: bool,
}

/// A transient message in the bottom-right corner.
struct Toast {
    text: String,
    born: std::time::Instant,
}

struct Palette {
    query: String,
    items: Vec<(String, String)>,
    mode: PaletteMode,
    selected: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaletteMode {
    Commands,
    Files,
    GotoLine,
    Language,
    Symbols,
    WorkspaceSymbols,
    References,
    CodeActions,
    Rename,
    Themes,
}

/// In-app file browser. Android has no OS file dialog and scoped storage
/// blocks arbitrary paths, so navigation happens inside the workspace root.
struct Browser {
    dir: PathBuf,
    entries: Vec<(PathBuf, String, bool)>,
    new_name: String,
    /// Editable copy of `dir`, so a path can be typed on a phone.
    path_edit: String,
    focus_new: bool,
    purpose: BrowserPurpose,
}

/// What the file dialog is for: opening a file, or choosing a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BrowserPurpose {
    OpenFile,
    AddFolder,
    OpenFolder,
    InstallVsix,
}

impl Browser {
    fn open(dir: PathBuf) -> Self {
        Self::with_purpose(dir, BrowserPurpose::OpenFile)
    }

    fn with_purpose(dir: PathBuf, purpose: BrowserPurpose) -> Self {
        let mut browser = Browser {
            path_edit: dir.display().to_string(),
            dir,
            entries: Vec::new(),
            new_name: String::new(),
            focus_new: false,
            purpose,
        };
        browser.refresh();
        browser
    }

    fn navigate(&mut self, dir: PathBuf) {
        self.dir = dir;
        self.path_edit = self.dir.display().to_string();
        self.refresh();
    }

    fn refresh(&mut self) {
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        if let Ok(read) = std::fs::read_dir(&self.dir) {
            for entry in read.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                let path = entry.path();
                if path.is_dir() {
                    dirs.push((path, name, true));
                } else {
                    files.push((path, name, false));
                }
            }
        }
        dirs.sort_by_key(|e| e.1.to_lowercase());
        files.sort_by_key(|e| e.1.to_lowercase());
        self.entries = dirs.into_iter().chain(files).collect();
    }
}

struct OpenDocument {
    path: PathBuf,
    uri: String,
    language: String,
    text: String,
    buffer: TextBuffer,
    highlighter: Highlighter,
    tokens: Vec<TokenizedLine>,
    highlight_job: LayoutJob,
    dirty: bool,
    /// Set once the user picks a language by hand; automatic detection stops
    /// second-guessing them from then on.
    language_explicit: bool,
    /// Buffer version the language server has seen, so a gap in the change
    /// log can be repaired with a full-text sync instead of desyncing it.
    synced_version: u64,
    /// Tabstops of an accepted snippet, as char offsets into `text`. Cleared
    /// when a command edits the buffer or the user leaves snippet mode.
    snippet: Option<SnippetSession>,
    /// Git line decorations for the gutter, zero-based on the new side.
    gutter: Vec<LineDecoration>,
    /// Set when the buffer changed; the refresh waits for a short pause so a
    /// burst of typing does not spawn one `git diff` per keystroke.
    gutter_dirty: bool,
    /// When the buffer last changed, or when the gutter last refreshed.
    gutter_touched: Option<std::time::Instant>,
    /// Merge conflicts in the text, re-scanned whenever the buffer changes.
    conflicts: Vec<ascode_scm::Conflict>,
    /// Blocks the user folded, by source line.
    folds: Vec<ascode_text::fold::Fold>,
    /// Every block that could be folded, recomputed from the text.
    fold_candidates: Vec<ascode_text::fold::Fold>,
    /// What the text widget edits: `text` with folded lines removed.
    display: String,
    /// The display text the widget started the frame with.
    display_clean: String,
    /// The source text `display` was built from.
    display_source: String,
    /// Source char offset for every display char offset, plus the end.
    display_map: Vec<usize>,
    /// Source line shown on each display row.
    line_of_row: Vec<u32>,
    /// Display row for each source line; `None` when a fold hides it.
    row_of_line: Vec<Option<u32>>,
}

/// Where a snippet can still send the caret.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SnippetSession {
    stops: Vec<(usize, usize)>,
    index: usize,
}

/// Outcome of comparing a document with its file on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reload {
    Reloaded,
    Unchanged,
    Conflicted,
    Missing,
}

impl OpenDocument {
    fn new(path: &Path, text: &str) -> Self {
        let uri = ascode_platform::path_to_uri(path);
        let detection = ascode_syntax::detect(Some(&path.to_string_lossy()), text);
        let mut doc = OpenDocument {
            path: path.to_path_buf(),
            uri,
            language: detection.id.as_str().to_string(),
            text: text.to_string(),
            buffer: TextBuffer::new(text),
            highlighter: Highlighter::new(ascode_syntax::language_for_id(detection.id)),
            tokens: Vec::new(),
            highlight_job: LayoutJob::default(),
            dirty: false,
            language_explicit: false,
            synced_version: 1,
            snippet: None,
            gutter: Vec::new(),
            gutter_dirty: true,
            gutter_touched: None,
            conflicts: Vec::new(),
            folds: Vec::new(),
            fold_candidates: Vec::new(),
            display: String::new(),
            display_clean: String::new(),
            display_source: String::new(),
            display_map: Vec::new(),
            line_of_row: Vec::new(),
            row_of_line: Vec::new(),
        };
        doc.rehighlight();
        doc.refresh_conflicts();
        doc.refresh_folds(4);
        doc.rebuild_display();
        doc
    }

    /// Recompute the foldable blocks and keep the user's folds inside the
    /// text. Indentation folding uses the editor's tab width.
    fn refresh_folds(&mut self, tab_width: usize) {
        let lines: Vec<&str> = self.text.split('\n').collect();
        self.fold_candidates = ascode_text::fold::candidates(&lines, tab_width);
        let last = lines.len().saturating_sub(1) as u32;
        self.folds.retain(|fold| fold.start < last);
        for fold in &mut self.folds {
            fold.end = fold.end.min(last);
        }
        self.folds.sort_by_key(|fold| fold.start);
        self.folds.dedup();
    }

    /// Build the text the widget edits and the maps between it and the source.
    fn rebuild_display(&mut self) {
        let lines: Vec<&str> = self.text.split('\n').collect();
        let mut display = String::with_capacity(self.text.len());
        let mut map = Vec::with_capacity(self.text.chars().count() + 1);
        let mut line_of_row = Vec::new();
        let mut row_of_line = vec![None; lines.len()];
        let mut source = 0usize;
        for (index, line) in lines.iter().enumerate() {
            let hidden = ascode_text::fold::hidden(&self.folds, index as u32);
            if !hidden {
                row_of_line[index] = Some(line_of_row.len() as u32);
                line_of_row.push(index as u32);
            }
            for ch in line.chars() {
                if !hidden {
                    display.push(ch);
                    map.push(source);
                }
                source += 1;
            }
            if index + 1 < lines.len() {
                if !hidden {
                    display.push('\n');
                    map.push(source);
                }
                source += 1;
            }
        }
        map.push(source);
        self.display = display;
        self.display_map = map;
        self.line_of_row = line_of_row;
        self.row_of_line = row_of_line;
        self.display_clean = self.display.clone();
        self.display_source = self.text.clone();
    }

    /// Keep the display in step with a wholesale replacement of `text`.
    fn ensure_display(&mut self) {
        if self.text != self.display_source {
            self.rebuild_display();
        }
    }

    /// Re-scan for conflict markers. The cheap `contains` keeps the scan off
    /// every keystroke in the common case of a file with no conflicts.
    fn refresh_conflicts(&mut self) {
        self.conflicts = if self.text.contains("<<<<<<<") {
            ascode_scm::conflicts(&self.text)
        } else {
            Vec::new()
        };
    }

    /// Switch the lexer for this buffer. Used by the status bar picker and by
    /// content detection.
    fn apply_language(&mut self, id: ascode_syntax::LanguageId) {
        if id.as_str() == self.language {
            return;
        }
        self.language = id.as_str().to_string();
        self.highlighter = Highlighter::new(ascode_syntax::language_for_id(id));
        self.rehighlight();
    }

    fn title(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.path.display().to_string())
    }

    fn rehighlight(&mut self) {
        let lines: Vec<String> = self.text.split('\n').map(|l| l.to_string()).collect();
        self.tokens = self.highlighter.tokenize_all(&lines, 0);
    }

    fn rebuild_job(&mut self, theme: &Theme, font_size: f32, wrap: f32) {
        let mut job = LayoutJob::default();
        let font = FontId::monospace(font_size);
        let plain = parse_color(&theme.style(TokenKind::Plain).color);
        let last_token = self.tokens.len().saturating_sub(1);
        for (index, line) in self.tokens.iter().enumerate() {
            if ascode_text::fold::hidden(&self.folds, index as u32) {
                continue;
            }
            for token in &line.tokens {
                let style = theme.style(token.kind);
                job.append(
                    &token.text,
                    0.0,
                    TextFormat {
                        font_id: font.clone(),
                        color: parse_color(&style.color).unwrap_or(plain.unwrap_or(Color32::WHITE)),
                        italics: style.italic,
                        ..Default::default()
                    },
                );
            }
            if index < last_token {
                job.append(
                    "\n",
                    0.0,
                    TextFormat {
                        font_id: font.clone(),
                        color: plain.unwrap_or(Color32::WHITE),
                        ..Default::default()
                    },
                );
            }
        }
        job.wrap.max_width = wrap;
        self.highlight_job = job;
    }

    /// Apply what the widget did to the display string, or a command's
    /// wholesale replacement of the source text, whichever happened.
    fn sync_from_editor(&mut self) {
        if self.display != self.display_clean {
            self.sync_display_edit();
        } else if self.text != self.display_source {
            self.sync_text_replacement();
        }
    }

    /// Translate the widget's edit from display offsets to source offsets and
    /// replay it into the buffer, so one keystroke is one undo step.
    fn sync_display_edit(&mut self) {
        let old: Vec<char> = self.display_clean.chars().collect();
        let new: Vec<char> = self.display.chars().collect();
        let mut prefix = 0;
        while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
            prefix += 1;
        }
        let mut suffix = 0;
        while suffix < old.len().saturating_sub(prefix)
            && suffix < new.len().saturating_sub(prefix)
            && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
        {
            suffix += 1;
        }
        let start = source_of(&self.display_map, prefix);
        let old_end = source_of(&self.display_map, old.len() - suffix);
        let replacement: String = new[prefix..new.len() - suffix].iter().collect();
        if let Some(session) = self.snippet.as_mut() {
            let new_end = start + replacement.chars().count();
            let map = |pos: usize| -> usize {
                if pos <= start {
                    pos
                } else if pos >= old_end {
                    pos - old_end + new_end
                } else {
                    new_end
                }
            };
            for (field_start, field_end) in session.stops.iter_mut() {
                let (moved_start, moved_end) = (map(*field_start), map(*field_end));
                *field_start = moved_start.min(moved_end);
                *field_end = moved_end.max(moved_start);
            }
        }
        let from = self.buffer.position_at(byte_of(&self.text, start));
        let to = self.buffer.position_at(byte_of(&self.text, old_end));
        self.buffer
            .replace_typing(Range::new(from, to), &replacement);
        self.text = self.buffer.text();
        self.dirty = true;
        self.rehighlight();
        self.refresh_conflicts();
        self.rebuild_display();
    }

    /// Apply a command's replacement of `text` to the buffer.
    fn sync_text_replacement(&mut self) {
        let current = self.buffer.text();
        if current == self.text {
            self.rebuild_display();
            return;
        }
        let old: Vec<char> = current.chars().collect();
        let new: Vec<char> = self.text.chars().collect();
        let mut prefix = 0;
        while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
            prefix += 1;
        }
        let mut suffix = 0;
        while suffix < old.len() - prefix
            && suffix < new.len() - prefix
            && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
        {
            suffix += 1;
        }
        let start_byte: usize = old[..prefix].iter().map(|c| c.len_utf8()).sum();
        let old_end: usize = old[..old.len() - suffix].iter().map(|c| c.len_utf8()).sum();
        let new_end: usize = new[..new.len() - suffix].iter().map(|c| c.len_utf8()).sum();
        let replacement: String = self.text[start_byte..new_end].to_string();
        // Snippet tabstops are char offsets; move them with the edit so Tab
        // keeps reaching the next field after the user types into this one.
        if let Some(session) = self.snippet.as_mut() {
            let old_end_chars = old.len() - suffix;
            let new_end_chars = new.len() - suffix;
            let map = |pos: usize| -> usize {
                if pos <= prefix {
                    pos
                } else if pos >= old_end_chars {
                    pos - old_end_chars + new_end_chars
                } else {
                    new_end_chars
                }
            };
            for (start, end) in session.stops.iter_mut() {
                let (moved_start, moved_end) = (map(*start), map(*end));
                *start = moved_start.min(moved_end);
                *end = moved_end.max(moved_start);
            }
        }
        let start = self.buffer.position_at(start_byte);
        let end = self.buffer.position_at(old_end);
        self.buffer
            .replace_typing(Range::new(start, end), &replacement);
        self.text = self.buffer.text();
        self.dirty = true;
        self.rehighlight();
        self.refresh_conflicts();
        self.rebuild_display();
    }
}

pub(crate) fn parse_color(hex: &str) -> Option<Color32> {
    let hex = hex.trim_start_matches('#');
    if hex.len() < 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color32::from_rgb(r, g, b))
}

/// Git's own gutter colours: green added, blue modified, red deleted.
fn gutter_color(kind: LineChange) -> Color32 {
    match kind {
        LineChange::Added => Color32::from_rgb(0x2E, 0xA0, 0x43),
        LineChange::Modified => Color32::from_rgb(0x1B, 0x6E, 0xC2),
        LineChange::Deleted => Color32::from_rgb(0xC7, 0x4E, 0x4E),
    }
}

/// Draw the change bars in the line-number column.
fn paint_gutter(ui: &egui::Ui, rect: egui::Rect, decorations: &[LineDecoration], font_size: f32) {
    if decorations.is_empty() {
        return;
    }
    let font = FontId::monospace(font_size);
    let line_height = ui.fonts_mut(|fonts| fonts.row_height(&font)).max(8.0);
    let painter = ui.painter();
    let x = rect.right() - 2.5;
    for decoration in decorations {
        let top = rect.top() + decoration.line as f32 * line_height;
        let bar = egui::Rect::from_min_size(egui::pos2(x, top), egui::vec2(3.0, line_height));
        painter.rect_filled(bar, 1.0, gutter_color(decoration.kind));
    }
}

/// Paint the carets and selections that are not the widget's own, which is
/// what makes multi-cursor and column blocks visible.
#[allow(clippy::too_many_arguments)]
fn paint_secondary_cursors(
    ui: &egui::Ui,
    output: &egui::text_edit::TextEditOutput,
    cursors: &CursorSet,
    row_of_line: &[Option<u32>],
    display_map: &[usize],
    text: &str,
    buffer: &TextBuffer,
    colors: &Colors,
    font_size: f32,
    row_height: f32,
) {
    if cursors.len() < 2 {
        return;
    }
    let font = egui::FontId::monospace(font_size);
    let char_width = ui.fonts_mut(|fonts| fonts.glyph_width(&font, ' '));
    let painter = ui.painter().with_clip_rect(output.text_clip_rect);
    let primary = cursors.primary_index();
    let selection_fill = egui::Color32::from_rgba_unmultiplied(
        colors.accent.r(),
        colors.accent.g(),
        colors.accent.b(),
        70,
    );
    let caret_stroke = egui::Stroke::new(1.5_f32, colors.accent);
    for (index, selection) in cursors.items().iter().enumerate() {
        if index == primary {
            continue;
        }
        let (start, end) = (selection.start(), selection.end());
        for line in start.line..=end.line {
            let Some(row) = row_of_line.get(line as usize).copied().flatten() else {
                continue;
            };
            let top = output.galley_pos.y + row as f32 * row_height;
            let from = if line == start.line {
                start.character
            } else {
                0
            };
            let to = if line == end.line {
                end.character
            } else {
                buffer.line_len_utf16(line)
            };
            let left = output.galley_pos.x + from as f32 * char_width;
            let right = output.galley_pos.x + to as f32 * char_width;
            if right > left {
                let rect = egui::Rect::from_min_max(
                    egui::pos2(left, top),
                    egui::pos2(right, top + row_height),
                );
                painter.rect_filled(rect, 0.0, selection_fill);
            }
        }
        let caret = output
            .galley
            .pos_from_cursor(egui::text::CCursor::new(display_of(
                display_map,
                caret_of(text, end.line, end.character),
            )))
            .translate(output.galley_pos.to_vec2());
        painter.vline(caret.center().x, caret.y_range(), caret_stroke);
    }
}

/// Draw a fold chevron beside every line that starts a block. A right-pointing
/// chevron means the block is folded.
fn paint_fold_glyphs(
    ui: &egui::Ui,
    rect: egui::Rect,
    lines: &[u32],
    foldable: &[u32],
    folded: &[u32],
    row_height: f32,
    color: Color32,
) {
    if foldable.is_empty() && folded.is_empty() {
        return;
    }
    let painter = ui.painter();
    for (row, &line) in lines.iter().enumerate() {
        let is_folded = folded.binary_search(&line).is_ok();
        if !is_folded && foldable.binary_search(&line).is_err() {
            continue;
        }
        let center = egui::pos2(
            rect.left() + 5.0,
            rect.top() + row as f32 * row_height + row_height / 2.0,
        );
        let points = if is_folded {
            vec![
                egui::pos2(center.x - 2.5, center.y - 3.5),
                egui::pos2(center.x + 3.0, center.y),
                egui::pos2(center.x - 2.5, center.y + 3.5),
            ]
        } else {
            vec![
                egui::pos2(center.x - 3.5, center.y - 2.5),
                egui::pos2(center.x + 3.5, center.y - 2.5),
                egui::pos2(center.x, center.y + 3.0),
            ]
        };
        painter.add(egui::Shape::convex_polygon(
            points,
            color,
            egui::Stroke::NONE,
        ));
    }
}

/// Draw the overview ruler on the right edge of the editor viewport.
fn paint_overview(
    ui: &egui::Ui,
    viewport: egui::Rect,
    decorations: &[LineDecoration],
    line_count: u32,
) {
    if decorations.is_empty() || line_count == 0 {
        return;
    }
    let painter = ui.painter();
    let x = viewport.right() - 4.0;
    for decoration in decorations {
        let fraction = decoration.line as f32 / line_count as f32;
        let y = viewport.top() + fraction * viewport.height();
        let mark = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(3.0, 2.0));
        painter.rect_filled(mark, 0.0, gutter_color(decoration.kind));
    }
}

/// One faint vertical line per indent level. They are painted after the text,
/// so they sit at low alpha over the glyphs instead of behind them.
fn paint_indent_guides(
    ui: &egui::Ui,
    output: &egui::text_edit::TextEditOutput,
    font_size: f32,
    tab_width: usize,
    color: Color32,
) {
    if tab_width == 0 {
        return;
    }
    let font = FontId::monospace(font_size);
    let char_width = ui.fonts_mut(|fonts| fonts.glyph_width(&font, ' '));
    if char_width <= 0.0 {
        return;
    }
    let painter = ui.painter().with_clip_rect(output.text_clip_rect);
    let stroke = egui::Stroke::new(1.0_f32, color);
    let mut offset = 0usize;
    for line in output.galley.job.text.split('\n') {
        let mut columns = 0usize;
        for ch in line.chars() {
            match ch {
                ' ' => columns += 1,
                '\t' => columns += tab_width - (columns % tab_width),
                _ => break,
            }
        }
        let levels = columns / tab_width;
        if levels > 0 {
            let caret = output
                .galley
                .pos_from_cursor(egui::text::CCursor::new(offset))
                .translate(output.galley_pos.to_vec2());
            if caret.bottom() >= output.text_clip_rect.top()
                && caret.top() <= output.text_clip_rect.bottom()
            {
                for level in 1..=levels {
                    let x = output.galley_pos.x + (level * tab_width) as f32 * char_width;
                    painter.vline(x, caret.y_range(), stroke);
                }
            }
        }
        offset += line.chars().count() + 1;
    }
}

/// Android bug reports need the GPU and API level: the workbench renders
/// through the device driver, and that is where a black window comes from.
#[cfg(target_os = "android")]
fn log_gl_info(cc: &eframe::CreationContext<'_>) {
    use eframe::glow::HasContext as _;
    if let Some(gl) = cc.gl.as_ref() {
        unsafe {
            let vendor = gl.get_parameter_string(eframe::glow::VENDOR);
            let renderer = gl.get_parameter_string(eframe::glow::RENDERER);
            let version = gl.get_parameter_string(eframe::glow::VERSION);
            log::info!("gl vendor={vendor} renderer={renderer} version={version}");
        }
    } else {
        log::warn!("no GL context in the creation context");
    }
}

/// Shown instead of a black window when the workbench fails to start, so a
/// crash report can be read off the screen.
#[cfg(target_os = "android")]
pub struct StartupFailure {
    report: String,
}

#[cfg(target_os = "android")]
impl StartupFailure {
    pub fn new() -> Self {
        let report = std::env::var("ASCODE_DATA_DIR")
            .ok()
            .map(|dir| std::path::Path::new(&dir).join("crash.log"))
            .and_then(|path| std::fs::read_to_string(path).ok())
            .unwrap_or_else(|| "The workbench failed to start.\nSee logcat tag AsCode.".into());
        Self { report }
    }
}

#[cfg(target_os = "android")]
impl eframe::App for StartupFailure {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("AsCode could not start");
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(&self.report).monospace().size(13.0))
                        .selectable(true),
                );
            });
        });
    }
}

/// The prompt a quick action builds from the current selection.
#[derive(Clone, Copy)]
enum AiAsk {
    Explain,
    Fix,
    Tests,
}

/// Host part of the provider URL, which is what the panel header shows.
fn ai_provider_label(config: &ascode_ai::ProviderConfig) -> String {
    let url = config.base_url.trim();
    let without_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    without_scheme.split('/').next().unwrap_or(url).to_string()
}

/// Open a URL in the system browser.
fn open_url(url: &str) -> bool {
    #[cfg(target_os = "android")]
    {
        android_intent::open_url(url)
    }
    #[cfg(not(target_os = "android"))]
    {
        ascode_auth::open_browser(url)
    }
}

/// Builds the workbench, or a readable error screen if construction panics.
#[cfg(target_os = "android")]
pub fn startup_app(cc: &eframe::CreationContext<'_>) -> Box<dyn eframe::App> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| EditorApp::new(cc))) {
        Ok(app) => Box::new(app),
        Err(_) => Box::new(StartupFailure::new()),
    }
}

/// Soft-keyboard height in pixels.
///
/// The window keeps its full size while the keyboard is up (`adjustNothing`),
/// so the workbench has to reserve the covered strip itself. winit does not
/// report IME insets on Android, so they are read straight from the activity.
#[cfg(target_os = "android")]
pub mod android_ime {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
    use std::time::Duration;

    static ACTIVITY: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
    static IME_PX: AtomicU32 = AtomicU32::new(0);
    static BOTTOM: AtomicU32 = AtomicU32::new(0);

    pub fn set_activity(pointer: *mut c_void) {
        ACTIVITY.store(pointer, Ordering::Relaxed);
        start_inset_poller();
    }

    /// The `NativeActivity` pointer, for other JNI helpers.
    pub fn activity() -> *mut c_void {
        ACTIVITY.load(Ordering::Relaxed)
    }

    /// Inset queries are JNI round trips. Doing them on the event loop thread
    /// stalls input dispatch long enough for the system to ANR the window, so
    /// a background thread polls them and the workbench only reads atomics.
    fn start_inset_poller() {
        static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if STARTED.swap(true, Ordering::Relaxed) {
            return;
        }
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_millis(250));
            if ACTIVITY.load(Ordering::Relaxed).is_null() {
                continue;
            }
            let ime = query();
            IME_PX.store(ime, Ordering::Relaxed);
            let bottom = query_system_bar_bottom();
            if BOTTOM.swap(bottom, Ordering::Relaxed) != bottom {
                log::info!("system bar bottom inset: {bottom}px");
            }
        });
    }

    fn query() -> u32 {
        let activity = ACTIVITY.load(Ordering::Relaxed);
        if activity.is_null() {
            return 0;
        }
        let Ok(vm) = (unsafe { jni::JavaVM::from_raw(ndk_context::android_context().vm().cast()) })
        else {
            return 0;
        };
        // Detaching the main thread breaks every JNI call the activity makes
        // afterwards, so stay attached.
        let Ok(mut env) = vm.attach_current_thread_permanently() else {
            return 0;
        };
        let activity =
            unsafe { jni::objects::JObject::from_raw(activity.cast() as jni::sys::jobject) };
        let result = (|| -> jni::errors::Result<i32> {
            let window = env
                .call_method(&activity, "getWindow", "()Landroid/view/Window;", &[])?
                .l()?;
            let decor = env
                .call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?
                .l()?;
            let insets = env
                .call_method(
                    &decor,
                    "getRootWindowInsets",
                    "()Landroid/view/WindowInsets;",
                    &[],
                )?
                .l()?;
            if insets.is_null() {
                return Ok(0);
            }
            let ime = env
                .call_static_method("android/view/WindowInsets$Type", "ime", "()I", &[])?
                .i()?;
            let bars = env
                .call_method(
                    &insets,
                    "getInsets",
                    "(I)Landroid/graphics/Insets;",
                    &[jni::objects::JValue::Int(ime)],
                )?
                .l()?;
            env.get_field(&bars, "bottom", "I")?.i()
        })();
        let result = match result {
            Ok(height) => Ok(height),
            Err(error) => {
                // Android 10 and older have no WindowInsets.Type. The system
                // window inset covers the keyboard once the bars are hidden.
                if env.exception_check().unwrap_or(false) {
                    let _ = env.exception_clear();
                }
                log::debug!("IME inset query failed ({error}), using the legacy inset");
                (|| -> jni::errors::Result<i32> {
                    let window = env
                        .call_method(&activity, "getWindow", "()Landroid/view/Window;", &[])?
                        .l()?;
                    let decor = env
                        .call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?
                        .l()?;
                    let insets = env
                        .call_method(
                            &decor,
                            "getRootWindowInsets",
                            "()Landroid/view/WindowInsets;",
                            &[],
                        )?
                        .l()?;
                    if insets.is_null() {
                        return Ok(0);
                    }
                    env.call_method(&insets, "getSystemWindowInsetBottom", "()I", &[])?
                        .i()
                })()
            }
        };
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
            return 0;
        }
        result.unwrap_or(0).max(0) as u32
    }

    /// Height of the system bars below the window, in pixels.
    ///
    /// The tablet taskbar floats over a fullscreen window, so the workbench has
    /// to leave that strip free or the status bar ends up underneath it. Polled
    /// instead of read once: the bars come and go when the system UI restarts
    /// or the user switches navigation mode, and a stale zero leaves the status
    /// bar underneath the taskbar.
    pub fn system_bar_bottom() -> u32 {
        BOTTOM.load(Ordering::Relaxed)
    }

    fn query_system_bar_bottom() -> u32 {
        let activity = ACTIVITY.load(Ordering::Relaxed);
        if activity.is_null() {
            return 0;
        }
        let Ok(vm) = (unsafe { jni::JavaVM::from_raw(ndk_context::android_context().vm().cast()) })
        else {
            return 0;
        };
        let Ok(mut env) = vm.attach_current_thread_permanently() else {
            return 0;
        };
        let activity =
            unsafe { jni::objects::JObject::from_raw(activity.cast() as jni::sys::jobject) };
        let result = (|| -> jni::errors::Result<i32> {
            let window = env
                .call_method(&activity, "getWindow", "()Landroid/view/Window;", &[])?
                .l()?;
            let decor = env
                .call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?
                .l()?;
            let insets = env
                .call_method(
                    &decor,
                    "getRootWindowInsets",
                    "()Landroid/view/WindowInsets;",
                    &[],
                )?
                .l()?;
            if insets.is_null() {
                return Ok(0);
            }
            let bars = env
                .call_static_method("android/view/WindowInsets$Type", "systemBars", "()I", &[])?
                .i()?;
            let system = env
                .call_method(
                    &insets,
                    "getInsets",
                    "(I)Landroid/graphics/Insets;",
                    &[jni::objects::JValue::Int(bars)],
                )?
                .l()?;
            env.get_field(&system, "bottom", "I")?.i()
        })();
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
            return 0;
        }
        result.unwrap_or(0).max(0) as u32
    }

    /// Fullscreen comes from the window theme, not from `setSystemUiVisibility`.
    ///
    /// The view hierarchy belongs to the Java main thread while the event loop
    /// runs on the native glue thread, so every window mutation from here dies
    /// with `CalledFromWrongThreadException`. The APK has no dex either, so
    /// there is no `Runnable` to post. `styles.xml` does the work instead.
    pub fn ensure_immersive() {
        static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !ONCE.swap(true, Ordering::Relaxed) {
            log::info!("fullscreen is provided by the window theme");
        }
    }

    pub fn ime_height_px() -> u32 {
        IME_PX.load(Ordering::Relaxed)
    }
}

/// Opening links on Android.
///
/// `am start` from an app uid is not reliable (the wrapper expects the shell
/// user), so the browser is started with a real `ACTION_VIEW` intent through
/// the activity, which is allowed from any thread.
#[cfg(target_os = "android")]
pub mod android_intent {
    use jni::objects::{JObject, JValue};

    pub fn open_url(url: &str) -> bool {
        let activity = crate::android_ime::activity();
        if activity.is_null() {
            return false;
        }
        let Ok(vm) = (unsafe { jni::JavaVM::from_raw(ndk_context::android_context().vm().cast()) })
        else {
            return false;
        };
        let Ok(mut env) = vm.attach_current_thread_permanently() else {
            return false;
        };
        let activity: JObject = unsafe { JObject::from_raw(activity.cast() as jni::sys::jobject) };
        let result = (|| -> jni::errors::Result<()> {
            let action = env.new_string("android.intent.action.VIEW")?;
            let url = env.new_string(url)?;
            let uri = env
                .call_static_method(
                    "android/net/Uri",
                    "parse",
                    "(Ljava/lang/String;)Landroid/net/Uri;",
                    &[JValue::Object(&url)],
                )?
                .l()?;
            let intent = env.new_object(
                "android/content/Intent",
                "(Ljava/lang/String;Landroid/net/Uri;)V",
                &[JValue::Object(&action), JValue::Object(&uri)],
            )?;
            // The activity is not the caller's task when the event loop runs on
            // the native glue thread.
            env.call_method(
                &intent,
                "addFlags",
                "(I)Landroid/content/Intent;",
                &[JValue::Int(0x1000_0000)],
            )?;
            env.call_method(
                &activity,
                "startActivity",
                "(Landroid/content/Intent;)V",
                &[JValue::Object(&intent)],
            )?;
            Ok(())
        })();
        if let Err(error) = result {
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
            log::warn!("could not open {url}: {error}");
            return false;
        }
        true
    }
}

/// The Android clipboard, reached through the activity.
///
/// `egui-winit`'s clipboard backend is `arboard`, which does not exist on
/// Android, so paste in a text field is a no-op there. This is the same JNI
/// route the inset poller uses: call `ClipboardManager` on the activity.
#[cfg(target_os = "android")]
pub mod android_clipboard {
    use jni::objects::{JObject, JString, JValue};

    fn manager<'local>(
        env: &mut jni::JNIEnv<'local>,
        activity: &JObject<'local>,
    ) -> jni::errors::Result<JObject<'local>> {
        let service = env.new_string("clipboard")?;
        env.call_method(
            activity,
            "getSystemService",
            "(Ljava/lang/String;)Ljava/lang/Object;",
            &[JValue::Object(&service)],
        )?
        .l()
    }

    pub fn read() -> Option<String> {
        let activity = crate::android_ime::activity();
        if activity.is_null() {
            return None;
        }
        let vm =
            unsafe { jni::JavaVM::from_raw(ndk_context::android_context().vm().cast()) }.ok()?;
        let mut env = vm.attach_current_thread_permanently().ok()?;
        let activity: JObject = unsafe { JObject::from_raw(activity.cast() as jni::sys::jobject) };
        let result = (|| -> jni::errors::Result<Option<String>> {
            let manager = manager(&mut env, &activity)?;
            if manager.is_null() {
                return Ok(None);
            }
            let clip = env
                .call_method(
                    &manager,
                    "getPrimaryClip",
                    "()Landroid/content/ClipData;",
                    &[],
                )?
                .l()?;
            if clip.is_null() {
                return Ok(None);
            }
            let count = env.call_method(&clip, "getItemCount", "()I", &[])?.i()?;
            if count == 0 {
                return Ok(None);
            }
            let item = env
                .call_method(
                    &clip,
                    "getItemAt",
                    "(I)Landroid/content/ClipData$Item;",
                    &[JValue::Int(0)],
                )?
                .l()?;
            if item.is_null() {
                return Ok(None);
            }
            let text = env
                .call_method(&item, "getText", "()Ljava/lang/CharSequence;", &[])?
                .l()?;
            if text.is_null() {
                return Ok(None);
            }
            let string = env
                .call_method(&text, "toString", "()Ljava/lang/String;", &[])?
                .l()?;
            let text: String = env.get_string(&JString::from(string))?.into();
            Ok(Some(text).filter(|text| !text.is_empty()))
        })();
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        match result {
            Ok(text) => text,
            Err(error) => {
                log::debug!("clipboard read failed: {error}");
                None
            }
        }
    }

    pub fn write(text: &str) {
        let activity = crate::android_ime::activity();
        if activity.is_null() {
            return;
        }
        let Ok(vm) = (unsafe { jni::JavaVM::from_raw(ndk_context::android_context().vm().cast()) })
        else {
            return;
        };
        let Ok(mut env) = vm.attach_current_thread_permanently() else {
            return;
        };
        let activity: JObject = unsafe { JObject::from_raw(activity.cast() as jni::sys::jobject) };
        let result = (|| -> jni::errors::Result<()> {
            let manager = manager(&mut env, &activity)?;
            if manager.is_null() {
                return Ok(());
            }
            let label = env.new_string("AsCode")?;
            let value = env.new_string(text)?;
            let clip = env
                .call_static_method(
                    "android/content/ClipData",
                    "newPlainText",
                    "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;",
                    &[JValue::Object(&label), JValue::Object(&value)],
                )?
                .l()?;
            env.call_method(
                &manager,
                "setPrimaryClip",
                "(Landroid/content/ClipData;)V",
                &[JValue::Object(&clip)],
            )?;
            Ok(())
        })();
        if let Err(error) = result {
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
            log::debug!("clipboard write failed: {error}");
        }
    }
}

pub struct EditorApp {
    settings: Settings,
    theme: Theme,
    keymap: Keymap,
    resolver: Resolver,
    commands: Registry,
    tabs: Tabs,
    docs: DocumentStore,
    open: Vec<OpenDocument>,
    active: usize,
    palette: Option<Palette>,
    browser: Option<Browser>,
    status: String,
    sidebar: bool,
    panel: bool,
    panel_maximized: bool,
    panel_tab: PanelTab,
    /// Terminal tabs, each a pty plus its VT screen.
    terminals: Vec<terminal_pane::Pane>,
    active_terminal: usize,
    /// Buffer of the hidden field that owns the keyboard on Android.
    terminal_input: String,
    /// True when keystrokes belong to the terminal pane.
    terminal_focus: bool,
    trees: Vec<(PathBuf, TreeEntry)>,
    root: PathBuf,
    /// Files changed outside the editor reach the workbench through this bus.
    events: ascode_platform::EventBus,
    event_rx: std::sync::mpsc::Receiver<ascode_platform::WorkspaceEvent>,
    /// One recursive watcher per workspace folder, so a multi-root workspace
    /// sees external edits in every root and not only the first.
    watchers: Vec<ascode_workspace::WorkspaceWatcher>,
    /// Paths this process just wrote, with when. Events for them are our own
    /// save, not an external edit.
    recent_writes: Vec<(PathBuf, std::time::Instant)>,
    /// Set when the backend refused to watch, so we do not retry every frame.
    watch_failed: bool,
    /// Files that changed on disk while holding unsaved edits; the tab keeps
    /// the user's text and says so in the status bar instead of clobbering it.
    stale_on_disk: Vec<PathBuf>,
    /// Every root of the workspace; `root` is the first.
    folders: Vec<ascode_workspace::Folder>,
    project_view: projects::State,
    recent_projects: ascode_workspace::projects::RecentProjects,
    testing: testing::State,
    run: run::State,
    extensions: extensions::State,
    /// The JavaScript host that runs installed extensions, when it starts.
    extension_host: Option<ascode_ext::runtime::Runtime>,
    accounts: accounts::State,
    splash: Option<splash::Splash>,
    wizard: Option<wizard::Wizard>,
    settings_tab: Option<settings_view::State>,
    walkthrough: Option<walkthrough::Walkthrough>,
    walkthrough_progress: walkthrough::Progress,
    facts: walkthrough::Facts,
    notifications: Vec<String>,
    bell_open: bool,
    dialog: Option<Dialog>,
    /// Set when a dialog opens so its text field takes the keyboard once.
    dialog_focus: bool,
    /// True when the window is phone-sized; the explorer then steps aside as
    /// soon as a file opens, because 230px of explorer leaves no room to read.
    narrow: bool,
    /// Horizontal offset of the tab strip, in points.
    tab_scroll: f32,
    /// Tab last scrolled into view, so panning can move away from it.
    tab_selected: Option<usize>,
    /// Height of the soft keyboard last frame, so the editor can react when it
    /// opens over the caret.
    ime_height: f32,
    /// Ask the editor to scroll the caret into view on its next frame.
    reveal_caret: bool,
    /// Whether the bottom panel was open last frame, so opening it can take
    /// the screen from the explorer on a phone.
    panel_was_open: bool,
    feedback_text: String,
    search_query: String,
    search_results: Vec<ascode_workspace::SearchMatch>,
    cursor: Position,
    needs_job: bool,
    focus_search: bool,
    last_rect: egui::Rect,
    colors: chrome::Colors,
    activity: Activity,
    welcome_tab: bool,
    show_welcome: bool,
    welcome_on_startup: bool,
    completion: Option<CompletionState>,
    completion_forced: bool,
    completion_suppressed: bool,
    caret_char: usize,
    caret_screen: Option<egui::Rect>,
    pending_caret: Option<usize>,
    pending_selection: Option<(usize, usize)>,
    /// A gutter click asks for a fold toggle, applied before the next frame
    /// builds the widget.
    pending_fold_line: Option<u32>,
    /// Query the last `workspace/symbol` request carried, so the palette does
    /// not ask the same question twice.
    symbol_query: Option<String>,
    pending_accept: Option<usize>,
    text_changed: bool,
    problems: Vec<editing::Problem>,
    problems_key: (usize, u64, u64),
    split: bool,
    split_doc: usize,
    toast: Option<Toast>,
    find: FindState,
    output: Vec<String>,
    word_wrap: bool,
    pending_recent: Option<PathBuf>,
    pending_folder: Option<PathBuf>,
    recent: Vec<PathBuf>,
    scm: scm::ScmState,
    diff_tab: Option<scm::DiffTab>,
    /// The three-way merge editor, when one is open.
    merge_tab: Option<merge::MergeTab>,
    /// Chat panel state and the provider it talks to.
    ai: ai::AiState,
    ai_config: ascode_ai::ProviderConfig,
    /// Discord Rich Presence: the worker handle and the idle timer.
    presence: presence::State,
    ghost: Option<ai::Ghost>,
    ghost_rx: Option<std::sync::mpsc::Receiver<String>>,
    /// The caret a suggestion was last asked for, so idle frames do not ask
    /// again.
    ghost_asked_for: Option<usize>,
    show_diff: bool,
    lsp: lsp::LspManager,
    lsp_dirty: bool,
    lsp_change_at: Option<std::time::Instant>,
    /// The active buffer changed and its language was never chosen by hand.
    detect_pending: bool,
    lsp_epoch: u64,
    hover_card: Option<HoverCard>,
    signature_hint: Option<(String, std::time::Instant)>,
    completion_token: Option<u64>,
    code_actions: Vec<ascode_lsp::CodeAction>,
}

/// Small modal windows that are not the palette or the browser.
#[derive(Debug, Clone)]
enum Dialog {
    About,
    Feedback,
    Clone,
    /// Rename `path` to whatever the text field says.
    Rename {
        path: PathBuf,
        name: String,
    },
    /// Delete `path` after a confirmation.
    Delete {
        path: PathBuf,
    },
}

const TITLE_HEIGHT: f32 = 35.0;
const TAB_HEIGHT: f32 = 35.0;
const STATUS_HEIGHT: f32 = 22.0;
const ACTIVITY_WIDTH: f32 = 48.0;
const BREADCRUMB_HEIGHT: f32 = 22.0;
const VERSION: &str = "0.1.0";

/// Which view the side bar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Activity {
    Explorer,
    Search,
    SourceControl,
    Run,
    Testing,
    Projects,
    Extensions,
}

impl Activity {
    fn title(self) -> &'static str {
        match self {
            Activity::Explorer => "EXPLORER",
            Activity::Search => "SEARCH",
            Activity::SourceControl => "SOURCE CONTROL",
            Activity::Run => "RUN AND DEBUG",
            Activity::Testing => "TESTING",
            Activity::Projects => "PROJECTS",
            Activity::Extensions => "EXTENSIONS",
        }
    }

    fn tooltip(self) -> &'static str {
        match self {
            Activity::Explorer => "Explorer",
            Activity::Search => "Search",
            Activity::SourceControl => "Source Control",
            Activity::Run => "Run and Debug",
            Activity::Testing => "Testing",
            Activity::Projects => "Projects",
            Activity::Extensions => "Extensions",
        }
    }

    fn icon(self) -> icons::Icon {
        match self {
            Activity::Explorer => icons::Icon::Files,
            Activity::Search => icons::Icon::Search,
            Activity::SourceControl => icons::Icon::SourceControl,
            Activity::Run => icons::Icon::Debug,
            Activity::Testing => icons::Icon::Flask,
            Activity::Projects => icons::Icon::Folder,
            Activity::Extensions => icons::Icon::Extensions,
        }
    }
}

/// The title bar buttons that are not commands.
#[derive(Debug, Clone, Copy)]
enum WindowAction {
    Minimize,
    Maximize,
    Close,
    Split,
    Layout,
}

impl EditorApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        #[cfg(target_os = "android")]
        log_gl_info(cc);
        let root = default_root();
        Self::new_with_root(cc, root)
    }

    /// Build the workbench rooted at `root`. Android passes the app's private
    /// data directory because the process working directory is `/`.
    pub fn new_with_root(cc: &eframe::CreationContext<'_>, root: PathBuf) -> Self {
        let settings = load_settings();
        let recent = load_recent(&settings);
        let theme = Theme::by_name(&settings.theme_name());
        let theme_kind = theme.kind;
        let mut style = (*cc.egui_ctx.style()).clone();
        style.visuals.dark_mode = theme.kind == ascode_syntax::ThemeKind::Dark;
        style.visuals.panel_fill =
            parse_color(&theme.background).unwrap_or(Color32::from_rgb(30, 30, 30));
        style.visuals.window_fill = style.visuals.panel_fill;
        style.visuals.override_text_color = parse_color(&theme.foreground);
        // VS Code's UI font is 13px and its controls are tight; egui's default
        // spacing looks like a different product.
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(13.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(13.0));
        style
            .text_styles
            .insert(egui::TextStyle::Small, egui::FontId::proportional(11.0));
        style.spacing.item_spacing = egui::vec2(6.0, 4.0);
        style.spacing.button_padding = egui::vec2(8.0, 3.0);
        style.spacing.menu_margin = egui::Margin::symmetric(2, 4);
        style.visuals.hyperlink_color =
            chrome::Colors::for_dark(theme_kind == ascode_syntax::ThemeKind::Dark).link;
        cc.egui_ctx.set_style(style);

        let mut commands = default_commands();
        for command in &[
            Command::new("ascode.action.newFile", "New File").with_category("File"),
            Command::new("ascode.action.openFolder", "Open Folder...").with_category("File"),
            Command::new("ascode.action.toggleTheme", "Toggle Light/Dark Theme")
                .with_category("View"),
            Command::new("ascode.action.deleteFile", "Delete File...").with_category("File"),
            Command::new("ascode.action.renameFile", "Rename File...").with_category("File"),
        ] {
            commands.register(command.clone());
        }

        let extensions_dir = ascode_platform::PlatformPaths::resolve().extensions_dir();
        let installed_extensions = ascode_ext::scan(&extensions_dir);
        for (id, title) in
            ascode_ext::Host::new(installed_extensions.clone()).contributed_commands()
        {
            commands.register(Command::new(id, title).with_category("Extension"));
        }
        let mut extension_host = ascode_ext::runtime::Runtime::new().ok();
        if let Some(host) = extension_host.as_mut() {
            for extension in &installed_extensions {
                if let Err(error) = host.activate(extension) {
                    log::warn!("{}: {error}", extension.manifest.id());
                }
            }
            for id in host.registered() {
                if commands.get(&id).is_none() {
                    commands.register(Command::new(id.clone(), id).with_category("Extension"));
                }
            }
        }

        if ascode_platform::PlatformKind::current() == ascode_platform::PlatformKind::Android {
            seed_workspace(&root);
        }
        let settings_for_lsp = settings.clone();
        let workspace = ascode_workspace::projects::open(&root);
        let folders = workspace.folders.clone();
        let mut recent_projects = ascode_workspace::projects::RecentProjects::from_json(
            settings.get("workbench.recentProjects"),
            12,
        );
        recent_projects.touch(&root);
        let setup_complete = settings
            .get_bool("workbench.setupComplete")
            .unwrap_or(false);
        let walkthrough_progress =
            walkthrough::Progress::from_json(settings.get("workbench.walkthroughs"));
        let config_dir = ascode_platform::PlatformPaths::resolve()
            .settings_file()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.clone());
        let mut keymap = Keymap::with_defaults();
        for binding in extension_keybindings(&installed_extensions) {
            keymap.register(binding);
        }
        let mut accounts = accounts::State::new(config_dir);
        accounts.configure(&settings);
        let mut splash = splash::Splash::new();
        splash.step(0.15, "Loading settings");
        let wizard = if setup_complete {
            None
        } else {
            Some(wizard::Wizard::new(
                &settings.theme_name(),
                settings.get_i64("editor.fontSize").unwrap_or(14),
                settings.tab_size() as i64,
                recent_projects.list(),
            ))
        };
        let events = ascode_platform::EventBus::new();
        let event_rx = events.subscribe();
        let mut ai_config = ascode_ai::ProviderConfig::from_env();
        if let Some(model) = settings.get_str("ai.model") {
            if !model.trim().is_empty() {
                ai_config.model = model.trim().to_string();
            }
        }
        if let Some(url) = settings.get_str("ai.baseUrl") {
            if !url.trim().is_empty() {
                ai_config.base_url = url.trim().to_string();
            }
        }
        if let Some(key) = settings.get_str("ai.apiKey") {
            if !key.trim().is_empty() {
                ai_config.api_key = key.trim().to_string();
            }
        }
        let presence = presence::State::new(&settings);
        let mut app = EditorApp {
            events,
            event_rx,
            watchers: Vec::new(),
            recent_writes: Vec::new(),
            watch_failed: false,
            stale_on_disk: Vec::new(),
            settings,
            theme,
            keymap,
            resolver: Resolver::new(),
            commands,
            tabs: Tabs::new(),
            docs: DocumentStore::new(),
            open: Vec::new(),
            active: 0,
            palette: None,
            browser: None,
            status: "Ready".into(),
            sidebar: true,
            panel: false,
            panel_maximized: false,
            panel_tab: PanelTab::Problems,
            terminals: Vec::new(),
            active_terminal: 0,
            terminal_input: String::new(),
            terminal_focus: false,
            trees: Vec::new(),
            root: root.clone(),
            folders,
            project_view: projects::State::new(recent_projects.clone()),
            recent_projects,
            testing: testing::State::default(),
            run: run::State::default(),
            extensions: extensions::State::default(),
            extension_host,
            accounts,
            splash: Some(splash),
            wizard,
            settings_tab: None,
            walkthrough: None,
            walkthrough_progress,
            facts: walkthrough::Facts::default(),
            notifications: Vec::new(),
            bell_open: false,
            dialog: None,
            dialog_focus: false,
            narrow: false,
            tab_scroll: 0.0,
            tab_selected: None,
            ime_height: 0.0,
            reveal_caret: false,
            panel_was_open: false,
            feedback_text: String::new(),
            search_query: String::new(),
            search_results: Vec::new(),
            cursor: Position::ZERO,
            needs_job: true,
            focus_search: false,
            last_rect: egui::Rect::NOTHING,
            colors: chrome::Colors::for_dark(theme_kind == ascode_syntax::ThemeKind::Dark),
            activity: Activity::Explorer,
            welcome_tab: false,
            show_welcome: false,
            welcome_on_startup: true,
            completion: None,
            completion_forced: false,
            completion_suppressed: false,
            caret_char: 0,
            caret_screen: None,
            pending_caret: None,
            pending_fold_line: None,
            pending_selection: None,
            symbol_query: None,
            pending_accept: None,
            text_changed: false,
            problems: Vec::new(),
            problems_key: (0, 0, 0),
            split: false,
            split_doc: 0,
            toast: None,
            find: FindState::default(),
            output: Vec::new(),
            word_wrap: false,
            pending_recent: None,
            pending_folder: None,
            recent,
            scm: scm::ScmState::new(&root),
            diff_tab: None,
            merge_tab: None,
            ai: ai::AiState::new(ai_config.model.clone(), ai_provider_label(&ai_config)),
            ai_config,
            presence,
            ghost: None,
            ghost_rx: None,
            ghost_asked_for: None,
            show_diff: false,
            lsp: lsp::LspManager::new(&root, &settings_for_lsp),
            lsp_dirty: false,
            lsp_change_at: None,
            detect_pending: false,
            lsp_epoch: 0,
            hover_card: None,
            signature_hint: None,
            completion_token: None,
            code_actions: Vec::new(),
        };
        app.refresh_tree();
        app.open_welcome();
        if let Some(splash) = app.splash.as_mut() {
            splash.step(1.0, "Ready");
        }
        app
    }

    /// Describe the active editor for Discord. Plain data, so the presence
    /// rules stay testable away from the workbench.
    fn presence_view(&self) -> presence::View {
        let Some(doc) = self.active_doc() else {
            return presence::View {
                workspace_name: self
                    .root
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned()),
                ..presence::View::default()
            };
        };
        let cursors = doc.buffer.cursors();
        let selection = cursors.primary();
        let caret = if selection.is_empty() && cursors.len() == 1 {
            self.cursor
        } else {
            selection.active
        };
        let snippet = self
            .settings
            .get_bool("discord.showCodeSnippet")
            .unwrap_or(false);
        presence::View {
            file_name: doc
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            file_path_rel: Some(presence::relative_path(&self.root, &doc.path)),
            language: Some(doc.language.clone()),
            line_count: Some(doc.buffer.line_count() as usize),
            cursor_line: Some(caret.line + 1),
            cursor_col: Some(caret.character + 1),
            workspace_name: self
                .root
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            active_line_text: snippet.then(|| doc.buffer.line(caret.line).into_owned()),
            is_dirty: doc.dirty,
        }
    }

    /// Feed the presence worker once a frame. Input resets the idle timer; a
    /// window without focus counts as backgrounded, which is how Android's
    /// `onPause` reaches us (winit owns the activity's event handler).
    fn pump_presence(&mut self, ctx: &egui::Context) {
        let busy = ctx.input(|i| !i.events.is_empty());
        if busy {
            self.presence.note_input();
        }
        if self.presence.configured() {
            // Idle has to flip while the user is away, so keep a slow heartbeat.
            ctx.request_repaint_after(std::time::Duration::from_millis(1_000));
        }
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let view = self.presence_view();
        self.presence
            .tick(&view, focused, std::time::Instant::now());
    }

    fn open_welcome(&mut self) {
        self.welcome_on_startup = self
            .settings
            .get_bool("workbench.startupEditor")
            .unwrap_or(true);
        if self.welcome_on_startup {
            self.welcome_tab = true;
            self.show_welcome = true;
        } else {
            let readme = self.root.join("README.md");
            if readme.is_file() {
                self.open_path(&readme);
            }
        }
    }

    fn refresh_tree(&mut self) {
        let options = TreeOptions {
            excludes: self.settings.file_excludes(),
            ..Default::default()
        };
        self.trees = self
            .folders
            .iter()
            .filter_map(|folder| {
                file_tree(&folder.path, &options)
                    .ok()
                    .map(|tree| (folder.path.clone(), tree))
            })
            .collect();
    }

    /// Replace the workspace with a single folder.
    fn open_folder(&mut self, path: &Path) {
        let workspace = ascode_workspace::projects::open(path);
        self.apply_workspace(workspace);
    }

    fn apply_workspace(&mut self, workspace: ascode_workspace::WorkspaceFile) {
        let Some(first) = workspace.folders.first() else {
            return;
        };
        self.root = first.path.clone();
        self.folders = workspace.folders.clone();
        self.trees.clear();
        self.refresh_tree();
        self.project_view.refresh(&self.folders);
        self.testing.refresh(&self.root);
        self.scm = scm::ScmState::new(&self.root);
        self.lsp = lsp::LspManager::new(&self.root, &self.settings.clone());
        self.watch_workspace();
        self.recent_projects.touch(&self.root);
        self.project_view.recent.touch(&self.root);
        self.remember_setting("workbench.recentProjects", self.recent_projects.to_json());
        self.facts.project_opened = true;
    }

    /// Watch every workspace folder so changes made outside the editor show up.
    fn watch_workspace(&mut self) {
        let mut roots: Vec<PathBuf> = self
            .folders
            .iter()
            .map(|folder| folder.path.clone())
            .collect();
        if roots.is_empty() && !self.root.as_os_str().is_empty() {
            roots.push(self.root.clone());
        }
        roots.dedup();
        let mut unique: Vec<PathBuf> = Vec::new();
        for root in roots {
            if !unique.contains(&root) {
                unique.push(root);
            }
        }
        self.watchers.clear();
        let mut failed = 0;
        for root in unique {
            match ascode_workspace::WorkspaceWatcher::start(&root, self.events.clone()) {
                Ok(watcher) => self.watchers.push(watcher),
                Err(error) => {
                    failed += 1;
                    self.status =
                        format!("File watching unavailable for {}: {error}", root.display());
                }
            }
        }
        self.watch_failed = failed > 0 && self.watchers.is_empty();
    }

    /// Drain watcher and bus events, then bring the tree and open documents up
    /// to date. Called once per frame.
    fn pump_file_events(&mut self) {
        // Workspaces opened from the command line never pass through
        // `apply_workspace`, so the first frame starts their watcher.
        if self.watchers.is_empty() && !self.watch_failed && !self.root.as_os_str().is_empty() {
            self.watch_workspace();
        }
        self.recent_writes
            .retain(|(_, at)| at.elapsed() < std::time::Duration::from_secs(2));
        let mut events = Vec::new();
        for watcher in self.watchers.iter_mut() {
            watcher.pump();
        }
        while let Ok(event) = self.event_rx.try_recv() {
            events.push(event);
        }
        if events.is_empty() {
            return;
        }
        let mut tree_changed = false;
        let mut reloaded: Vec<PathBuf> = Vec::new();
        let mut conflicted: Vec<PathBuf> = Vec::new();
        let mut removed: Vec<PathBuf> = Vec::new();
        let mut renamed: Vec<(PathBuf, PathBuf)> = Vec::new();
        for event in events {
            match event {
                ascode_platform::WorkspaceEvent::Created(path) => {
                    tree_changed = true;
                    if self.open.iter().any(|doc| doc.path == path) {
                        reloaded.push(path);
                    }
                }
                ascode_platform::WorkspaceEvent::Changed(path) => {
                    // A save from this workbench arrives here too; the buffer
                    // is already the file, so skip the reload and tree rescan.
                    if let Some(index) = self
                        .recent_writes
                        .iter()
                        .position(|(written, _)| written == &path)
                    {
                        self.recent_writes.swap_remove(index);
                        continue;
                    }
                    tree_changed = true;
                    if self.open.iter().any(|doc| doc.path == path) {
                        reloaded.push(path);
                    }
                }
                ascode_platform::WorkspaceEvent::Removed(path) => {
                    tree_changed = true;
                    if self.open.iter().any(|doc| doc.path == path) {
                        removed.push(path);
                    }
                }
                ascode_platform::WorkspaceEvent::Renamed { from, to } => {
                    tree_changed = true;
                    renamed.push((from, to));
                }
            }
        }
        for path in removed {
            if let Some(doc) = self.open.iter_mut().find(|doc| doc.path == path) {
                // Keep the text: it is the only copy left.
                doc.dirty = true;
            }
            self.notify(format!("{} was deleted on disk", path.display()));
        }
        for (from, to) in renamed {
            let title = to
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| to.display().to_string());
            if let Some(doc) = self.open.iter_mut().find(|doc| doc.path == from) {
                doc.path = to.clone();
                doc.uri = ascode_platform::path_to_uri(&to);
            }
            self.tabs
                .retitle(&path_to_uri(&from), &path_to_uri(&to), &title);
        }
        for path in reloaded {
            match self.reload_from_disk(&path) {
                Reload::Conflicted => conflicted.push(path),
                Reload::Reloaded | Reload::Unchanged | Reload::Missing => {}
            }
        }
        for path in conflicted {
            let message = format!("{} changed on disk; unsaved edits kept", path.display());
            self.notify(message);
        }
        if tree_changed {
            self.refresh_tree();
        }
    }

    /// Replace an open document with its on-disk contents unless the user has
    /// unsaved edits.
    fn reload_from_disk(&mut self, path: &Path) -> Reload {
        let Some(index) = self.open.iter().position(|doc| doc.path == path) else {
            return Reload::Missing;
        };
        let Ok(text) = ascode_platform::read_text(path) else {
            return Reload::Missing;
        };
        let doc = &mut self.open[index];
        if doc.buffer.text() == text {
            return Reload::Unchanged;
        }
        if doc.dirty {
            if !self.stale_on_disk.iter().any(|stale| stale == path) {
                self.stale_on_disk.push(path.to_path_buf());
            }
            return Reload::Conflicted;
        }
        doc.buffer = TextBuffer::new(&text);
        doc.text = text;
        doc.dirty = false;
        doc.snippet = None;
        doc.rehighlight();
        self.tabs.mark_dirty(&doc.uri, false);
        Reload::Reloaded
    }

    fn remember_setting(&mut self, key: &str, value: serde_json::Value) {
        self.settings.set(key, value);
        save_settings(&self.settings);
    }

    /// Record a file in the recent list, most recent first.
    fn remember_recent(&mut self, path: &Path) {
        self.recent.retain(|entry| entry != path);
        self.recent.insert(0, path.to_path_buf());
        self.recent.truncate(10);
        let list: Vec<serde_json::Value> = self
            .recent
            .iter()
            .map(|entry| serde_json::Value::from(entry.display().to_string()))
            .collect();
        self.settings
            .set("workbench.recentFiles", serde_json::Value::Array(list));
        save_settings(&self.settings);
    }

    fn open_path(&mut self, path: &Path) {
        self.remember_recent(path);
        self.show_welcome = false;
        if self.narrow {
            self.sidebar = false;
        }
        if let Some(index) = self.open.iter().position(|d| d.path == path) {
            self.active = index;
            self.tabs.set_active(index);
            return;
        }
        match ascode_platform::read_text(path) {
            Ok(text) => {
                let mut doc = OpenDocument::new(path, &text);
                doc.refresh_folds(self.settings.tab_size());
                doc.rebuild_display();
                self.tabs.open(Tab::new(doc.uri.clone(), doc.title()));
                self.docs.open(&doc.uri, &doc.path, &doc.language, &text);
                self.open.push(doc);
                self.active = self.open.len() - 1;
                self.refresh_gutter(self.active);
                self.needs_job = true;
                self.status = format!("Opened {}", path.display());
                let doc = &self.open[self.active];
                let (language, doc_path, text) =
                    (doc.language.clone(), doc.path.clone(), doc.text.clone());
                self.lsp.ensure(&language, &self.root);
                self.lsp.open(&language, &doc_path, &text);
                log::info!(
                    "opened {} language={} active={}",
                    path.display(),
                    self.open[self.active].language,
                    self.active
                );
            }
            Err(error) => self.status = format!("Cannot open {}: {error}", path.display()),
        }
    }

    fn active_doc(&self) -> Option<&OpenDocument> {
        self.open.get(self.active)
    }

    /// True when the active buffer changed and the gutter refresh has waited
    /// long enough to look again.
    fn gutter_due(&self, index: usize) -> bool {
        self.open
            .get(index)
            .map(|doc| {
                doc.gutter_dirty
                    && doc
                        .gutter_touched
                        .map(|touched| touched.elapsed() >= std::time::Duration::from_millis(600))
                        .unwrap_or(true)
            })
            .unwrap_or(false)
    }

    /// Recompute one document's git gutter against the index.
    fn refresh_gutter(&mut self, index: usize) {
        let Some(repo) = self.scm.repo.clone() else {
            return;
        };
        let Some(doc) = self.open.get(index) else {
            return;
        };
        let Some(relative) = repo.relative(&doc.path) else {
            return;
        };
        let untracked = self
            .scm
            .status
            .unstaged
            .iter()
            .any(|change| change.path == relative && change.kind == ChangeKind::Untracked);
        let mut decorations = repo.gutter(&relative).unwrap_or_default();
        if decorations.is_empty() && untracked {
            decorations = (0..doc.buffer.line_count())
                .map(|line| LineDecoration {
                    line,
                    kind: LineChange::Added,
                })
                .collect();
        }
        if let Some(doc) = self.open.get_mut(index) {
            doc.gutter = decorations;
            doc.gutter_dirty = false;
            doc.gutter_touched = Some(std::time::Instant::now());
        }
    }

    fn save(&mut self, save_as: bool) {
        let Some(doc) = self.open.get_mut(self.active) else {
            return;
        };
        if save_as {
            let target = doc.path.with_extension(format!(
                "{}.ascode",
                doc.path
                    .extension()
                    .map(|e| e.to_string_lossy().to_string())
                    .unwrap_or_default()
            ));
            doc.path = target;
        }
        let text = doc.buffer.text();
        doc.buffer.break_undo_group();
        let mut saved = None;
        match ascode_platform::write_atomic(&doc.path, text.as_bytes()) {
            Ok(()) => {
                doc.buffer.mark_saved();
                doc.dirty = false;
                doc.text = text;
                let path = doc.path.clone();
                self.tabs.mark_dirty(&path_to_uri(&path), false);
                self.stale_on_disk.retain(|stale| stale != &path);
                self.recent_writes
                    .push((path.clone(), std::time::Instant::now()));
                saved = Some(path);
            }
            Err(error) => {
                let message = format!("Save failed: {error}");
                self.notify(message);
            }
        }
        if let Some(path) = saved {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            self.notify(format!("Saved {name}"));
            if let Some(doc) = self.open.iter().find(|doc| doc.path == path) {
                let (language, text) = (doc.language.clone(), doc.text.clone());
                self.lsp.save(&language, &path, &text);
            }
            self.refresh_gutter(self.active);
        }
    }

    fn run_command(&mut self, id: &str) {
        let doc_index = self.active;
        let font_size = self.settings.get_i64("editor.fontSize").unwrap_or(14) as f32;
        match id {
            "workbench.action.files.save" => self.save(false),
            "workbench.action.files.saveAll" => self.save_all(),
            "ascode.action.deleteFile" | "file.delete" => self.delete_active_file(),
            "ascode.action.renameFile" | "file.rename" => self.rename_active_file(),
            "workbench.action.files.saveAs" => self.save(true),
            "workbench.action.files.openFile" | "workbench.action.quickOpen" => {
                self.open_palette(PaletteMode::Files)
            }
            "workbench.action.showCommands" | "ascode.action.commandPalette" => {
                self.open_palette(PaletteMode::Commands)
            }
            "workbench.action.gotoLine" => self.open_palette(PaletteMode::GotoLine),
            "editor.action.revealDefinition" | "editor.action.goToDefinition" => {
                self.request_definition()
            }
            "editor.action.revealReferences" | "editor.action.goToReferences" => {
                self.request_references()
            }
            "editor.action.rename" => {
                let name = self
                    .open
                    .get(self.active)
                    .map(|doc| doc.title())
                    .unwrap_or_default();
                self.palette = Some(Palette {
                    query: String::new(),
                    items: Vec::new(),
                    mode: PaletteMode::Rename,
                    selected: 0,
                });
                self.status = format!("Rename symbol in {name}");
            }
            "editor.action.formatDocument" => self.request_format(),
            "editor.emmet.expandAbbreviation" => self.expand_emmet(),
            "ai.chat" => {
                self.ai.open = !self.ai.open;
            }
            "ai.explain" => self.ai_ask(AiAsk::Explain),
            "ai.fix" => self.ai_ask(AiAsk::Fix),
            "ai.tests" => self.ai_ask(AiAsk::Tests),
            "ai.inlineSuggestion" => self.request_inline_suggestion(),
            "editor.action.addCursorsToLineEnds" => self.add_cursors_to_line_ends(),
            "merge.openMergeEditor" => {
                let index = self.active;
                self.open_merge_editor(index);
            }
            "editor.fold" => self.fold_at_caret(true),
            "editor.unfold" => self.fold_at_caret(false),
            "editor.foldAll" => self.fold_all(true),
            "editor.unfoldAll" => self.fold_all(false),
            "editor.action.smartSelect.expand" => self.smart_select(true),
            "editor.action.smartSelect.shrink" => self.smart_select(false),
            "workbench.action.gotoSymbol" => self.request_symbols(),
            "workbench.action.showAllSymbols" => self.request_workspace_symbols(),
            "editor.action.quickFix" => self.request_code_actions(),
            "editor.action.showHover" => self.request_hover(),
            "workbench.view.explorer" => self.menu_action("view.explorer"),
            "workbench.view.search" => self.menu_action("view.search"),
            "workbench.view.scm" | "scm.refreshAll" => self.menu_action("view.sourceControl"),
            "workbench.view.run" => self.menu_action("view.run"),
            "workbench.extensions.installExtension" => {
                let root = self.root.clone();
                self.browser = Some(Browser::with_purpose(root, BrowserPurpose::InstallVsix));
            }
            "workbench.view.extensions" => self.menu_action("view.extensions"),
            "workbench.view.testing" => self.menu_action("view.testing"),
            "workbench.view.projects" => self.menu_action("view.projects"),
            "test.runAll" => {
                let root = self.root.clone();
                self.testing.start_all(&root);
                self.panel = true;
                self.panel_tab = PanelTab::Output;
            }
            "test.refresh" => {
                let root = self.root.clone();
                self.testing.refresh(&root);
                self.notify("Tests rescanned");
            }
            "test.stop" => self.testing.stop(),
            "scm.push" => {
                self.show_activity(Activity::SourceControl);
                self.apply_scm_action(scm::Action::Push);
            }
            "scm.pull" => {
                self.show_activity(Activity::SourceControl);
                self.apply_scm_action(scm::Action::Pull);
            }
            "workbench.action.accounts" => self.open_accounts(),
            "workbench.action.githubSignIn" => {
                self.accounts.dialog = true;
                self.accounts.start_device_flow();
            }
            "workbench.action.about" => self.open_about(),
            "workbench.action.feedback" => self.dialog = Some(Dialog::Feedback),
            "workbench.action.showWelcome" => self.open_welcome(),
            "workbench.action.openSettings" => self.open_settings_tab(),
            "workbench.action.selectTheme" => self.open_theme_palette(),
            "workbench.action.files.addFolder" => {
                let root = self.root.clone();
                self.browser = Some(Browser::with_purpose(root, BrowserPurpose::AddFolder));
            }
            "workbench.action.files.openFolder" => {
                let root = self.root.clone();
                self.browser = Some(Browser::with_purpose(root, BrowserPurpose::OpenFolder));
            }
            "workbench.action.files.openWorkspace" => {
                let file = self.root.join(ascode_workspace::projects::WORKSPACE_FILE);
                match ascode_workspace::WorkspaceFile::load(&file) {
                    Ok(workspace) => self.apply_workspace(workspace),
                    Err(error) => self.notify(format!("Could not open workspace: {error}")),
                }
            }
            "workbench.action.files.saveWorkspace" => self.save_workspace(),
            "workbench.action.openWalkthrough" => self.open_palette(PaletteMode::Commands),
            "workbench.action.openGlobalKeybindings" => {
                self.open_settings_tab();
                if let Some(state) = self.settings_tab.as_mut() {
                    state.page = settings_view::Page::Shortcuts;
                }
            }
            "scm.refresh" | "scm.commit" | "scm.stash" => self.menu_action(id),
            "workbench.action.toggleSidebarVisibility" => self.sidebar = !self.sidebar,
            "workbench.action.togglePanel" => self.panel = !self.panel,
            "workbench.action.terminal.new" => {
                self.new_terminal();
            }
            "workbench.action.terminal.kill" => {
                let index = self.active_terminal;
                if index < self.terminals.len() {
                    let mut pane = self.terminals.remove(index);
                    pane.kill();
                    self.active_terminal = self
                        .active_terminal
                        .min(self.terminals.len().saturating_sub(1));
                }
            }
            "workbench.action.terminal.toggleTerminal" => {
                self.panel = true;
                self.panel_tab = PanelTab::Terminal;
                self.ensure_terminal();
                self.terminal_focus = true;
            }
            "workbench.action.closeActiveEditor" => self.close_tab(self.active + 1),
            "workbench.action.closeAllEditors" => {
                while !self.open.is_empty() {
                    self.close_tab(1);
                }
            }
            "workbench.action.nextEditor" => self.cycle_tab(1),
            "workbench.action.previousEditor" => self.cycle_tab(-1),
            "undo" => {
                if let Some(doc) = self.open.get_mut(doc_index) {
                    doc.buffer.undo();
                }
                self.after_buffer_edit(doc_index);
            }
            "redo" => {
                if let Some(doc) = self.open.get_mut(doc_index) {
                    doc.buffer.redo();
                }
                self.after_buffer_edit(doc_index);
            }
            "editor.action.commentLine" => {
                if let Some(doc) = self.open.get_mut(doc_index) {
                    let cursors = doc.buffer.cursors().clone();
                    let token = doc.highlighter.line_comment().to_string();
                    ops::toggle_comment(&mut doc.buffer, &cursors, &token);
                }
                self.after_buffer_edit(doc_index);
            }
            "editor.action.moveLinesUpAction" => self.line_op(ops::move_lines_up),
            "editor.action.moveLinesDownAction" => self.line_op(ops::move_lines_down),
            "editor.action.copyLinesDownAction" => self.line_op(ops::duplicate_lines),
            "editor.action.deleteLines" => self.line_op(ops::delete_lines),
            "editor.action.insertLineAfter" => self.line_op(|buffer, cursors| {
                let mut set = cursors.clone();
                set.map_positions(|p| Position::new(p.line, u32::MAX));
                ops::insert_at_cursors(buffer, &set, "\n")
            }),
            "editor.action.insertLineBefore" => self.line_op(|buffer, cursors| {
                let mut set = cursors.clone();
                set.map_positions(|p| Position::new(p.line, 0));
                ops::insert_at_cursors(buffer, &set, "\n")
            }),
            "editor.action.copyLinesUpAction" => self.line_op(ops::duplicate_lines_up),
            "editor.action.joinLines" => self.line_op(ops::join_lines),
            "editor.action.transposeLetters" => self.line_op(ops::transpose_letters),
            "editor.action.transformToUppercase" => self.case_op(ops::Case::Upper),
            "editor.action.transformToLowercase" => self.case_op(ops::Case::Lower),
            "editor.action.transformToTitlecase" => self.case_op(ops::Case::Title),
            "editor.action.sortLinesAscending" => {
                self.line_op(|buffer, cursors| ops::sort_lines(buffer, cursors, false))
            }
            "editor.action.sortLinesDescending" => {
                self.line_op(|buffer, cursors| ops::sort_lines(buffer, cursors, true))
            }
            "deleteAllLeft" => {
                self.line_op(|buffer, cursors| ops::delete_to_line_edge(buffer, cursors, false))
            }
            "deleteAllRight" => {
                self.line_op(|buffer, cursors| ops::delete_to_line_edge(buffer, cursors, true))
            }
            "editor.action.indentLines" => {
                let unit = self.indent_unit();
                self.line_op(move |buffer, cursors| ops::indent_lines(buffer, cursors, &unit, 1))
            }
            "editor.action.outdentLines" => {
                let unit = self.indent_unit();
                self.line_op(move |buffer, cursors| ops::indent_lines(buffer, cursors, &unit, -1))
            }
            "editor.action.trimTrailingWhitespace" => {
                let changed = self
                    .open
                    .get_mut(doc_index)
                    .map(|doc| ops::trim_trailing_whitespace(&mut doc.buffer))
                    .unwrap_or(false);
                if changed {
                    self.after_buffer_edit(doc_index);
                    self.notify("Trailing whitespace trimmed");
                } else {
                    self.notify("No trailing whitespace");
                }
            }
            "editor.action.insertCursorAtEndOfEachLineSelected" => {
                let mut info = None;
                if let Some(doc) = self.open.get_mut(doc_index) {
                    let cursors = doc.buffer.cursors().clone();
                    let next = ops::cursors_at_line_ends(&doc.buffer, &cursors);
                    doc.buffer.set_cursors(next);
                    let primary = doc.buffer.cursors().primary();
                    let caret = caret_of(&doc.text, primary.active.line, primary.active.character);
                    let anchor = caret_of(&doc.text, primary.anchor.line, primary.anchor.character);
                    info = Some((primary.active, caret, anchor, doc.buffer.cursors().len()));
                }
                if let Some((active, caret, anchor, count)) = info {
                    self.caret_char = caret;
                    self.pending_selection = Some((anchor, caret));
                    self.cursor = active;
                    self.status = format!("{count} cursors");
                }
            }
            "workbench.action.closeQuickOpen" => {
                self.palette = None;
                self.find.open = false;
                self.find.focus = false;
                self.completion = None;
            }
            "workbench.action.quickOpenPreviousRecentlyUsedEditor" => self.cycle_tab(-1),
            "workbench.action.closeOtherEditors" => {
                let keep = self.open.get(self.active).map(|doc| doc.path.clone());
                for index in (0..self.open.len()).rev() {
                    let same = keep.as_deref() == Some(self.open[index].path.as_path());
                    if !same {
                        self.close_tab(index + 1);
                    }
                }
            }
            "workbench.action.closeEditorsToTheRight" => {
                let first = self.active + 1;
                for index in (first..self.open.len()).rev() {
                    self.close_tab(index + 1);
                }
            }
            "ascode.action.toggleTheme" => {
                self.theme = if self.theme.kind == ascode_syntax::ThemeKind::Dark {
                    Theme::light()
                } else {
                    Theme::dark()
                };
                self.colors =
                    chrome::Colors::for_dark(self.theme.kind == ascode_syntax::ThemeKind::Dark);
                self.needs_job = true;
            }
            "ascode.action.openFolder" => {
                self.root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                self.refresh_tree();
            }
            "workbench.action.findInFiles" => {
                self.show_activity(Activity::Search);
                self.focus_search = true;
            }
            "editor.action.toggleWordWrap" => {
                self.word_wrap = !self.word_wrap;
                self.needs_job = true;
                let state = if self.word_wrap { "on" } else { "off" };
                self.notify(format!("Word wrap: {state}"));
            }
            "workbench.action.zoomIn" | "editor.action.fontZoomIn" => {
                let size = self.settings.get_i64("editor.fontSize").unwrap_or(14);
                self.settings.set(
                    "editor.fontSize",
                    serde_json::Value::from((size + 1).min(40)),
                );
                save_settings(&self.settings);
                self.needs_job = true;
            }
            "workbench.action.zoomOut" | "editor.action.fontZoomOut" => {
                let size = self.settings.get_i64("editor.fontSize").unwrap_or(14);
                self.settings.set(
                    "editor.fontSize",
                    serde_json::Value::from((size - 1).max(8)),
                );
                save_settings(&self.settings);
                self.needs_job = true;
            }
            "workbench.action.zoomReset" | "editor.action.fontZoomReset" => {
                self.settings
                    .set("editor.fontSize", serde_json::Value::from(14));
                save_settings(&self.settings);
                self.needs_job = true;
            }
            "editor.action.triggerSuggest" => {
                self.completion_forced = true;
            }
            "workbench.action.splitEditor" => self.toggle_split(),
            "actions.find" | "editor.action.startFindReplaceAction" => {
                self.find.open = true;
                self.find.focus = true;
            }
            "editor.action.nextMatchFindAction" => self.find_step(1),
            "editor.action.previousMatchFindAction" => self.find_step(-1),
            "editor.action.addSelectionToNextFindMatch" => self.select_next_occurrence(),
            "editor.action.insertCursorBelow" | "selection.cursorDown" => self.add_cursor(1),
            "editor.action.insertCursorAbove" | "selection.cursorUp" => self.add_cursor(-1),
            "selection.all" | "editor.action.selectAll" => self.select_all(),
            "removeSecondaryCursors" => self.remove_secondary_cursors(),
            "deleteWordLeft" => self.delete_word_at_cursors(false),
            "deleteWordRight" => self.delete_word_at_cursors(true),
            "editor.action.clipboardCopyAction" => self.copy_selections(false),
            "editor.action.clipboardCutAction" => self.copy_selections(true),
            "editor.action.clipboardPasteAction" => self.paste_clipboard(),
            "workbench.action.reloadWindow" => {
                self.status = "Reload needs a restart of the app".into()
            }
            other => {
                let mut outcome = ascode_ext::runtime::Outcome::Unknown;
                let mut lines = Vec::new();
                let mut edits = Vec::new();
                let document = self.open.get(self.active).map(|doc| {
                    (
                        doc.path.to_string_lossy().to_string(),
                        doc.language.clone(),
                        doc.text.clone(),
                    )
                });
                if let Some(host) = self.extension_host.as_mut() {
                    if let Some((path, language, text)) = &document {
                        let _ = host.set_active_document(path, language, text);
                    }
                    outcome = host.run(other);
                    lines = host.take_log();
                    edits = host.take_edits();
                }
                if !edits.is_empty() {
                    let edits: Vec<ascode_lsp::TextEdit> = edits
                        .iter()
                        .map(|edit| ascode_lsp::TextEdit {
                            range: ascode_lsp::Range {
                                start: ascode_lsp::Position {
                                    line: edit.start_line,
                                    character: edit.start_character,
                                },
                                end: ascode_lsp::Position {
                                    line: edit.end_line,
                                    character: edit.end_character,
                                },
                            },
                            new_text: edit.text.clone(),
                        })
                        .collect();
                    self.apply_edits_to_active(&edits);
                }
                let message = match outcome {
                    ascode_ext::runtime::Outcome::Ran => lines
                        .last()
                        .cloned()
                        .unwrap_or_else(|| format!("{other} ran")),
                    ascode_ext::runtime::Outcome::Failed => lines
                        .last()
                        .cloned()
                        .unwrap_or_else(|| format!("{other} failed; see the log")),
                    ascode_ext::runtime::Outcome::Unknown => {
                        format!("Command not wired to the UI yet: {other}")
                    }
                };
                self.notify(message);
            }
        }
        let _ = font_size;
    }

    /// Publish a buffer a command rewrote: the editor text, the caret, the
    /// highlighting job and the language server all have to hear about it.
    fn after_buffer_edit(&mut self, doc_index: usize) {
        let tab_width = self.settings.tab_size();
        let mut caret = None;
        if let Some(doc) = self.open.get_mut(doc_index) {
            doc.text = doc.buffer.text();
            doc.dirty = true;
            doc.snippet = None;
            doc.gutter_dirty = true;
            doc.gutter_touched = Some(std::time::Instant::now());
            doc.rehighlight();
            doc.refresh_conflicts();
            doc.refresh_folds(tab_width);
            doc.rebuild_display();
            let primary = doc.buffer.cursors().primary();
            let position = primary.active;
            let anchor = primary.anchor;
            caret = Some((
                caret_of(&doc.text, position.line, position.character),
                caret_of(&doc.text, anchor.line, anchor.character),
                position,
            ));
        }
        self.needs_job = true;
        self.lsp_dirty = true;
        self.lsp_change_at = Some(std::time::Instant::now());
        if let Some((active, anchor, position)) = caret {
            self.caret_char = active;
            self.pending_selection = Some((anchor, active));
            self.cursor = position;
        }
    }

    /// Open the three-way merge editor for a document that has conflicts.
    fn open_merge_editor(&mut self, doc_index: usize) {
        let Some(doc) = self.open.get(doc_index) else {
            return;
        };
        if doc.conflicts.is_empty() {
            self.notify("No merge conflicts in this file");
            return;
        }
        let title = doc.title();
        let tab = merge::MergeTab::new(title, doc.path.clone(), doc.text.clone());
        let count = tab.conflicts.len();
        self.merge_tab = Some(tab);
        self.status = format!("Merge editor: {count} conflict(s)");
    }

    /// Write a resolved merge back into its document in one undoable edit.
    fn apply_merge_result(&mut self, tab: merge::MergeTab, text: String) {
        let Some(index) = self.open.iter().position(|doc| doc.path == tab.path) else {
            self.notify("The merged file is no longer open");
            return;
        };
        let live = self.open[index].text.clone();
        let text = if live == tab.text {
            text
        } else {
            // The file changed under the editor, so replay the choices onto
            // what is there now instead of overwriting newer work.
            let (fresh, unresolved) = ascode_scm::render(&live, &tab.choices);
            if unresolved > 0 {
                self.notify("The file changed while merging; resolve the rest again");
                return;
            }
            fresh
        };
        let Some(doc) = self.open.get_mut(index) else {
            return;
        };
        let end = doc.buffer.position_at(doc.text.len());
        let edit = ascode_text::TextEdit::replace(Range::new(Position::ZERO, end), &text);
        if doc.buffer.type_edits(vec![edit]).is_err() {
            return;
        }
        self.after_buffer_edit(index);
        self.status = "Merge result applied".to_string();
    }

    /// Replace one conflict with the chosen side (or both sides) in a single
    /// undoable edit, then re-scan so the banner reflects what is left.
    fn resolve_conflict(
        &mut self,
        doc_index: usize,
        conflict: usize,
        side: Option<ascode_scm::Side>,
    ) {
        let Some(doc) = self.open.get_mut(doc_index) else {
            return;
        };
        let Some(resolved) = ascode_scm::resolve(&doc.text, conflict, side) else {
            return;
        };
        let end = doc.buffer.position_at(doc.text.len());
        let edit = ascode_text::TextEdit::replace(Range::new(Position::ZERO, end), &resolved);
        if doc.buffer.type_edits(vec![edit]).is_err() {
            return;
        }
        self.after_buffer_edit(doc_index);
        let left = self
            .open
            .get(doc_index)
            .map(|doc| doc.conflicts.len())
            .unwrap_or(0);
        self.status = if left == 0 {
            "All merge conflicts resolved".to_string()
        } else {
            format!("{left} merge conflict(s) left")
        };
    }

    /// Typing an opener over a selection wraps it instead of replacing it.
    fn wrap_selection(&mut self, active: usize, open: char) -> bool {
        let Some(doc) = self.open.get_mut(active) else {
            return false;
        };
        if doc.buffer.cursors().len() != 1 {
            return false;
        }
        let primary = doc.buffer.cursors().primary();
        let start = caret_of(&doc.text, primary.start().line, primary.start().character);
        let end = caret_of(&doc.text, primary.end().line, primary.end().character);
        let Some((edit, selection)) = editing::surround_selection(&doc.text, start, end, open)
        else {
            return false;
        };
        let range = Range::new(
            doc.buffer.position_at(byte_of(&doc.text, edit.start)),
            doc.buffer.position_at(byte_of(&doc.text, edit.end)),
        );
        if doc
            .buffer
            .type_edits(vec![ascode_text::TextEdit::replace(range, &edit.text)])
            .is_err()
        {
            return false;
        }
        self.after_buffer_edit(active);
        let Some(doc) = self.open.get_mut(active) else {
            return true;
        };
        let anchor = doc.buffer.position_at(byte_of(&doc.text, selection.0));
        let head = doc.buffer.position_at(byte_of(&doc.text, selection.1));
        doc.buffer
            .set_cursors(CursorSet::single(Selection::new(anchor, head)));
        self.caret_char = selection.1;
        self.cursor = head;
        self.pending_selection = Some(selection);
        true
    }

    /// Fold the innermost block around the caret, or unfold the innermost
    /// fold containing it.
    fn fold_at_caret(&mut self, fold: bool) {
        let line = self.cursor.line;
        self.toggle_fold_line(self.active, line, fold);
    }

    /// Fold every block, or unfold everything.
    fn fold_all(&mut self, fold: bool) {
        let active = self.active;
        let caret = self.caret_char;
        {
            let Some(doc) = self.open.get_mut(active) else {
                return;
            };
            doc.folds = if fold {
                doc.fold_candidates.clone()
            } else {
                Vec::new()
            };
            doc.folds.sort_by_key(|block| block.start);
            doc.rebuild_display();
        }
        self.needs_job = true;
        self.pending_caret = Some(caret);
    }

    /// Apply a fold toggle to `line` in document `doc_index`.
    fn toggle_fold_line(&mut self, doc_index: usize, line: u32, fold: bool) {
        let caret = self.caret_char;
        let mut changed = false;
        {
            let Some(doc) = self.open.get_mut(doc_index) else {
                return;
            };
            if fold {
                let target = doc
                    .fold_candidates
                    .iter()
                    .filter(|block| block.start <= line && line <= block.end)
                    .max_by_key(|block| block.start)
                    .copied();
                if let Some(block) = target {
                    if !doc.folds.contains(&block) {
                        doc.folds.push(block);
                        changed = true;
                    }
                }
            } else {
                let target = doc
                    .folds
                    .iter()
                    .enumerate()
                    .filter(|(_, block)| block.start <= line && line <= block.end)
                    .max_by_key(|(_, block)| block.start)
                    .map(|(index, _)| index);
                if let Some(index) = target {
                    doc.folds.remove(index);
                    changed = true;
                }
            }
            if changed {
                doc.folds.sort_by_key(|block| block.start);
                doc.rebuild_display();
            }
        }
        if changed {
            self.needs_job = true;
            self.pending_caret = Some(caret);
        }
    }

    /// Grow or shrink the primary selection by one syntactic scope.
    fn smart_select(&mut self, expand: bool) {
        let active = self.active;
        let Some(doc) = self.open.get_mut(active) else {
            return;
        };
        let primary = doc.buffer.cursors().primary();
        let anchor = caret_of(&doc.text, primary.anchor.line, primary.anchor.character);
        let head = caret_of(&doc.text, primary.active.line, primary.active.character);
        let (start, end) = (anchor.min(head), anchor.max(head));
        let next = if expand {
            ascode_text::smart::expand(&doc.text, start, end)
        } else {
            ascode_text::smart::shrink(&doc.text, start, end)
        };
        let Some((start, end)) = next else {
            return;
        };
        let anchor = doc.buffer.position_at(byte_of(&doc.text, start));
        let head = doc.buffer.position_at(byte_of(&doc.text, end));
        doc.buffer
            .set_cursors(CursorSet::single(Selection::new(anchor, head)));
        self.caret_char = end;
        self.cursor = head;
        self.pending_selection = Some((start, end));
        self.needs_job = true;
    }

    /// Replace the Emmet abbreviation ending at the caret with its markup.
    /// Only HTML-family documents have an abbreviation grammar here.
    fn expand_emmet(&mut self) {
        let active = self.active;
        let indent = self.indent_unit();
        let Some(doc) = self.open.get(active) else {
            return;
        };
        if !matches!(doc.language.as_str(), "html" | "xml") {
            self.notify("Emmet expansion works in HTML documents");
            return;
        }
        let primary = doc.buffer.cursors().primary();
        if primary.anchor != primary.active {
            self.notify("Emmet expands from a single caret");
            return;
        }
        let caret = caret_of(&doc.text, primary.active.line, primary.active.character);
        let caret_byte = byte_of(&doc.text, caret);
        let line_start = doc.text[..caret_byte]
            .rfind('\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        let line = &doc.text[line_start..caret_byte];
        let start_byte = line_start + (line.len() - line.trim_start().len());
        let abbreviation = doc.text[start_byte..caret_byte].to_string();
        let Some(expansion) = ascode_syntax::expand(&abbreviation, &indent) else {
            self.notify("Nothing before the caret looks like an Emmet abbreviation");
            return;
        };
        let start = doc.text[..start_byte].chars().count();
        self.replace_selections(&[(start, caret)], &expansion);
        self.after_buffer_edit(active);
        self.status = format!("Expanded {abbreviation}");
    }

    fn indent_unit(&self) -> String {
        if self.settings.insert_spaces() {
            " ".repeat(self.settings.tab_size().max(1))
        } else {
            "\t".to_string()
        }
    }

    fn case_op(&mut self, case: ops::Case) {
        if let Some(doc) = self.open.get_mut(self.active) {
            let cursors = doc.buffer.cursors().clone();
            let next = ops::transform_case(&mut doc.buffer, &cursors, case);
            doc.buffer.set_cursors(next);
        }
        self.after_buffer_edit(self.active);
    }

    fn line_op(&mut self, op: impl Fn(&mut TextBuffer, &CursorSet) -> CursorSet) {
        if let Some(doc) = self.open.get_mut(self.active) {
            let cursors = doc.buffer.cursors().clone();
            let next = op(&mut doc.buffer, &cursors);
            doc.buffer.set_cursors(next);
        }
        self.after_buffer_edit(self.active);
    }

    fn select_next_occurrence(&mut self) {
        let Some(doc) = self.open.get_mut(self.active) else {
            return;
        };
        let cursors = doc.buffer.cursors().clone();
        let Some(first) = cursors.items().first().copied() else {
            return;
        };
        let word = if first.is_empty() {
            doc.buffer.word_range(first.active)
        } else {
            Range::new(first.start(), first.end())
        };
        if word.is_empty() {
            return;
        }
        let needle = doc.buffer.text()
            [doc.buffer.offset_at(word.start)..doc.buffer.offset_at(word.end)]
            .to_string();
        let text = doc.buffer.text();
        let mut set = CursorSet::single(Selection::new(word.start, word.end));
        let mut search_from = doc.buffer.offset_at(word.end);
        while let Some(relative) = text[search_from..].find(&needle) {
            let start = search_from + relative;
            let end = start + needle.len();
            let selection =
                Selection::new(doc.buffer.position_at(start), doc.buffer.position_at(end));
            if !set.items().contains(&selection) {
                set.add(selection);
            }
            search_from = end;
            if set.len() >= 32 {
                break;
            }
        }
        doc.buffer.set_cursors(set);
        self.status = format!("{} occurrences selected", doc.buffer.cursors().len());
    }

    fn cycle_tab(&mut self, delta: i32) {
        if self.open.is_empty() {
            return;
        }
        let count = self.open.len() as i32;
        self.active = ((self.active as i32 + delta).rem_euclid(count)) as usize;
        self.tabs.set_active(self.active);
        self.needs_job = true;
    }

    fn open_palette(&mut self, mode: PaletteMode) {
        let items = match mode {
            PaletteMode::Commands => self
                .commands
                .palette("")
                .into_iter()
                .map(|c| (c.id.clone(), c.label()))
                .collect(),
            PaletteMode::Files => self
                .open
                .iter()
                .map(|d| (d.path.display().to_string(), d.title()))
                .chain(self.root_files())
                .collect(),
            PaletteMode::GotoLine => Vec::new(),
            PaletteMode::Language => {
                std::iter::once(("__auto".to_string(), "Auto Detect".to_string()))
                    .chain(
                        ascode_syntax::all_language_ids()
                            .into_iter()
                            .map(|id| (id.as_str().to_string(), id.display().to_string())),
                    )
                    .collect()
            }
            PaletteMode::Themes => Theme::all()
                .into_iter()
                .map(|theme| (theme.name.clone(), theme.name))
                .collect(),
            PaletteMode::Symbols
            | PaletteMode::WorkspaceSymbols
            | PaletteMode::References
            | PaletteMode::CodeActions
            | PaletteMode::Rename => Vec::new(),
        };
        self.palette = Some(Palette {
            query: String::new(),
            items,
            mode,
            selected: 0,
        });
    }

    fn root_files(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (_, tree) in &self.trees {
            collect_files(tree, &mut out, 200);
        }
        out
    }

    fn ensure_terminal(&mut self) {
        if self.terminals.is_empty() {
            let name = "Terminal 1".to_string();
            self.terminals
                .push(terminal_pane::Pane::spawn(&self.root, name));
            self.active_terminal = 0;
        }
    }

    fn new_terminal(&mut self) {
        let name = format!("Terminal {}", self.terminals.len() + 1);
        self.terminals
            .push(terminal_pane::Pane::spawn(&self.root, name));
        self.active_terminal = self.terminals.len() - 1;
        self.panel = true;
        self.panel_tab = PanelTab::Terminal;
        self.terminal_focus = true;
    }

    fn poll_terminal(&mut self) {
        for pane in &mut self.terminals {
            pane.poll();
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // Alt chords (Shift+Alt+F) also produce a text event, which would be
        // typed into the editor on the way past.
        if ctx.input(|i| i.modifiers.alt) {
            ctx.input_mut(|i| {
                i.events
                    .retain(|event| !matches!(event, egui::Event::Text(_)))
            });
        }
        // Ctrl+Space is the standard "show suggestions" chord and egui has no
        // binding for it, so it is consumed here.
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::Space)) {
            self.completion_forced = true;
        }
        // Ctrl+. is the quick-fix chord; egui names the key `Period`, so it is
        // matched here instead of through the keymap table.
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::Period)) {
            self.request_code_actions();
        }
        let events = ctx.input(|i| i.events.clone());
        let modifiers = ctx.input(|i| i.modifiers);
        // `when` clauses only mean something if the context says where the
        // keys went: the editor chords must not fire from the palette, the
        // find box or the terminal.
        let editor_focus = ctx.memory(|memory| memory.has_focus(editor_widget_id(self.active)))
            && self.palette.is_none()
            && !self.find.open
            && !self.terminal_focus;
        for event in events {
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            if !(modifiers.ctrl || modifiers.command || modifiers.alt || is_function_key(key)) {
                continue;
            }
            let mut name = String::new();
            if modifiers.ctrl || modifiers.command {
                name.push_str("ctrl+");
            }
            if modifiers.shift {
                name.push_str("shift+");
            }
            if modifiers.alt {
                name.push_str("alt+");
            }
            name.push_str(&key_name(key));
            let Ok(chord) = KeyChord::parse(&name) else {
                continue;
            };
            let mut context = ContextMap::from_pairs(&[(
                "editorFocus",
                if editor_focus { "true" } else { "false" },
            )]);
            context.set(
                "inQuickOpen",
                if self.palette.is_some() {
                    "true"
                } else {
                    "false"
                },
            );
            match self.resolver.press(&self.keymap, chord, &context) {
                Resolution::Command { command, .. } => self.run_command(&command),
                Resolution::Pending => {}
                Resolution::None => {}
            }
        }
        // egui's text widget keeps an undo history of its own, which knows
        // nothing about edits made at several cursors. The buffer's history is
        // the real one, so the widget never sees these chords. The word-delete
        // chords are dropped for the same reason: the keymap already ran them
        // at every cursor.
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                !matches!(
                    event,
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } if (modifiers.ctrl || modifiers.command)
                        && matches!(
                            key,
                            egui::Key::Z
                                | egui::Key::Y
                                | egui::Key::Backspace
                                | egui::Key::Delete
                        )
                )
            })
        });
        let _ = modifiers;
    }

    // ---------------------------------------------------------------- chrome

    /// VS Code's title bar: menus on the left, the search box in the middle,
    /// layout buttons and window controls on the right.
    fn title_bar(&mut self, ctx: &egui::Context) {
        let colors = self.colors;
        egui::TopBottomPanel::top("title-bar")
            .exact_height(TITLE_HEIGHT)
            .frame(egui::Frame::NONE.fill(colors.title_bar))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                ui.painter().hline(
                    rect.x_range(),
                    rect.bottom() - 0.5,
                    egui::Stroke::new(1.0_f32, colors.border),
                );
                let menus = ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.add_space(8.0);
                    let (mark_rect, _) =
                        ui.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
                    icons::mark(ui.painter(), mark_rect);
                    ui.add_space(6.0);
                    self.menu_bar(ui);
                });
                let menus_right = menus.response.rect.right();

                // The search box lives in whatever space the menus leave free,
                // so a narrow window never overlaps them.
                let buttons_left = rect.right() - 2.0 - (46.0 * 3.0 + 34.0 * 2.0);
                let span = (buttons_left - 8.0) - (menus_right + 8.0);
                if span < 140.0 {
                    return;
                }
                let width = (rect.width() * 0.34).clamp(140.0, 640.0).min(span);
                let search = egui::Rect::from_center_size(
                    egui::Pos2::new(
                        (menus_right + 8.0 + buttons_left - 8.0) / 2.0,
                        rect.center().y,
                    ),
                    egui::Vec2::new(width, 24.0),
                );
                let response = ui.interact(
                    search,
                    egui::Id::new("title-bar-search"),
                    egui::Sense::click(),
                );
                ui.painter().rect_filled(search, 5.0, colors.active);
                ui.painter().rect_stroke(
                    search,
                    5.0,
                    egui::Stroke::new(1.0_f32, colors.border),
                    egui::StrokeKind::Inside,
                );
                icons::paint(
                    ui.painter(),
                    egui::Rect::from_center_size(
                        egui::Pos2::new(search.left() + 14.0, search.center().y),
                        egui::Vec2::splat(13.0),
                    ),
                    icons::Icon::Search,
                    colors.muted,
                    1.0,
                );
                ui.painter().text(
                    egui::Pos2::new(search.left() + 26.0, search.center().y),
                    egui::Align2::LEFT_CENTER,
                    "Search",
                    egui::FontId::proportional(12.5),
                    colors.muted,
                );
                if response.clicked() {
                    self.open_palette(PaletteMode::Files);
                }
                if response.hovered() {
                    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                }

                // Layout toggles, and on the desktop the window controls. A
                // phone or tablet has no window to minimise, so drawing
                // minimise/maximise/close there would be a lie.
                let mut controls: Vec<(f32, icons::Icon, WindowAction)> = vec![
                    (34.0, icons::Icon::SplitEditor, WindowAction::Split),
                    (34.0, icons::Icon::Layout, WindowAction::Layout),
                ];
                if cfg!(not(target_os = "android")) {
                    controls.extend([
                        (46.0, icons::Icon::Close, WindowAction::Close),
                        (46.0, icons::Icon::Maximize, WindowAction::Maximize),
                        (46.0, icons::Icon::Minimize, WindowAction::Minimize),
                    ]);
                }
                let mut x = rect.right() - 2.0;
                for (index, (width, icon, action)) in controls.into_iter().enumerate() {
                    let area = egui::Rect::from_min_size(
                        egui::Pos2::new(x - width, rect.top()),
                        egui::Vec2::new(width, TITLE_HEIGHT),
                    );
                    x -= width;
                    let response = ui.interact(
                        area,
                        egui::Id::new(("title-bar-button", index)),
                        egui::Sense::click(),
                    );
                    if response.hovered() {
                        let fill = if matches!(action, WindowAction::Close) {
                            egui::Color32::from_rgb(0xC4, 0x2B, 0x1C)
                        } else {
                            colors.hover
                        };
                        ui.painter().rect_filled(area, 0.0, fill);
                    }
                    icons::paint(
                        ui.painter(),
                        egui::Rect::from_center_size(area.center(), egui::Vec2::splat(16.0)),
                        icon,
                        colors.text,
                        1.0,
                    );
                    if response.clicked() {
                        match action {
                            WindowAction::Close => {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close)
                            }
                            WindowAction::Maximize => {
                                let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
                            }
                            WindowAction::Minimize => {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true))
                            }
                            WindowAction::Split => self.toggle_split(),
                            WindowAction::Layout => self.sidebar = !self.sidebar,
                        }
                    }
                }
            });
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        // Eight top-level menus need roughly 560px; on a phone in portrait the
        // row runs off the window and the last menus are unreachable. The
        // command palette lists the same commands, grouped by the same
        // categories, so it becomes the menu on narrow windows.
        if ui.available_width() < 560.0 {
            if ui
                .button("Menus")
                .on_hover_text("Every command, grouped by menu")
                .clicked()
            {
                self.open_palette(PaletteMode::Commands);
            }
            return;
        }
        let colors = self.colors;
        {
            let style = ui.style_mut();
            style.spacing.button_padding = egui::Vec2::new(7.0, 3.0);
            style.spacing.menu_width = 268.0;
            style.visuals.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
            style.visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
            style.visuals.widgets.hovered.weak_bg_fill = colors.hover;
            style.visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
            style.visuals.widgets.active.weak_bg_fill = colors.hover;
            style.visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
        }
        ui.menu_button("File", |ui| {
            if menu_item(ui, "New Text File", "Ctrl+N") {
                self.new_file();
                ui.close();
            }
            if menu_item(ui, "Open File...", "Ctrl+O") {
                self.open_palette(PaletteMode::Files);
                ui.close();
            }
            if menu_item(ui, "Open Folder...", "Ctrl+K Ctrl+O") {
                self.browser = Some(Browser::with_purpose(
                    self.root.clone(),
                    BrowserPurpose::OpenFolder,
                ));
                ui.close();
            }
            if menu_item(ui, "Open Workspace...", "") {
                self.menu_action("workbench.action.files.openWorkspace");
                ui.close();
            }
            if menu_item(ui, "Add Folder to Workspace...", "") {
                self.menu_action("workbench.action.files.addFolder");
                ui.close();
            }
            if menu_item(ui, "Save Workspace", "") {
                self.menu_action("workbench.action.files.saveWorkspace");
                ui.close();
            }
            ui.separator();
            if menu_item(ui, "Save", "Ctrl+S") {
                self.menu_action("workbench.action.files.save");
                ui.close();
            }
            if menu_item(ui, "Save As...", "Ctrl+Shift+S") {
                self.menu_action("workbench.action.files.saveAs");
                ui.close();
            }
            ui.separator();
            if menu_item(ui, "Close Editor", "Ctrl+W") {
                self.close_tab(if self.show_welcome {
                    0
                } else {
                    self.active + 1
                });
                ui.close();
            }
            if menu_item(ui, "Exit", "") {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
        ui.menu_button("Edit", |ui| {
            for (label, shortcut, id) in [
                ("Undo", "Ctrl+Z", "undo"),
                ("Redo", "Ctrl+Y", "redo"),
                ("Find", "Ctrl+F", "view.search"),
                (
                    "Find in Files",
                    "Ctrl+Shift+F",
                    "workbench.action.findInFiles",
                ),
                ("Replace", "Ctrl+H", "view.search"),
            ] {
                if menu_item(ui, label, shortcut) {
                    self.menu_action(id);
                    ui.close();
                }
            }
        });
        ui.menu_button("Selection", |ui| {
            for (label, shortcut, id) in [
                ("Select All", "Ctrl+A", "selection.all"),
                ("Add Cursor Above", "Ctrl+Alt+Up", "selection.cursorUp"),
                ("Add Cursor Below", "Ctrl+Alt+Down", "selection.cursorDown"),
                (
                    "Select Next Occurrence",
                    "Ctrl+D",
                    "editor.action.addSelectionToNextFindMatch",
                ),
                (
                    "Remove Secondary Cursors",
                    "Escape",
                    "removeSecondaryCursors",
                ),
            ] {
                if menu_item(ui, label, shortcut) {
                    self.menu_action(id);
                    ui.close();
                }
            }
        });
        ui.menu_button("View", |ui| {
            if menu_item(ui, "Command Palette...", "Ctrl+Shift+P") {
                self.menu_action("workbench.action.showCommands");
                ui.close();
            }
            ui.separator();
            for (label, id) in [
                ("Explorer", "view.explorer"),
                ("Search", "view.search"),
                ("Source Control", "view.sourceControl"),
                ("Run", "view.run"),
                ("Testing", "view.testing"),
                ("Projects", "view.projects"),
                ("Extensions", "view.extensions"),
            ] {
                if menu_item(ui, label, "") {
                    self.menu_action(id);
                    ui.close();
                }
            }
            ui.separator();
            for (label, shortcut, id) in [
                ("Problems", "", "view.problems"),
                ("Output", "", "view.output"),
                (
                    "Terminal",
                    "Ctrl+`",
                    "workbench.action.terminal.toggleTerminal",
                ),
            ] {
                if menu_item(ui, label, shortcut) {
                    self.menu_action(id);
                    ui.close();
                }
            }
            ui.separator();
            if menu_item(ui, "Appearance: Toggle Theme", "") {
                self.menu_action("ascode.action.toggleTheme");
                ui.close();
            }
            if menu_item(ui, "Toggle Sidebar", "Ctrl+B") {
                self.menu_action("workbench.action.toggleSidebarVisibility");
                ui.close();
            }
        });
        ui.menu_button("Go", |ui| {
            for (label, shortcut, id) in [
                ("Go to File...", "Ctrl+P", "workbench.action.quickOpen"),
                (
                    "Go to Symbol in Workspace...",
                    "Ctrl+T",
                    "workbench.action.showAllSymbols",
                ),
                (
                    "Go to Line/Column...",
                    "Ctrl+G",
                    "workbench.action.gotoLine",
                ),
                ("Next Editor", "Ctrl+Tab", "workbench.action.nextEditor"),
                (
                    "Previous Editor",
                    "Ctrl+Shift+Tab",
                    "workbench.action.previousEditor",
                ),
            ] {
                if menu_item(ui, label, shortcut) {
                    self.menu_action(id);
                    ui.close();
                }
            }
        });
        ui.menu_button("Run", |ui| {
            for (label, shortcut) in [
                ("Start Debugging", "F5"),
                ("Run Without Debugging", "Ctrl+F5"),
            ] {
                if menu_item(ui, label, shortcut) {
                    self.status = "No debug adapter is configured for this workspace".into();
                    ui.close();
                }
            }
        });
        ui.menu_button("Terminal", |ui| {
            if menu_item(ui, "New Terminal", "Ctrl+Shift+`") {
                self.menu_action("workbench.action.terminal.toggleTerminal");
                ui.close();
            }
            if menu_item(ui, "Toggle Terminal", "Ctrl+`") {
                self.menu_action("workbench.action.togglePanel");
                ui.close();
            }
        });
        ui.menu_button("Preferences", |ui| {
            for (label, shortcut, id) in [
                ("Settings", "Ctrl+,", "workbench.action.openSettings"),
                (
                    "Keyboard Shortcuts",
                    "Ctrl+K Ctrl+S",
                    "workbench.action.openGlobalKeybindings",
                ),
                (
                    "Color Theme...",
                    "Ctrl+K Ctrl+T",
                    "workbench.action.selectTheme",
                ),
                ("Accounts", "", "workbench.action.accounts"),
                ("Sign in to GitHub", "", "workbench.action.githubSignIn"),
            ] {
                if menu_item(ui, label, shortcut) {
                    self.menu_action(id);
                    ui.close();
                }
            }
        });
        ui.menu_button("Help", |ui| {
            for (label, shortcut, id) in [
                ("Welcome", "", "help.welcome"),
                ("Walkthroughs...", "", "workbench.action.openWalkthrough"),
                (
                    "Keyboard Shortcuts",
                    "Ctrl+K Ctrl+S",
                    "workbench.action.openGlobalKeybindings",
                ),
                ("Provide Feedback", "", "workbench.action.feedback"),
                ("About AsCode", "", "help.about"),
            ] {
                if menu_item(ui, label, shortcut) {
                    self.menu_action(id);
                    ui.close();
                }
            }
        });
    }

    /// Menu entries that are not plain commands.
    fn menu_action(&mut self, id: &str) {
        match id {
            "file.new" => self.new_file(),
            "git.clone" => self.dialog = Some(Dialog::Clone),
            "file.openFolder" => self.menu_action("workbench.action.files.openFolder"),
            "view.explorer" => self.show_activity(Activity::Explorer),
            "view.search" => {
                self.show_activity(Activity::Search);
                self.focus_search = true;
            }
            "view.sourceControl" => {
                self.show_activity(Activity::SourceControl);
                self.scm.refresh();
            }
            "scm.refresh" => {
                self.show_activity(Activity::SourceControl);
                self.scm.refresh();
                self.status = format!("{} change(s)", self.scm.change_count());
            }
            "scm.commit" => {
                self.show_activity(Activity::SourceControl);
                self.apply_scm_action(scm::Action::Commit);
            }
            "scm.stash" => {
                self.show_activity(Activity::SourceControl);
                self.apply_scm_action(scm::Action::Stash);
            }
            "scm.refreshAll" => {
                self.show_activity(Activity::SourceControl);
                self.scm.refresh();
            }
            "view.testing" => {
                self.show_activity(Activity::Testing);
                self.testing.refresh(&self.root.clone());
            }
            "view.run" => {
                self.show_activity(Activity::Run);
                self.run.refresh(&self.root.clone(), &self.settings);
            }
            "view.projects" => {
                self.show_activity(Activity::Projects);
                self.project_view.refresh(&self.folders.clone());
            }
            "view.extensions" => self.show_activity(Activity::Extensions),
            "view.problems" => {
                self.panel = true;
                self.panel_tab = PanelTab::Problems;
            }
            "view.output" => {
                self.panel = true;
                self.panel_tab = PanelTab::Output;
            }
            "selection.all" | "editor.action.selectAll" => self.select_all(),
            "selection.cursorUp" => self.add_cursor(-1),
            "selection.cursorDown" => self.add_cursor(1),
            "help.welcome" => {
                self.welcome_tab = true;
                self.show_welcome = true;
            }
            "help.readme" => {
                let readme = self.root.join("README.md");
                if readme.is_file() {
                    self.open_path(&readme);
                } else {
                    self.status = "This workspace has no README.md".into();
                }
            }
            "help.about" | "workbench.action.about" => self.open_about(),
            "workbench.action.feedback" => self.dialog = Some(Dialog::Feedback),
            "workbench.action.accounts" => self.open_accounts(),
            "workbench.action.githubSignIn" => {
                self.accounts.dialog = true;
                self.accounts.start_device_flow();
            }
            "workbench.action.showWelcome" => self.open_welcome(),
            "workbench.action.openWalkthrough" => self.open_palette(PaletteMode::Commands),
            "workbench.action.selectTheme" => self.open_theme_palette(),
            "workbench.action.openSettings" => self.open_settings_tab(),
            "workbench.action.openGlobalKeybindings" => {
                self.open_settings_tab();
                if let Some(state) = self.settings_tab.as_mut() {
                    state.page = settings_view::Page::Shortcuts;
                }
            }
            "workbench.action.files.addFolder" => {
                let root = self.root.clone();
                self.browser = Some(Browser::with_purpose(root, BrowserPurpose::AddFolder));
            }
            "workbench.action.files.openFolder" => {
                let root = self.root.clone();
                self.browser = Some(Browser::with_purpose(root, BrowserPurpose::OpenFolder));
            }
            "workbench.action.files.openWorkspace" => {
                let file = self.root.join(ascode_workspace::projects::WORKSPACE_FILE);
                match ascode_workspace::WorkspaceFile::load(&file) {
                    Ok(workspace) => self.apply_workspace(workspace),
                    Err(error) => self.notify(format!("Could not open workspace: {error}")),
                }
            }
            "workbench.action.files.saveWorkspace" => self.save_workspace(),
            other => self.run_command(other),
        }
    }

    /// Run one source-control action, then refresh the view from git. Every
    /// git mutation funnels through here so the sidebar can never drift.
    fn apply_scm_action(&mut self, action: scm::Action) {
        match action {
            scm::Action::Init => {
                match ascode_scm::Repo::init(&self.root) {
                    Ok(repo) => {
                        self.scm = scm::ScmState::from_repo(&self.root, Some(repo));
                        self.status = "Initialized a git repository".into();
                    }
                    Err(error) => self.status = format!("git init failed: {error}"),
                }
                return;
            }
            scm::Action::SelectRepo(index) => {
                self.scm.select_repo(index);
                return;
            }
            scm::Action::Rescan => {
                self.scm = scm::ScmState::new(&self.root);
                return;
            }
            _ => {}
        }
        let Some(repo) = self.scm.repo.clone() else {
            self.status = "This workspace is not a git repository".into();
            return;
        };
        let result: Result<String, String> = (|| match action {
            // Handled above, before this match needed a repository.
            scm::Action::Init | scm::Action::SelectRepo(_) | scm::Action::Rescan => {
                Ok(String::new())
            }
            scm::Action::Stage(paths) => {
                let count = paths.len();
                repo.stage(&paths).map_err(|e| e.to_string())?;
                Ok(format!("Staged {count} file(s)"))
            }
            scm::Action::Unstage(paths) => {
                let count = paths.len();
                repo.unstage(&paths).map_err(|e| e.to_string())?;
                Ok(format!("Unstaged {count} file(s)"))
            }
            scm::Action::Discard { tracked, untracked } => {
                let count = tracked.len() + untracked.len();
                repo.discard(&tracked, &untracked)
                    .map_err(|e| e.to_string())?;
                Ok(format!("Discarded changes in {count} file(s)"))
            }
            scm::Action::Commit => {
                let message = self.scm.message.trim().to_string();
                let amend = self.scm.amend;
                let hash = repo.commit(&message, amend).map_err(|e| e.to_string())?;
                self.scm.message.clear();
                Ok(format!("Committed {hash}"))
            }
            scm::Action::Checkout(branch) => {
                repo.checkout(&branch).map_err(|e| e.to_string())?;
                Ok(format!("Checked out {branch}"))
            }
            scm::Action::CreateBranch(name) => {
                repo.create_branch(&name).map_err(|e| e.to_string())?;
                self.scm.new_branch = None;
                Ok(format!("Created branch {name}"))
            }
            scm::Action::Stash => {
                repo.stash_push(Some("AsCode stash"))
                    .map_err(|e| e.to_string())?;
                Ok("Stashed all changes".into())
            }
            scm::Action::StashPop(index) => {
                repo.stash_pop(index).map_err(|e| e.to_string())?;
                Ok("Restored stash".into())
            }
            scm::Action::StageHunk { path, hunk } => {
                let tab = self.diff_tab.as_ref().ok_or("no diff is open")?;
                let reverse = tab.staged;
                let rev = tab.rev.clone();
                let file = tab
                    .diff
                    .files
                    .iter()
                    .find(|file| file.display_path() == path)
                    .cloned()
                    .ok_or_else(|| format!("{path} is not in this diff"))?;
                repo.apply_hunks(&file, &[hunk], reverse)
                    .map_err(|error| error.to_string())?;
                let reopened = scm::open_diff(Some(&repo), Some(&path), reverse, rev.as_deref())?;
                self.diff_tab = Some(reopened);
                self.show_diff = true;
                if let Some(index) = self
                    .open
                    .iter()
                    .position(|doc| doc.path == self.root.join(&path))
                {
                    self.refresh_gutter(index);
                }
                Ok(if reverse {
                    "Unstaged hunk".to_string()
                } else {
                    "Staged hunk".to_string()
                })
            }
            scm::Action::ShowDiff { path, staged } => {
                let tab = scm::open_diff(Some(&repo), Some(&path), staged, None)?;
                self.diff_tab = Some(tab);
                self.show_diff = true;
                self.show_welcome = false;
                Ok(String::new())
            }
            scm::Action::ShowCommit(hash) => {
                let tab = scm::open_diff(Some(&repo), None, false, Some(&hash))?;
                self.diff_tab = Some(tab);
                self.show_diff = true;
                self.show_welcome = false;
                Ok(String::new())
            }
            scm::Action::OpenFile(path) => {
                let full = self.root.join(&path);
                if full.is_file() {
                    self.open_path(&full);
                    self.show_diff = false;
                    Ok(String::new())
                } else {
                    Err(format!("{path} was deleted"))
                }
            }
            scm::Action::Push => {
                let Some(token) = self.accounts.token() else {
                    return Err("Sign in to GitHub to push".to_string());
                };
                let url = repo
                    .remote_url()
                    .ok_or_else(|| "This repository has no origin remote".to_string())?;
                let target = ascode_auth::authenticated_remote(&url, &token);
                repo.push(Some(&target))
                    .map_err(|error| error.to_string())
                    .inspect(|_| self.facts.commit_made = true)
            }
            scm::Action::Pull => repo.pull().map_err(|error| error.to_string()),
            scm::Action::Refresh => Ok(String::new()),
        })();
        self.scm.refresh();
        match result {
            Ok(message) if !message.is_empty() => self.status = message,
            Ok(_) => {}
            Err(error) => {
                self.status = error.clone();
                self.scm.error = Some(error);
            }
        }
    }

    fn show_activity(&mut self, activity: Activity) {
        self.activity = activity;
        self.sidebar = true;
    }

    fn new_file(&mut self) {
        let mut browser = Browser::open(self.root.clone());
        browser.new_name = "untitled.md".into();
        browser.focus_new = true;
        self.browser = Some(browser);
    }

    /// Write every dirty document back to disk.
    fn save_all(&mut self) {
        let dirty: Vec<PathBuf> = self
            .open
            .iter()
            .filter(|doc| doc.dirty)
            .map(|doc| doc.path.clone())
            .collect();
        if dirty.is_empty() {
            self.notify("Nothing to save");
            return;
        }
        for path in &dirty {
            if let Some(index) = self.open.iter().position(|doc| doc.path == *path) {
                self.active = index;
                self.save(false);
            }
        }
        self.notify(format!("Saved {} file(s)", dirty.len()));
    }

    fn close_tab(&mut self, slot: usize) {
        if slot == 0 {
            self.welcome_tab = false;
            self.show_welcome = false;
            return;
        }
        if self.diff_tab.is_some() && slot == self.open.len() + 1 {
            self.diff_tab = None;
            self.show_diff = false;
            if !self.open.is_empty() {
                self.active = self.active.min(self.open.len() - 1);
            }
            return;
        }
        let index = slot - 1;
        if index >= self.open.len() {
            return;
        }
        let doc = self.open.remove(index);
        self.lsp.close(&doc.language, &doc.path);
        self.tabs.close(&doc.uri);
        if self.open.is_empty() {
            self.active = 0;
            if self.welcome_tab {
                self.show_welcome = true;
            }
        } else {
            self.active = self.active.min(self.open.len() - 1);
            self.show_welcome = false;
        }
        self.needs_job = true;
    }

    /// The activity bar: one icon per side bar view, settings at the bottom.
    fn activity_bar(&mut self, ctx: &egui::Context) {
        let colors = self.colors;
        egui::SidePanel::left("activity-bar")
            .exact_width(ACTIVITY_WIDTH)
            .resizable(false)
            .frame(egui::Frame::NONE.fill(colors.activity_bar))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                ui.add_space(6.0);
                for activity in [
                    Activity::Explorer,
                    Activity::Search,
                    Activity::SourceControl,
                    Activity::Run,
                    Activity::Testing,
                    Activity::Projects,
                    Activity::Extensions,
                ] {
                    let selected = self.activity == activity && self.sidebar;
                    let (rect, response) = ui.allocate_exact_size(
                        egui::Vec2::new(ACTIVITY_WIDTH, 46.0),
                        egui::Sense::click(),
                    );
                    if response.hovered() {
                        ui.painter().rect_filled(rect, 0.0, colors.hover);
                    }
                    if selected {
                        ui.painter().rect_filled(
                            egui::Rect::from_min_size(
                                egui::Pos2::new(rect.left(), rect.top() + 8.0),
                                egui::Vec2::new(2.0, rect.height() - 16.0),
                            ),
                            0.0,
                            colors.text,
                        );
                    }
                    let color = if selected { colors.text } else { colors.muted };
                    icons::paint(
                        ui.painter(),
                        egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(24.0)),
                        activity.icon(),
                        color,
                        1.2,
                    );
                    if response.clicked() {
                        if selected {
                            self.sidebar = false;
                        } else {
                            self.show_activity(activity);
                        }
                    }
                    response.on_hover_text(activity.tooltip());
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    ui.add_space(6.0);
                    // Manage and Accounts are menus, not decorations.
                    let (rect, response) = ui.allocate_exact_size(
                        egui::Vec2::new(ACTIVITY_WIDTH, 42.0),
                        egui::Sense::click(),
                    );
                    if response.hovered() {
                        ui.painter().rect_filled(rect, 0.0, colors.hover);
                    }
                    icons::paint(
                        ui.painter(),
                        egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(22.0)),
                        icons::Icon::Account,
                        colors.muted,
                        1.2,
                    );
                    let mut account_action = None;
                    egui::Popup::menu(&response).show(|ui| {
                        ui.set_min_width(220.0);
                        match self.accounts.account() {
                            Some(account) => {
                                ui.label(
                                    egui::RichText::new(format!("Signed in as {}", account.login))
                                        .size(12.0)
                                        .color(colors.text),
                                );
                                if ui.button("Manage account…").clicked() {
                                    account_action = Some("accounts");
                                }
                                if ui.button("Sign out of GitHub").clicked() {
                                    account_action = Some("signout");
                                }
                            }
                            None => {
                                ui.label(
                                    egui::RichText::new("No account signed in")
                                        .size(12.0)
                                        .color(colors.muted),
                                );
                                if ui.button("Sign in to GitHub…").clicked() {
                                    account_action = Some("accounts");
                                }
                                if ui.button("Copy OAuth callback URL").clicked() {
                                    account_action = Some("callback");
                                }
                            }
                        }
                    });
                    response.on_hover_text("Accounts");
                    if let Some(action) = account_action {
                        match action {
                            "signout" => {
                                self.accounts.sign_out();
                                self.facts.github_connected = false;
                                self.notify("Signed out of GitHub");
                            }
                            "callback" => {
                                let url = ascode_auth::redirect_url();
                                ui.ctx().copy_text(url.clone());
                                clipboard::write(&url);
                                self.notify("OAuth callback URL copied");
                            }
                            _ => self.open_accounts(),
                        }
                    }

                    let (rect, response) = ui.allocate_exact_size(
                        egui::Vec2::new(ACTIVITY_WIDTH, 42.0),
                        egui::Sense::click(),
                    );
                    if response.hovered() {
                        ui.painter().rect_filled(rect, 0.0, colors.hover);
                    }
                    icons::paint(
                        ui.painter(),
                        egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(22.0)),
                        icons::Icon::Settings,
                        colors.muted,
                        1.2,
                    );
                    let mut manage_action = None;
                    egui::Popup::menu(&response).show(|ui| {
                        ui.set_min_width(240.0);
                        for (label, id) in [
                            ("Command Palette…", "palette"),
                            ("Settings", "settings"),
                            ("Keyboard Shortcuts", "keybindings"),
                            ("Themes", "themes"),
                            ("Extensions", "extensions"),
                            ("Welcome", "welcome"),
                            ("Save Workspace", "save-workspace"),
                            ("Check for Updates", "updates"),
                            ("About AsCode", "about"),
                            ("Provide Feedback", "feedback"),
                        ] {
                            if ui.button(label).clicked() {
                                manage_action = Some(id);
                            }
                        }
                    });
                    response.on_hover_text("Manage");
                    if let Some(action) = manage_action {
                        match action {
                            "palette" => self.open_palette(PaletteMode::Commands),
                            "settings" => self.open_settings_tab(),
                            "keybindings" => {
                                self.open_settings_tab();
                                if let Some(state) = self.settings_tab.as_mut() {
                                    state.page = settings_view::Page::Shortcuts;
                                }
                            }
                            "themes" => self.open_theme_palette(),
                            "extensions" => self.show_activity(Activity::Extensions),
                            "welcome" => self.open_welcome(),
                            "save-workspace" => self.save_workspace(),
                            "updates" => {
                                self.notify(format!(
                                    "AsCode {VERSION} is the newest build in this channel"
                                ));
                            }
                            "about" => self.open_about(),
                            "feedback" => self.dialog = Some(Dialog::Feedback),
                            _ => {}
                        }
                    }
                });
            });
    }

    fn side_bar(&mut self, ctx: &egui::Context) {
        if !self.sidebar {
            return;
        }
        let colors = self.colors;
        // `available_rect` is what is left after the activity bar was added
        // this frame; `content_rect` still covers the whole window.
        let screen = ctx.available_rect().width();
        // A phone shows one pane at a time: the explorer takes the whole
        // width, and tapping a file (or the activity icon) hands it back to
        // the editor. A 220px panel beside a 170px editor is unusable.
        if self.narrow {
            self.side_bar_phone(ctx);
            return;
        }
        let default_width: f32 = if screen < 900.0 { 230.0 } else { 280.0 };
        // A view with one long unbreakable line (the Run view's help text)
        // used to stretch the panel to most of a phone screen; clamp it to the
        // window instead of a fixed 520.
        let max_width = (screen * 0.55).clamp(220.0, 520.0);
        egui::SidePanel::left("side-bar")
            .resizable(true)
            .default_width(default_width.min(max_width))
            .width_range(180.0..=max_width)
            .max_width(max_width)
            .frame(egui::Frame::NONE.fill(colors.side_bar))
            .show(ctx, |ui| {
                self.side_bar_body(ui);
            });
    }

    /// The explorer, full width, when the window is phone sized.
    fn side_bar_phone(&mut self, ctx: &egui::Context) {
        let colors = self.colors;
        let width = ctx.available_rect().width();
        egui::SidePanel::left("side-bar")
            .resizable(false)
            .exact_width(width)
            .frame(egui::Frame::NONE.fill(colors.side_bar))
            .show(ctx, |ui| {
                self.side_bar_body(ui);
            });
    }

    fn side_bar_body(&mut self, ui: &mut egui::Ui) {
        let colors = self.colors;
        {
            {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(self.activity.title())
                            .size(11.0)
                            .color(colors.muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(6.0);
                        let response = chrome::icon_button(
                            ui,
                            icons::Icon::Ellipsis,
                            22.0,
                            colors.muted,
                            colors.hover,
                        );
                        let mut action = None;
                        egui::Popup::menu(&response).show(|ui| {
                            for (label, id) in self.view_menu_items() {
                                if ui.button(label).clicked() {
                                    action = Some(id);
                                }
                            }
                        });
                        if let Some(id) = action {
                            self.run_view_action(id);
                        }
                    });
                });
                ui.add_space(4.0);
                ui.painter().hline(
                    ui.max_rect().x_range(),
                    ui.cursor().top(),
                    egui::Stroke::new(1.0_f32, colors.border),
                );
                match self.activity {
                    Activity::Explorer => self.explorer_view(ui),
                    Activity::Search => self.search_view(ui),
                    Activity::SourceControl => {
                        self.scm.signed_in = self.accounts.credential.is_some();
                        self.scm.refresh_if_stale(std::time::Duration::from_secs(5));
                        let action = scm::view(ui, &mut self.scm, &colors);
                        if let Some(action) = action {
                            self.apply_scm_action(action);
                        }
                    }
                    Activity::Run => {
                        let root = self.root.clone();
                        self.run.ensure_loaded(&root, &self.settings);
                        let action = run::view(ui, &mut self.run, &root, &colors);
                        self.apply_run_action(action);
                    }
                    Activity::Testing => {
                        let root = self.root.clone();
                        self.testing.ensure_loaded(&root);
                        let action = testing::view(ui, &mut self.testing, &colors);
                        self.apply_testing_action(action);
                    }
                    Activity::Projects => {
                        let folders = self.folders.clone();
                        self.project_view.ensure(&folders);
                        let action = projects::view(ui, &mut self.project_view, &folders, &colors);
                        self.apply_projects_action(action);
                    }
                    Activity::Extensions => {
                        self.extensions.ensure_loaded(&self.settings);
                        let action = extensions::view(ui, &mut self.extensions, &colors);
                        self.apply_extensions_action(action);
                    }
                }
            }
        }
    }

    /// Items in the side bar's `…` menu, per view.
    fn view_menu_items(&self) -> Vec<(&'static str, &'static str)> {
        match self.activity {
            Activity::Explorer => vec![
                ("New File…", "new-file"),
                ("New Folder…", "new-folder"),
                ("Rename File…", "rename-file"),
                ("Delete File…", "delete-file"),
                ("Refresh Explorer", "refresh"),
                ("Add Folder to Workspace…", "add-folder"),
                ("Save Workspace", "save-workspace"),
                ("Collapse Folders", "collapse"),
            ],
            Activity::Search => vec![("Refresh Results", "refresh"), ("Clear Results", "clear")],
            Activity::SourceControl => vec![
                ("Refresh", "refresh"),
                ("Commit Staged", "commit"),
                ("Stash Changes", "stash"),
            ],
            Activity::Testing => vec![
                ("Run All Tests", "run-all"),
                ("Refresh Tests", "refresh"),
                ("Clear Results", "clear"),
            ],
            Activity::Projects => vec![
                ("Add Folder…", "add-folder"),
                ("Save Workspace", "save-workspace"),
                ("Refresh", "refresh"),
            ],
            Activity::Run | Activity::Extensions => {
                vec![("Open Settings", "settings"), ("Show Welcome", "welcome")]
            }
        }
    }

    fn run_view_action(&mut self, id: &'static str) {
        match id {
            "new-file" => {
                let root = self.root.clone();
                self.create_entry(&root, false);
            }
            "new-folder" => {
                let root = self.root.clone();
                self.create_entry(&root, true);
            }
            "rename-file" => self.rename_active_file(),
            "delete-file" => self.delete_active_file(),
            "refresh" => {
                self.refresh_tree();
                self.project_view.refresh(&self.folders.clone());
                self.testing.refresh(&self.root.clone());
                self.notify("Refreshed");
            }
            "add-folder" => {
                let root = self.root.clone();
                self.browser = Some(Browser::with_purpose(root, BrowserPurpose::AddFolder));
            }
            "save-workspace" => self.save_workspace(),
            "collapse" => {
                self.status = "Folders collapsed".into();
            }
            "clear" => {
                self.search_results.clear();
                self.testing.results.clear();
                self.notify("Cleared");
            }
            "commit" => self.run_command("scm.commit"),
            "stash" => self.run_command("scm.stash"),
            "run-all" => {
                let root = self.root.clone();
                self.testing.start_all(&root);
            }
            "settings" => self.open_settings_tab(),
            "welcome" => self.open_welcome(),
            _ => {}
        }
    }

    fn apply_testing_action(&mut self, action: testing::Action) {
        match action {
            testing::Action::None => {}
            testing::Action::Open { path, line } => {
                self.open_path(&path);
                self.goto_line(line);
            }
            testing::Action::Refreshed => {
                let root = self.root.clone();
                self.testing.refresh(&root);
                self.notify("Tests rescanned");
            }
            testing::Action::RunAll => {
                let root = self.root.clone();
                self.testing.start_all(&root);
                self.panel = true;
                self.panel_tab = PanelTab::Output;
            }
            testing::Action::RunOne(index) => {
                let root = self.root.clone();
                self.testing.start_suite(&root, index);
                self.panel = true;
                self.panel_tab = PanelTab::Output;
            }
            testing::Action::Stop => self.testing.stop(),
        }
    }

    fn apply_run_action(&mut self, action: run::Action) {
        match action {
            run::Action::None => {}
            run::Action::Start(index) => {
                let root = self.root.clone();
                match self.run.start(&root, index) {
                    Ok(()) => {
                        self.panel = true;
                        self.panel_tab = PanelTab::Output;
                        self.output.push(format!(
                            "Starting {} in {}",
                            self.run
                                .configs
                                .get(index)
                                .map(|config| config.command_line())
                                .unwrap_or_default(),
                            root.display()
                        ));
                    }
                    Err(error) => self.notify(error),
                }
            }
            run::Action::Stop => {
                self.run.stop();
                self.notify("Stopped");
            }
            run::Action::Refresh => {
                let root = self.root.clone();
                self.run.refresh(&root, &self.settings);
                self.notify("Run configurations refreshed");
            }
        }
    }

    fn apply_extensions_action(&mut self, action: extensions::Action) {
        match action {
            extensions::Action::None => {}
            extensions::Action::Refresh => {
                self.extensions.refresh(&self.settings);
                self.notify("Language servers re-checked");
            }
            extensions::Action::Save(edited) => {
                let mut args = std::collections::BTreeMap::new();
                for row in &self.extensions.rows {
                    args.insert(row.language.clone(), row.args.clone());
                }
                let value = extensions::settings_value(&edited, &args);
                let mut next = self.settings.clone();
                next.set("lsp.servers", value);
                self.apply_settings(next);
                self.extensions.refresh(&self.settings);
                self.lsp = lsp::LspManager::new(&self.root, &self.settings.clone());
                self.notify("Server commands saved");
            }
        }
    }

    fn apply_projects_action(&mut self, action: projects::Action) {
        match action {
            projects::Action::None => {}
            projects::Action::Open(path) => self.open_folder(&path),
            projects::Action::AddFolder => {
                let root = self.root.clone();
                self.browser = Some(Browser::with_purpose(root, BrowserPurpose::AddFolder));
            }
            projects::Action::Remove(index) => {
                if self.folders.len() > 1 && index < self.folders.len() {
                    let removed = self.folders.remove(index);
                    self.refresh_tree();
                    self.watch_workspace();
                    self.project_view.refresh(&self.folders.clone());
                    self.notify(format!("Removed {} from the workspace", removed.name));
                }
            }
            projects::Action::SaveWorkspace => self.save_workspace(),
            projects::Action::Forget(path) => {
                self.recent_projects.remove(&path);
                self.project_view.recent.remove(&path);
                let value = self.recent_projects.to_json();
                self.remember_setting("workbench.recentProjects", value);
            }
            projects::Action::Refresh => {
                self.project_view.refresh(&self.folders.clone());
            }
        }
    }

    /// Open the settings tab, keeping the current file open.
    fn open_settings_tab(&mut self) {
        if self.settings_tab.is_none() {
            self.settings_tab = Some(settings_view::State::new(&self.settings));
        }
        self.show_welcome = false;
        self.walkthrough = None;
        self.facts.settings_opened = true;
    }

    /// Background work: sign-in polling, test output, and repaints while
    /// either is in flight.
    /// The selected text of the active document, if there is a selection.
    fn selection_text(&self) -> Option<String> {
        let doc = self.open.get(self.active)?;
        let selection = doc.buffer.cursors().primary();
        if selection.is_empty() {
            return None;
        }
        let a = caret_of(
            &doc.text,
            selection.start().line,
            selection.start().character,
        );
        let b = caret_of(&doc.text, selection.end().line, selection.end().character);
        let (from, to) = (byte_of(&doc.text, a.min(b)), byte_of(&doc.text, a.max(b)));
        doc.text.get(from..to).map(|text| text.to_string())
    }

    /// Build a prompt for a quick action and run it.
    fn ai_ask(&mut self, kind: AiAsk) {
        self.ai.open = true;
        let selection = self.selection_text().unwrap_or_default();
        let prompt = match (kind, selection.trim()) {
            (AiAsk::Explain, "") => "Explain the file I have open.".to_string(),
            (AiAsk::Explain, code) => format!("Explain this selection:\n```\n{code}\n```"),
            (AiAsk::Fix, "") => "Find and fix the problems in the file I have open.".to_string(),
            (AiAsk::Fix, code) => {
                format!("Find and fix the problems in this selection:\n```\n{code}\n```")
            }
            (AiAsk::Tests, "") => "Write tests for the code in the file I have open.".to_string(),
            (AiAsk::Tests, code) => format!("Write tests for this selection:\n```\n{code}\n```"),
        };
        let prompt = match self.open.get(self.active) {
            Some(doc) => format!(
                "{prompt}\n\nThe file is {}. Use the tools to read it before answering.",
                doc.path
                    .strip_prefix(&self.root)
                    .unwrap_or(&doc.path)
                    .display()
            ),
            None => prompt,
        };
        self.ai_send(prompt);
    }

    /// Start one agent turn on a worker thread.
    fn ai_send(&mut self, prompt: String) {
        let text = prompt.trim().to_string();
        // One turn at a time: a second worker would orphan the first one's
        // channels while it waits for an approval that can no longer arrive.
        if text.is_empty() || self.ai.busy {
            return;
        }
        self.ai.open = true;
        self.ai.error = None;
        if !self.ai_config.configured() {
            self.notify("Set ASCODE_AI_API_KEY (or point ai.baseUrl at a local server) first");
            return;
        }
        self.ai.push_user(&text);
        self.ai.busy = true;
        self.ai.phase = "thinking".to_string();
        self.ai.input.clear();
        self.ai.cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel = self.ai.cancel.clone();
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        let (decision_tx, decision_rx) = std::sync::mpsc::channel();
        self.ai.events = Some(event_rx);
        self.ai.decision = Some(decision_tx);
        let client = ascode_ai::Client::new(self.ai_config.clone());
        let root = self.root.clone();
        let auto = self.ai.auto_approve;
        let extra = self
            .open
            .get(self.active)
            .map(|doc| {
                format!(
                    "The user has {} open in the editor.",
                    doc.path.strip_prefix(&root).unwrap_or(&doc.path).display()
                )
            })
            .unwrap_or_default();
        let spawned = std::thread::Builder::new()
            .name("ascode-ai".into())
            .spawn(move || {
                let mut agent = ascode_ai::Agent::new(client, root).with_system_extra(&extra);
                let mut approve = |_call: &ascode_ai::ToolCall| {
                    if auto {
                        return ascode_ai::Approval::Allow;
                    }
                    match decision_rx.recv_timeout(std::time::Duration::from_secs(600)) {
                        Ok(true) => ascode_ai::Approval::Allow,
                        _ => ascode_ai::Approval::Deny,
                    }
                };
                let _ = agent.run_turn(
                    &text,
                    &cancel,
                    &mut |event| {
                        let _ = event_tx.send(event);
                    },
                    &mut approve,
                );
            });
        if let Err(error) = spawned {
            self.ai.busy = false;
            self.ai.events = None;
            self.ai.decision = None;
            self.notify(format!("Cannot start the agent thread: {error}"));
        }
    }

    /// Ask the provider for one fill-in-the-middle suggestion at the caret.
    fn request_inline_suggestion(&mut self) {
        if !self.ai_config.configured() {
            self.notify("Set ASCODE_AI_API_KEY (or point ai.baseUrl at a local server) first");
            return;
        }
        let Some(doc) = self.open.get(self.active) else {
            return;
        };
        let caret = self.caret_char;
        let byte = byte_of(&doc.text, caret);
        let before: String = doc.text[..byte].chars().rev().take(2_000).collect();
        let prompt: String = before.chars().rev().collect();
        let suffix: String = doc.text[byte..].chars().take(500).collect();
        let client = ascode_ai::Client::new(self.ai_config.clone());
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        self.ghost_rx = Some(rx);
        self.ghost_asked_for = Some(caret);
        let spawned = std::thread::Builder::new()
            .name("ascode-ai-ghost".into())
            .spawn(move || {
                if let Ok(text) = client.complete(&prompt, &suffix, &cancel) {
                    let _ = tx.send(text);
                }
            });
        if spawned.is_err() {
            self.ghost_rx = None;
        }
    }

    /// Collect a suggestion without blocking the frame, and ask for one on
    /// idle when the setting is on.
    fn poll_inline_suggestion(&mut self, ctx: &egui::Context) {
        if let Some(rx) = self.ghost_rx.take() {
            match rx.try_recv() {
                Ok(text) => {
                    let text = text.trim_end_matches(['\n', ' ']).to_string();
                    if !text.trim().is_empty() {
                        let at = self.caret_char;
                        self.ghost = Some(ai::Ghost { text, at });
                    }
                    ctx.request_repaint();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.ghost_rx = Some(rx);
                    ctx.request_repaint_after(std::time::Duration::from_millis(120));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }
        }
        let enabled = self
            .settings
            .get_bool("ai.inlineSuggestions")
            .unwrap_or(false);
        if !enabled || self.ghost.is_some() || self.ghost_rx.is_some() {
            return;
        }
        if self.ghost_asked_for == Some(self.caret_char) {
            return;
        }
        let idle = self
            .lsp_change_at
            .map(|when| when.elapsed() > std::time::Duration::from_millis(800))
            .unwrap_or(false);
        if idle && !self.ai_config.configured() {
            return;
        }
        if idle {
            self.request_inline_suggestion();
        }
    }

    /// Insert the ghost suggestion at the caret as one undoable edit.
    fn accept_ghost(&mut self) {
        let Some(ghost) = self.ghost.take() else {
            return;
        };
        let index = self.active;
        let caret = self.caret_char;
        let Some(doc) = self.open.get_mut(index) else {
            return;
        };
        let byte = byte_of(&doc.text, caret);
        let at = doc.buffer.position_at(byte);
        let edit = ascode_text::TextEdit::replace(Range::new(at, at), &ghost.text);
        if doc.buffer.type_edits(vec![edit]).is_err() {
            return;
        }
        self.after_buffer_edit(index);
        self.caret_char = caret + ghost.text.chars().count();
        self.pending_caret = Some(self.caret_char);
        self.status = "Suggestion accepted".to_string();
    }

    /// Fold agent events into the panel without blocking the frame.
    fn poll_ai(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.ai.events.take() else {
            return;
        };
        let mut finished = false;
        while let Ok(event) = rx.try_recv() {
            if matches!(
                event,
                ascode_ai::AgentEvent::Done | ascode_ai::AgentEvent::Error(_)
            ) {
                finished = true;
            }
            let auto = self.ai.auto_approve;
            self.ai.apply(event);
            if auto && self.ai.pending.is_some() {
                self.ai.decide(true);
            }
        }
        if finished {
            ctx.request_repaint();
        } else {
            self.ai.events = Some(rx);
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }
    }

    /// The chat panel, when it is open.
    fn ai_panel(&mut self, ctx: &egui::Context) {
        if !self.ai.open {
            return;
        }
        let colors = self.colors;
        let configured = self.ai_config.configured();
        let width = if self.narrow { 320.0 } else { 380.0 };
        let mut action = ai::Action::None;
        egui::SidePanel::right("ai-panel")
            .resizable(true)
            .default_width(width)
            .min_width(240.0)
            .max_width(560.0)
            .frame(egui::Frame::NONE.fill(colors.side_bar))
            .show(ctx, |ui| {
                action = ai::view(ui, &mut self.ai, &colors, configured);
            });
        match action {
            ai::Action::None => {}
            ai::Action::Close => self.ai.open = false,
            ai::Action::Send => {
                let text = self.ai.input.clone();
                self.ai_send(text);
            }
            ai::Action::Decide(allow) => self.ai.decide(allow),
            ai::Action::Stop => self.ai.stop(),
        }
    }

    fn pump_background(&mut self, ctx: &egui::Context) {
        if let Some(outcome) = self.accounts.poll() {
            match outcome {
                Ok(credential) => {
                    self.facts.github_connected = true;
                    self.scm.signed_in = true;
                    self.notify(format!(
                        "Signed in to GitHub as {}",
                        credential.account.login
                    ));
                }
                Err(error) => self.notify(format!("GitHub sign-in failed: {error}")),
            }
        }
        if let Some(outcome) = self.accounts.poll_profile() {
            match outcome {
                Ok(credential) => self.notify(format!(
                    "Updated the GitHub profile for {}",
                    credential.account.login
                )),
                Err(error) => self.notify(format!("Profile refresh failed: {error}")),
            }
        }
        if self.accounts.busy || self.accounts.profile_busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(400));
        }
        if self.run.is_running() {
            self.run.poll(&mut self.output);
            if self.panel_tab == PanelTab::Output {
                self.panel = true;
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if self.testing.is_running() {
            self.testing.poll(&mut self.output);
            if self.panel_tab == PanelTab::Output {
                self.panel = true;
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
    }

    fn wizard_window(&mut self, ctx: &egui::Context) {
        let Some(mut wizard) = self.wizard.take() else {
            return;
        };
        let colors = self.colors;
        match wizard.show(ctx, &colors) {
            wizard::Action::None => self.wizard = Some(wizard),
            wizard::Action::Cancel => {
                self.settings
                    .set("workbench.setupComplete", serde_json::Value::Bool(true));
                save_settings(&self.settings);
                self.notify("Setup skipped; the wizard is under Manage → Welcome");
            }
            wizard::Action::Finish(picked) => {
                let mut next = self.settings.clone();
                next.set(
                    "workbench.colorTheme",
                    serde_json::Value::String(picked.theme.clone()),
                );
                next.set("editor.fontSize", serde_json::Value::from(picked.font_size));
                next.set("editor.tabSize", serde_json::Value::from(picked.tab_size));
                next.set("editor.wordWrap", serde_json::Value::Bool(picked.word_wrap));
                next.set("workbench.setupComplete", serde_json::Value::Bool(true));
                self.apply_settings(next);
                if let Some(folder) = picked.open_folder {
                    self.open_folder(&folder);
                }
                self.notify("Setup complete");
            }
        }
    }

    fn accounts_window(&mut self, ctx: &egui::Context) {
        let colors = self.colors;
        match self.accounts.show(ctx, &colors) {
            accounts::Action::None => {}
            accounts::Action::SignedIn(credential) => {
                self.facts.github_connected = true;
                self.scm.signed_in = true;
                self.notify(format!(
                    "Signed in to GitHub as {}",
                    credential.account.login
                ));
            }
            accounts::Action::SignedOut => {
                self.facts.github_connected = false;
                self.scm.signed_in = false;
                self.notify("Signed out of GitHub");
            }
            accounts::Action::Message(text) => self.notify(text),
        }
    }

    fn notifications_window(&mut self, ctx: &egui::Context) {
        if !self.bell_open {
            return;
        }
        let colors = self.colors;
        let screen = ctx.content_rect();
        let mut open = true;
        egui::Window::new("Notifications")
            .collapsible(false)
            .resizable(false)
            .default_width(340.0)
            .default_pos(egui::pos2(
                (screen.right() - 360.0).max(20.0),
                screen.top() + TITLE_HEIGHT + 8.0,
            ))
            .open(&mut open)
            .show(ctx, |ui| {
                if self.notifications.is_empty() {
                    ui.label(
                        egui::RichText::new("No notifications")
                            .size(12.0)
                            .color(colors.muted),
                    );
                }
                for note in self.notifications.iter().rev().take(20) {
                    ui.label(egui::RichText::new(note).size(12.0).color(colors.text));
                }
                ui.add_space(6.0);
                if !self.notifications.is_empty() && ui.button("Clear all").clicked() {
                    self.notifications.clear();
                }
            });
        if !open {
            self.bell_open = false;
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.dialog.clone() else {
            return;
        };
        // A fixed 420x420 window overflows a phone in portrait and leaves a
        // mostly empty box on a desktop. Size each dialog to its content.
        let width = (ctx.content_rect().width() - 32.0).clamp(280.0, 480.0);
        let height = match &dialog {
            Dialog::About => 300.0,
            Dialog::Feedback => 330.0,
            Dialog::Clone => 170.0,
            Dialog::Rename { .. } => 130.0,
            Dialog::Delete { .. } => 170.0,
        };
        let colors = self.colors;
        let mut close = false;
        egui::Window::new(match &dialog {
            Dialog::About => "About AsCode",
            Dialog::Feedback => "Provide Feedback",
            Dialog::Clone => "Clone Git Repository",
            Dialog::Rename { .. } => "Rename",
            Dialog::Delete { .. } => "Delete",
        })
        .collapsible(false)
        .resizable(false)
        .default_size([width, height])
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_width(width - 20.0);
            match &mut dialog {
                Dialog::About => {
                    ui.horizontal(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(44.0), egui::Sense::hover());
                        icons::mark(ui.painter(), rect);
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new("AsCode")
                                    .size(20.0)
                                    .color(colors.text)
                                    .strong(),
                            );
                            ui.label(
                                egui::RichText::new(format!("Version {VERSION}"))
                                    .size(12.0)
                                    .color(colors.muted),
                            );
                        });
                    });
                    ui.add_space(10.0);
                    ui.label(
                        egui::RichText::new(
                            "A workbench written in Rust: editor, terminal, source control, \
                             language servers, tests and projects in one binary, on desktop and \
                             Android from the same code.",
                        )
                        .size(12.5)
                        .color(colors.text),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(format!(
                            "Workspace: {}\nConfig: {}",
                            self.root.display(),
                            ascode_platform::PlatformPaths::resolve()
                                .settings_file()
                                .display()
                        ))
                        .size(11.5)
                        .color(colors.muted),
                    );
                }
                Dialog::Clone => {
                    ui.label(
                        egui::RichText::new(format!(
                            "The repository is cloned into {}",
                            self.root.display()
                        ))
                        .size(12.0)
                        .color(colors.muted),
                    );
                    ui.add_space(6.0);
                    let response = ui.add_sized(
                        [ui.available_width(), 30.0],
                        egui::TextEdit::singleline(&mut self.feedback_text)
                            .hint_text("https://github.com/owner/repository.git"),
                    );
                    let submitted = response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    ui.add_space(6.0);
                    if (ui
                        .add_enabled(
                            !self.feedback_text.trim().is_empty(),
                            egui::Button::new("Clone"),
                        )
                        .clicked()
                        || submitted)
                        && !self.feedback_text.trim().is_empty()
                    {
                        let url = self.feedback_text.trim().to_string();
                        let root = self.root.clone();
                        match ascode_scm::Repo::clone(&url, &root) {
                            Ok(path) => {
                                self.feedback_text.clear();
                                close = true;
                                self.open_folder(&path);
                                self.notify(format!("Cloned into {}", path.display()));
                            }
                            Err(error) => self.notify(format!("Clone failed: {error}")),
                        }
                    }
                }
                Dialog::Rename { path, name } => {
                    ui.label(
                        egui::RichText::new(format!("Rename {}", path.display()))
                            .size(11.5)
                            .color(colors.muted),
                    );
                    ui.add_space(6.0);
                    let response = ui.add_sized(
                        [ui.available_width(), 30.0],
                        egui::TextEdit::singleline(name),
                    );
                    if std::mem::take(&mut self.dialog_focus) {
                        response.request_focus();
                    }
                    let submitted = response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if (ui.button("Rename").clicked() || submitted) && !name.trim().is_empty() {
                            let target = path.with_file_name(name.trim());
                            match std::fs::rename(&*path, &target) {
                                Ok(()) => {
                                    if let Some(doc) =
                                        self.open.iter_mut().find(|doc| doc.path == *path)
                                    {
                                        doc.path = target.clone();
                                        doc.uri = path_to_uri(&target);
                                    }
                                    self.refresh_tree();
                                    let name = target
                                        .file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_default();
                                    self.notify(format!("Renamed to {name}"));
                                    close = true;
                                }
                                Err(error) => self.notify(format!("Rename failed: {error}")),
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Delete { path } => {
                    ui.label(
                        egui::RichText::new(format!("Delete {}?", path.display()))
                            .size(12.5)
                            .color(colors.text),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(if path.is_dir() {
                            "The folder and everything in it is removed from disk. This cannot be undone."
                        } else {
                            "The file is removed from disk. This cannot be undone."
                        })
                        .size(11.5)
                        .color(colors.muted),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let delete = egui::Button::new(
                            egui::RichText::new("Delete").color(egui::Color32::WHITE),
                        )
                        .fill(egui::Color32::from_rgb(0xC4, 0x2B, 0x1C));
                        if ui.add(delete).clicked() {
                            let target = path.clone();
                            self.perform_delete(&target);
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
                Dialog::Feedback => {
                    ui.label(
                        egui::RichText::new("What went wrong, or what would help?")
                            .size(12.5)
                            .color(colors.muted),
                    );
                    ui.add_space(6.0);
                    ui.add_sized(
                        [ui.available_width(), 90.0],
                        egui::TextEdit::multiline(&mut self.feedback_text)
                            .hint_text("Notes are written to feedback.txt in the config folder"),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !self.feedback_text.trim().is_empty(),
                                egui::Button::new("Save note"),
                            )
                            .clicked()
                        {
                            let paths = ascode_platform::PlatformPaths::resolve();
                            let file = paths.settings_file().with_file_name("feedback.txt");
                            let text = format!(
                                "{} {}\n{}\n",
                                chrono_like_now(),
                                VERSION,
                                self.feedback_text.trim()
                            );
                            match std::fs::OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(&file)
                                .and_then(|mut handle| {
                                    use std::io::Write;
                                    handle.write_all(text.as_bytes())
                                }) {
                                Ok(()) => {
                                    self.notify(format!("Saved {}", file.display()));
                                    self.feedback_text.clear();
                                    close = true;
                                }
                                Err(error) => self.notify(format!("Could not save: {error}")),
                            }
                        }
                        if ui.button("Open GitHub issues").clicked() {
                            open_url("https://github.com/Lynxifyy/AsCode/issues/new");
                        }
                    });
                }
            }
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        });
        // The dialog is a clone: without writing it back, every keystroke in
        // the rename field was thrown away at the end of the frame.
        self.dialog = if close { None } else { Some(dialog) };
    }

    fn persist_walkthrough_progress(&mut self) {
        let value = self.walkthrough_progress.to_json();
        self.remember_setting("workbench.walkthroughs", value);
    }

    /// Apply settings from the settings tab or the wizard: save, reload the
    /// theme, and tell every open buffer to re-highlight.
    fn apply_settings(&mut self, settings: Settings) {
        save_settings(&settings);
        self.settings = settings;
        let theme = Theme::by_name(&self.settings.theme_name());
        self.theme = theme.clone();
        self.colors = chrome::Colors::for_dark(theme.kind == ascode_syntax::ThemeKind::Dark);
        for doc in &mut self.open {
            doc.rehighlight();
        }
        self.word_wrap = self.settings.get_bool("editor.wordWrap").unwrap_or(false);
        self.presence.reload(&self.settings);
        self.needs_job = true;
        self.notify("Settings saved");
    }

    fn open_walkthrough(&mut self, id: &str) {
        if let Some(found) = walkthrough::catalog().into_iter().find(|w| w.id == id) {
            self.walkthrough = Some(found);
            self.show_welcome = false;
        }
    }

    fn open_accounts(&mut self) {
        self.accounts.configure(&self.settings);
        self.accounts.dialog = true;
    }

    fn open_about(&mut self) {
        self.dialog = Some(Dialog::About);
    }

    fn explorer_view(&mut self, ui: &mut egui::Ui) {
        let colors = self.colors;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(4.0);
                // On a phone the tab strip already lists the open editors,
                // and this list moves the file tree as files are opened.
                if !self.narrow {
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        icons::paint(
                            ui.painter(),
                            egui::Rect::from_min_size(
                                ui.cursor().min + egui::Vec2::new(0.0, 4.0),
                                egui::Vec2::splat(12.0),
                            ),
                            icons::Icon::ChevronDown,
                            colors.muted,
                            1.0,
                        );
                        ui.add_space(14.0);
                        ui.label(
                            egui::RichText::new("OPEN EDITORS")
                                .size(11.0)
                                .color(colors.muted),
                        );
                    });

                    let mut select = None;
                    let mut close = None;
                    for index in 0..self.open.len() {
                        let title = self.open[index].title();
                        let active = index == self.active && !self.show_welcome;
                        ui.horizontal(|ui| {
                            ui.add_space(26.0);
                            let response = ui.add(
                                egui::Label::new(
                                    egui::RichText::new(title).size(13.0).color(if active {
                                        colors.text
                                    } else {
                                        colors.muted
                                    }),
                                )
                                .sense(egui::Sense::click()),
                            );
                            if response.clicked() {
                                select = Some(index);
                            }
                            if response.hovered() {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.add_space(6.0);
                                        if chrome::icon_button(
                                            ui,
                                            icons::Icon::Close,
                                            18.0,
                                            colors.muted,
                                            colors.hover,
                                        )
                                        .clicked()
                                        {
                                            close = Some(index);
                                        }
                                    },
                                );
                            }
                        });
                    }
                    if let Some(index) = select {
                        self.active = index;
                        self.show_welcome = false;
                        self.tabs.set_active(index);
                        self.needs_job = true;
                    }
                    if let Some(index) = close {
                        self.close_tab(index + 1);
                    }
                }

                ui.add_space(6.0);
                let name = self
                    .root
                    .file_name()
                    .map(|name| name.to_string_lossy().to_uppercase())
                    .unwrap_or_else(|| "WORKSPACE".into());
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    icons::paint(
                        ui.painter(),
                        egui::Rect::from_min_size(
                            ui.cursor().min + egui::Vec2::new(0.0, 4.0),
                            egui::Vec2::splat(12.0),
                        ),
                        icons::Icon::ChevronDown,
                        colors.muted,
                        1.0,
                    );
                    ui.add_space(14.0);
                    ui.label(
                        egui::RichText::new(name)
                            .size(11.0)
                            .strong()
                            .color(colors.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(6.0);
                        let menu_button = chrome::icon_button(
                            ui,
                            icons::Icon::Ellipsis,
                            18.0,
                            colors.muted,
                            colors.hover,
                        );
                        self.explorer_header_menu(&menu_button);
                        if chrome::icon_button(
                            ui,
                            icons::Icon::Refresh,
                            18.0,
                            colors.muted,
                            colors.hover,
                        )
                        .clicked()
                        {
                            self.refresh_tree();
                            self.notify("Explorer refreshed");
                        }
                    });
                });
                // One section per workspace folder; a single-folder workspace
                // skips the extra header.
                let multi = self.trees.len() > 1;
                let mut to_open = None;
                let mut context = None;
                let active_path = self.active_doc().map(|d| d.path.clone());
                for (folder, tree) in self.trees.clone() {
                    if multi {
                        ui.horizontal(|ui| {
                            ui.add_space(8.0);
                            let (rect, _) = ui
                                .allocate_exact_size(egui::Vec2::splat(14.0), egui::Sense::hover());
                            icons::paint(
                                ui.painter(),
                                rect,
                                icons::Icon::Folder,
                                colors.muted,
                                1.0,
                            );
                            ui.add_space(2.0);
                            let name = folder
                                .file_name()
                                .map(|name| name.to_string_lossy().to_uppercase())
                                .unwrap_or_else(|| folder.display().to_string());
                            ui.label(
                                egui::RichText::new(name)
                                    .size(11.0)
                                    .strong()
                                    .color(colors.text),
                            );
                        });
                    }
                    tree_node(ui, &tree, 0, &mut to_open, &active_path, &mut context);
                }
                if let Some(path) = to_open {
                    self.open_path(&path);
                }
                if let Some(path) = context {
                    self.explorer_menu(ui, &path);
                }
            });
    }

    /// Right-click menu for a file or folder in the tree.
    fn explorer_menu(&mut self, ui: &mut egui::Ui, path: &Path) {
        let target = path.to_path_buf();
        let is_dir = target.is_dir();
        let mut action: Option<(&'static str, PathBuf)> = None;
        let response = ui.response();
        egui::Popup::context_menu(&response).show(|ui| {
            if ui.button("Open").clicked() {
                action = Some(("open", target.clone()));
            }
            if ui.button("New File…").clicked() {
                action = Some(("new-file", target.clone()));
            }
            if ui.button("New Folder…").clicked() {
                action = Some(("new-folder", target.clone()));
            }
            if ui.button("Rename…").clicked() {
                action = Some(("rename", target.clone()));
            }
            if ui.button("Delete").clicked() {
                action = Some(("delete", target.clone()));
            }
            if ui.button("Copy Path").clicked() {
                action = Some(("copy", target.clone()));
            }
        });
        let Some((kind, target)) = action else {
            return;
        };
        match kind {
            "open" => {
                if is_dir {
                    self.refresh_tree();
                } else {
                    self.open_path(&target);
                }
            }
            "new-file" => self.create_entry(&target, false),
            "new-folder" => self.create_entry(&target, true),
            "rename" => self.rename_entry(&target),
            "delete" => self.delete_entry(&target),
            "copy" => {
                let text = target.display().to_string();
                ui.ctx().copy_text(text.clone());
                clipboard::write(&text);
                self.notify(format!("Copied {text}"));
            }
            _ => {}
        }
    }

    /// The `…` button in the explorer header.
    ///
    /// It used to open a context menu, which only a right click or a long
    /// press reaches; on a phone that reads as a dead button. `Popup::menu`
    /// opens on a plain tap.
    fn explorer_header_menu(&mut self, response: &egui::Response) {
        let mut action: Option<&'static str> = None;
        let active = self.open.get(self.active).map(|doc| doc.path.clone());
        let active_name = active
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned());
        egui::Popup::menu(response).show(|ui| {
            ui.set_min_width(210.0);
            if ui.button("New File…").clicked() {
                action = Some("new-file");
            }
            if ui.button("New Folder…").clicked() {
                action = Some("new-folder");
            }
            ui.separator();
            let label = match &active_name {
                Some(name) => format!("Rename {name}…"),
                None => "Rename…".to_string(),
            };
            if ui
                .add_enabled(active.is_some(), egui::Button::new(label))
                .clicked()
            {
                action = Some("rename");
            }
            let label = match &active_name {
                Some(name) => format!("Delete {name}"),
                None => "Delete File".to_string(),
            };
            if ui
                .add_enabled(active.is_some(), egui::Button::new(label))
                .clicked()
            {
                action = Some("delete");
            }
            ui.separator();
            if ui.button("Refresh Explorer").clicked() {
                action = Some("refresh");
            }
            if ui.button("Collapse Folders").clicked() {
                action = Some("collapse");
            }
            if ui.button("Add Folder to Workspace…").clicked() {
                action = Some("add-folder");
            }
        });
        match action {
            Some("new-file") => {
                let root = self.root.clone();
                self.create_entry(&root, false);
            }
            Some("new-folder") => {
                let root = self.root.clone();
                self.create_entry(&root, true);
            }
            Some("rename") => self.rename_active_file(),
            Some("delete") => self.delete_active_file(),
            Some("refresh") => {
                self.refresh_tree();
                self.notify("Explorer refreshed");
            }
            Some("collapse") => {
                self.collapse_folders();
                self.notify("Folders collapsed");
            }
            Some("add-folder") => {
                let root = self.root.clone();
                self.browser = Some(Browser::with_purpose(root, BrowserPurpose::AddFolder));
            }
            _ => {}
        }
    }

    /// Close every expanded folder in the tree.
    fn collapse_folders(&mut self) {
        let options = TreeOptions {
            excludes: self.settings.file_excludes(),
            ..Default::default()
        };
        self.trees = self
            .folders
            .iter()
            .filter_map(|folder| {
                file_tree(&folder.path, &options)
                    .ok()
                    .map(|tree| (folder.path.clone(), tree))
            })
            .collect();
    }

    /// Create a file or folder next to `parent` with a generated name.
    fn create_entry(&mut self, parent: &Path, folder: bool) {
        let base = if parent.is_dir() {
            parent.to_path_buf()
        } else {
            parent.parent().unwrap_or(&self.root).to_path_buf()
        };
        let mut index = 1;
        let path = loop {
            let name = if folder {
                format!("new-folder{index}")
            } else {
                format!("untitled-{index}.txt")
            };
            let candidate = base.join(name);
            if !candidate.exists() {
                break candidate;
            }
            index += 1;
        };
        let result = if folder {
            std::fs::create_dir_all(&path)
        } else {
            std::fs::write(&path, "")
        };
        match result {
            Ok(()) => {
                self.refresh_tree();
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if folder {
                    // A folder called `new-folder1` is no use to anyone: ask
                    // for the real name straight away.
                    self.rename_entry(&path);
                } else {
                    self.open_path(&path);
                }
                self.notify(format!("Created {name}"));
            }
            Err(error) => self.notify(format!("Could not create: {error}")),
        }
    }

    /// Ask for a new name; the rename itself happens in the dialog.
    fn rename_entry(&mut self, path: &Path) {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            return;
        };
        self.dialog = Some(Dialog::Rename {
            path: path.to_path_buf(),
            name,
        });
        self.dialog_focus = true;
    }

    /// Ask before deleting: a phone has no undo, and a mis-tap would be final.
    fn delete_entry(&mut self, path: &Path) {
        self.dialog = Some(Dialog::Delete {
            path: path.to_path_buf(),
        });
    }

    fn perform_delete(&mut self, path: &Path) {
        let result = if path.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        };
        match result {
            Ok(()) => {
                self.open.retain(|doc| doc.path != path);
                self.active = self.active.min(self.open.len().saturating_sub(1));
                if self.open.is_empty() {
                    self.show_welcome = true;
                }
                self.refresh_tree();
                self.needs_job = true;
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.notify(format!("Deleted {name}"));
            }
            Err(error) => self.notify(format!("Delete failed: {error}")),
        }
    }

    /// Delete the file in the active editor, after confirming.
    fn delete_active_file(&mut self) {
        let Some(path) = self.open.get(self.active).map(|doc| doc.path.clone()) else {
            self.notify("No file is open");
            return;
        };
        self.delete_entry(&path);
    }

    fn rename_active_file(&mut self) {
        let Some(path) = self.open.get(self.active).map(|doc| doc.path.clone()) else {
            self.notify("No file is open");
            return;
        };
        self.rename_entry(&path);
    }

    fn search_view(&mut self, ui: &mut egui::Ui) {
        let colors = self.colors;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            let width = (ui.available_width() - 20.0).max(120.0);
            let response = ui.add_sized(
                [width, 26.0],
                egui::TextEdit::singleline(&mut self.search_query)
                    .hint_text("Search")
                    .margin(egui::Margin::symmetric(6, 4)),
            );
            if self.focus_search {
                response.request_focus();
                self.focus_search = false;
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            if ui.button("Search").clicked() {
                let options = SearchOptions::default();
                self.search_results =
                    search(&self.root, &self.search_query, &options).unwrap_or_default();
            }
            ui.label(
                egui::RichText::new(format!("{} results", self.search_results.len()))
                    .size(11.0)
                    .color(colors.muted),
            );
        });
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut to_open = None;
                for result in &self.search_results {
                    let label = format!(
                        "{}:{}  {}",
                        result.path.display(),
                        result.line + 1,
                        result.preview
                    );
                    if ui
                        .add(
                            egui::Label::new(egui::RichText::new(label).size(12.0))
                                .sense(egui::Sense::click()),
                        )
                        .clicked()
                    {
                        to_open = Some(result.path.clone());
                    }
                }
                if let Some(path) = to_open {
                    self.open_path(&path);
                }
            });
    }

    /// The tab strip and breadcrumbs sit inside the editor area, so they are
    /// added after the side bars.
    fn tab_strip(&mut self, ctx: &egui::Context) {
        let colors = self.colors;
        egui::TopBottomPanel::top("tab-strip")
            .exact_height(TAB_HEIGHT)
            .frame(egui::Frame::NONE.fill(colors.tab_bar))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let mut click: Option<usize> = None;
                let mut close: Option<usize> = None;
                let mut tabs: Vec<(usize, String)> = Vec::new();
                if self.welcome_tab {
                    tabs.push((0, "Welcome".into()));
                }
                for (index, tab) in self.open.iter().enumerate() {
                    let title = tab.title();
                    let title = if tab.dirty {
                        format!("● {title}")
                    } else {
                        title
                    };
                    tabs.push((index + 1, title));
                }
                if let Some(diff) = self.diff_tab.as_ref() {
                    tabs.push((self.open.len() + 1, diff.title.clone()));
                }
                let diff_slot = self.diff_tab.as_ref().map(|_| self.open.len() + 1);
                let font = egui::FontId::proportional(13.0);
                let widths: Vec<f32> = tabs
                    .iter()
                    .map(|(_, title)| {
                        let galley =
                            ui.painter()
                                .layout_no_wrap(title.clone(), font.clone(), colors.text);
                        (galley.size().x + 54.0).clamp(96.0, 220.0)
                    })
                    .collect();
                // The strip scrolls instead of running under the actions
                // button: on a phone three tabs already fill the window.
                let view = egui::Rect::from_min_max(
                    rect.min,
                    egui::Pos2::new(rect.right() - 36.0, rect.bottom()),
                );
                let total = widths.iter().sum::<f32>() + 4.0;
                self.tab_scroll = self.tab_scroll.clamp(0.0, (total - view.width()).max(0.0));
                let selected_slot = if self.show_welcome {
                    Some(0)
                } else if self.show_diff {
                    diff_slot
                } else {
                    Some(self.active + 1)
                };
                if let Some(selected) = selected_slot {
                    let changed = self.tab_selected != selected_slot;
                    self.tab_selected = selected_slot;
                    if let Some(position) = tabs
                        .iter()
                        .position(|(slot, _)| *slot == selected)
                        .filter(|_| changed)
                    {
                        let left = rect.left() + 2.0 + widths[..position].iter().sum::<f32>()
                            - self.tab_scroll;
                        let right = left + widths[position];
                        if left < view.left() {
                            self.tab_scroll = (self.tab_scroll - (view.left() - left)).max(0.0);
                        } else if right > view.right() {
                            self.tab_scroll = (self.tab_scroll + (right - view.right()))
                                .min((total - view.width()).max(0.0));
                        }
                    }
                }
                // A finger drag pans the strip; the tabs themselves only
                // sense clicks, so a swipe that starts on one still pans.
                let pan = ui.interact(view, egui::Id::new("tab-strip-pan"), egui::Sense::drag());
                if pan.dragged() {
                    self.tab_scroll -= pan.drag_delta().x;
                }
                if pan.hovered() {
                    let wheel = ui.input(|i| i.smooth_scroll_delta);
                    if wheel != egui::Vec2::ZERO {
                        self.tab_scroll -= wheel.x + wheel.y;
                    }
                }
                let mut x = rect.left() + 2.0 - self.tab_scroll;
                let painter = ui.painter().with_clip_rect(view);
                for ((slot, title), width) in tabs.into_iter().zip(widths) {
                    let selected = if slot == 0 {
                        self.show_welcome
                    } else if Some(slot) == diff_slot {
                        self.show_diff
                    } else {
                        !self.show_welcome && !self.show_diff && self.active == slot - 1
                    };
                    let galley = ui
                        .painter()
                        .layout_no_wrap(title, font.clone(), colors.text);
                    let tab = egui::Rect::from_min_size(
                        egui::Pos2::new(x, rect.top()),
                        egui::Vec2::new(width, TAB_HEIGHT),
                    );
                    x += width;
                    if !tab.intersects(view) {
                        continue;
                    }
                    let response =
                        ui.interact(tab, egui::Id::new(("tab", slot)), egui::Sense::click());
                    painter.rect_filled(
                        tab,
                        0.0,
                        if selected {
                            colors.tab_active
                        } else {
                            colors.tab_bar
                        },
                    );
                    if selected {
                        painter.hline(
                            tab.x_range(),
                            tab.top() + 0.5,
                            egui::Stroke::new(1.0_f32, colors.accent),
                        );
                    }
                    painter.vline(
                        tab.right() - 0.5,
                        tab.y_range(),
                        egui::Stroke::new(1.0_f32, colors.border),
                    );
                    let text_color = if selected { colors.text } else { colors.muted };
                    painter.galley(
                        egui::Pos2::new(tab.left() + 14.0, tab.center().y - galley.size().y / 2.0),
                        galley,
                        text_color,
                    );
                    let close_rect = egui::Rect::from_center_size(
                        egui::Pos2::new(tab.right() - 16.0, tab.center().y),
                        egui::Vec2::splat(20.0),
                    );
                    let close_response = ui.interact(
                        close_rect,
                        egui::Id::new(("tab-close", slot)),
                        egui::Sense::click(),
                    );
                    let touch = cfg!(target_os = "android");
                    if touch || selected || response.hovered() || close_response.hovered() {
                        if close_response.hovered() {
                            painter.rect_filled(close_rect, 3.0, colors.hover);
                        }
                        icons::paint(
                            &painter,
                            close_rect.shrink(4.0),
                            icons::Icon::Close,
                            text_color,
                            1.0,
                        );
                    }
                    if close_response.clicked() {
                        close = Some(slot);
                    } else if response.clicked() {
                        click = Some(slot);
                    }
                }
                // Editor actions on the far right.
                let actions = egui::Rect::from_min_size(
                    egui::Pos2::new(rect.right() - 32.0, rect.top()),
                    egui::Vec2::new(28.0, TAB_HEIGHT),
                );
                let response = ui.interact(
                    actions,
                    egui::Id::new("editor-actions"),
                    egui::Sense::click(),
                );
                if response.hovered() {
                    ui.painter().rect_filled(actions, 0.0, colors.hover);
                }
                icons::paint(
                    ui.painter(),
                    egui::Rect::from_center_size(actions.center(), egui::Vec2::splat(16.0)),
                    icons::Icon::Ellipsis,
                    colors.muted,
                    1.0,
                );
                let mut editor_action = None;
                egui::Popup::menu(&response).show(|ui| {
                    ui.set_min_width(230.0);
                    for (index, doc) in self.open.iter().enumerate() {
                        let marker = if index == self.active && !self.show_welcome {
                            "● "
                        } else {
                            "   "
                        };
                        if ui.button(format!("{marker}{}", doc.title())).clicked() {
                            editor_action = Some(("select", index));
                        }
                    }
                    ui.separator();
                    if ui.button("Split Editor").clicked() {
                        editor_action = Some(("split", 0));
                    }
                    if ui.button("Close All Editors").clicked() {
                        editor_action = Some(("close-all", 0));
                    }
                    if ui.button("Reveal in Explorer").clicked() {
                        editor_action = Some(("reveal", 0));
                    }
                    ui.separator();
                    let dirty = self.open.get(self.active).is_some_and(|doc| doc.dirty);
                    if ui.add_enabled(dirty, egui::Button::new("Save")).clicked() {
                        editor_action = Some(("save", 0));
                    }
                    if ui
                        .add_enabled(!self.open.is_empty(), egui::Button::new("Rename File…"))
                        .clicked()
                    {
                        editor_action = Some(("rename", 0));
                    }
                    if ui
                        .add_enabled(!self.open.is_empty(), egui::Button::new("Delete File…"))
                        .clicked()
                    {
                        editor_action = Some(("delete", 0));
                    }
                });
                if let Some((kind, index)) = editor_action {
                    match kind {
                        "select" => {
                            self.active = index;
                            self.show_welcome = false;
                            self.show_diff = false;
                            self.tabs.set_active(index);
                            self.needs_job = true;
                        }
                        "split" => {
                            self.split = !self.split;
                            self.status = if self.split {
                                "Split editor on".into()
                            } else {
                                "Split editor off".into()
                            };
                        }
                        "close-all" => self.run_command("workbench.action.closeAllEditors"),
                        "save" => self.save(false),
                        "rename" => self.rename_active_file(),
                        "delete" => self.delete_active_file(),
                        _ => self.show_activity(Activity::Explorer),
                    }
                }
                ui.painter().hline(
                    rect.x_range(),
                    rect.bottom() - 0.5,
                    egui::Stroke::new(1.0_f32, colors.border),
                );
                if let Some(slot) = click {
                    if slot == 0 {
                        self.show_welcome = true;
                        self.show_diff = false;
                    } else if Some(slot) == diff_slot {
                        self.show_diff = true;
                        self.show_welcome = false;
                    } else {
                        self.active = slot - 1;
                        self.show_welcome = false;
                        self.show_diff = false;
                        self.tabs.set_active(self.active);
                        self.needs_job = true;
                    }
                }
                if let Some(slot) = close {
                    self.close_tab(slot);
                }
            });
    }

    fn breadcrumbs(&mut self, ctx: &egui::Context) {
        if self.show_welcome || self.show_diff {
            return;
        }
        let Some(path) = self.open.get(self.active).map(|doc| doc.path.clone()) else {
            return;
        };
        let colors = self.colors;
        egui::TopBottomPanel::top("breadcrumbs")
            .exact_height(BREADCRUMB_HEIGHT)
            .frame(egui::Frame::NONE.fill(colors.editor))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.add_space(14.0);
                    let relative = path
                        .strip_prefix(&self.root)
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|_| path.clone());
                    let parts: Vec<String> = relative
                        .components()
                        .map(|part| part.as_os_str().to_string_lossy().into_owned())
                        .collect();
                    for (index, part) in parts.iter().enumerate() {
                        if index > 0 {
                            icons::paint(
                                ui.painter(),
                                egui::Rect::from_min_size(
                                    ui.cursor().min + egui::Vec2::new(0.0, 4.0),
                                    egui::Vec2::splat(12.0),
                                ),
                                icons::Icon::ChevronRight,
                                colors.muted,
                                0.9,
                            );
                            ui.add_space(14.0);
                        }
                        ui.label(egui::RichText::new(part).size(12.0).color(
                            if index + 1 == parts.len() {
                                colors.text
                            } else {
                                colors.muted
                            },
                        ));
                    }
                });
            });
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        let colors = self.colors;
        // Keep the status bar clear of the floating tablet taskbar.
        #[cfg(target_os = "android")]
        let reserved = android_ime::system_bar_bottom() as f32 / ctx.pixels_per_point();
        #[cfg(not(target_os = "android"))]
        let reserved = 0.0;
        egui::TopBottomPanel::bottom("status-bar")
            .exact_height(STATUS_HEIGHT + reserved)
            .frame(egui::Frame::NONE.fill(colors.status))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let font = egui::FontId::proportional(12.0);
                // Remote indicator, always present in VS Code.
                let remote = egui::Rect::from_min_size(rect.min, egui::Vec2::splat(STATUS_HEIGHT));
                ui.painter()
                    .rect_filled(remote, 0.0, egui::Color32::from_rgb(0x16, 0x82, 0x5D));
                icons::paint(
                    ui.painter(),
                    remote.shrink(4.0),
                    icons::Icon::Remote,
                    colors.status_text,
                    1.0,
                );
                let mut x = remote.right();
                let mut left_item =
                    |ui: &mut egui::Ui, text: &str, id: &str, icon: Option<icons::Icon>| {
                        let galley = ui.painter().layout_no_wrap(
                            text.to_owned(),
                            font.clone(),
                            colors.status_text,
                        );
                        let width = galley.size().x + if icon.is_some() { 26.0 } else { 18.0 };
                        let item = egui::Rect::from_min_size(
                            egui::Pos2::new(x, rect.top()),
                            egui::Vec2::new(width, STATUS_HEIGHT),
                        );
                        x += width;
                        let response = ui.interact(
                            item,
                            egui::Id::new(("status-left", id)),
                            egui::Sense::click(),
                        );
                        if response.hovered() {
                            ui.painter().rect_filled(
                                item,
                                0.0,
                                egui::Color32::from_white_alpha(30),
                            );
                        }
                        let mut text_x = item.left() + 9.0;
                        if let Some(icon) = icon {
                            icons::paint(
                                ui.painter(),
                                egui::Rect::from_center_size(
                                    egui::Pos2::new(item.left() + 12.0, item.center().y),
                                    egui::Vec2::splat(13.0),
                                ),
                                icon,
                                colors.status_text,
                                1.0,
                            );
                            text_x = item.left() + 22.0;
                        }
                        ui.painter().galley(
                            egui::Pos2::new(text_x, item.center().y - galley.size().y / 2.0),
                            galley,
                            colors.status_text,
                        );
                        response
                    };
                let branch = match self.scm.repo.as_ref() {
                    Some(_) => {
                        let changes = self.scm.change_count();
                        if changes > 0 {
                            format!("{}  {changes}△", self.scm.current_branch())
                        } else {
                            self.scm.current_branch()
                        }
                    }
                    None => self
                        .root
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "workspace".into()),
                };
                if left_item(ui, &branch, "branch", Some(icons::Icon::Branch)).clicked() {
                    self.show_activity(Activity::SourceControl);
                }
                let errors = self.problems.iter().filter(|p| p.is_error()).count();
                let warnings = self.problems.len() - errors;
                if left_item(ui, &errors.to_string(), "errors", Some(icons::Icon::Error)).clicked()
                    || left_item(
                        ui,
                        &warnings.to_string(),
                        "warnings",
                        Some(icons::Icon::Warning),
                    )
                    .clicked()
                {
                    self.panel = true;
                    self.panel_tab = PanelTab::Problems;
                }

                // Items are dropped, not overlapped, when the bar is narrow:
                // on a phone the left group alone can fill it.
                let left_end = x;
                let mut xr = rect.right();
                let mut right_item = |ui: &mut egui::Ui,
                                      text: &str,
                                      icon: Option<icons::Icon>,
                                      id: &str| {
                    let galley = ui.painter().layout_no_wrap(
                        text.to_owned(),
                        font.clone(),
                        colors.status_text,
                    );
                    let width = galley.size().x + if icon.is_some() { 26.0 } else { 18.0 };
                    if xr - width < left_end + 6.0 {
                        return ui.interact(
                            egui::Rect::NOTHING,
                            egui::Id::new(("status-dropped", id)),
                            egui::Sense::hover(),
                        );
                    }
                    let item = egui::Rect::from_min_size(
                        egui::Pos2::new(xr - width, rect.top()),
                        egui::Vec2::new(width, STATUS_HEIGHT),
                    );
                    xr -= width;
                    let response = ui.interact(
                        item,
                        egui::Id::new(("status-right", id)),
                        egui::Sense::click(),
                    );
                    if response.hovered() {
                        ui.painter()
                            .rect_filled(item, 0.0, egui::Color32::from_white_alpha(30));
                    }
                    if let Some(icon) = icon {
                        icons::paint(
                            ui.painter(),
                            egui::Rect::from_center_size(item.center(), egui::Vec2::splat(13.0)),
                            icon,
                            colors.status_text,
                            1.0,
                        );
                    } else {
                        ui.painter().galley(
                            egui::Pos2::new(
                                item.left() + 9.0,
                                item.center().y - galley.size().y / 2.0,
                            ),
                            galley,
                            colors.status_text,
                        );
                    }
                    response
                };
                if right_item(ui, "", Some(icons::Icon::Bell), "bell").clicked() {
                    self.bell_open = !self.bell_open;
                }
                if right_item(ui, "", Some(icons::Icon::Feedback), "feedback").clicked() {
                    self.dialog = Some(Dialog::Feedback);
                }
                let position = if let Some(doc) = self.active_doc() {
                    let cursors = doc.buffer.cursors();
                    let selection = cursors.primary();
                    // Typing moves the editor's caret, not the buffer's cursor
                    // set, which only commands such as multi-select touch.
                    let caret = if selection.is_empty() && cursors.len() == 1 {
                        self.cursor
                    } else {
                        selection.active
                    };
                    if selection.is_empty() {
                        format!("Ln {}, Col {}", caret.line + 1, caret.character + 1)
                    } else {
                        let lines = selection.end().line as i64 - selection.start().line as i64 + 1;
                        format!(
                            "Ln {}, Col {} ({lines} selected)",
                            caret.line + 1,
                            caret.character + 1
                        )
                    }
                } else {
                    String::new()
                };
                if right_item(ui, &position, None, "position").clicked() {
                    self.open_palette(PaletteMode::GotoLine);
                }
                if self.presence.configured() {
                    let status = self.presence.status();
                    let paused = self.presence.paused();
                    let label = match (&status.error, paused) {
                        (_, true) => "Discord paused",
                        (Some(_), _) => "Discord offline",
                        (None, false) => "Discord",
                    };
                    let response = right_item(ui, label, Some(icons::Icon::Account), "presence");
                    let tooltip = match (&status.error, paused) {
                        (_, true) => "Presence paused — click to resume".to_string(),
                        (Some(error), _) => {
                            format!("Discord is not reachable: {error}\nClick to pause")
                        }
                        (None, false) => format!(
                            "Sharing {} — click to pause",
                            status.detail.unwrap_or_else(|| "the editor".into())
                        ),
                    };
                    if response.on_hover_text(tooltip).clicked() {
                        self.presence.toggle_paused();
                    }
                }
                let (language, dirty) = self
                    .active_doc()
                    .map(|doc| {
                        let name = ascode_syntax::LanguageId::from_name(&doc.language)
                            .map(|id| id.display().to_string())
                            .unwrap_or_else(|| doc.language.clone());
                        let name = if doc.language_explicit {
                            name
                        } else {
                            format!("{name} (auto)")
                        };
                        (name, doc.dirty)
                    })
                    .unwrap_or_else(|| ("Plain Text".into(), false));
                if right_item(ui, &language, None, "language").clicked() {
                    self.open_palette(PaletteMode::Language);
                }
                let eol = self
                    .active_doc()
                    .map(|doc| {
                        if doc.text.contains("\r\n") {
                            "CRLF"
                        } else {
                            "LF"
                        }
                    })
                    .unwrap_or("LF");
                if right_item(ui, eol, None, "eol").clicked() {
                    self.toggle_eol();
                }
                right_item(ui, "UTF-8", None, "encoding");
                if right_item(
                    ui,
                    &format!("Spaces: {}", self.settings.tab_size()),
                    None,
                    "indent",
                )
                .clicked()
                {
                    self.cycle_indent();
                }
                let _ = dirty;
            });
    }

    fn panel(&mut self, ctx: &egui::Context) {
        if !self.panel {
            return;
        }
        // With the explorer full width there is nothing left to give the
        // panel; drawing it anyway stores a sliver as its height, which then
        // sticks when the panel gets a real width.
        if ctx.available_rect().width() < 1.0 {
            return;
        }
        let colors = self.colors;
        let panel =
            egui::TopBottomPanel::bottom("panel").frame(egui::Frame::NONE.fill(colors.panel));
        let panel = if self.panel_maximized {
            panel
                .exact_height(ctx.content_rect().height() * 0.7)
                .resizable(false)
        } else {
            // egui sizes a resizable panel to its content, so the minimum is
            // what actually gives the panel a stable height.
            let height = if self.narrow { 220.0 } else { 200.0 };
            panel
                .resizable(true)
                .default_height(height)
                .min_height(height)
        };
        panel.show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                for (tab, label) in [
                    (PanelTab::Problems, "PROBLEMS"),
                    (PanelTab::Output, "OUTPUT"),
                    (PanelTab::Terminal, "TERMINAL"),
                ] {
                    let selected = self.panel_tab == tab;
                    let response = ui.add(
                        egui::Label::new(
                            egui::RichText::new(label).size(11.0).color(if selected {
                                colors.text
                            } else {
                                colors.muted
                            }),
                        )
                        .sense(egui::Sense::click()),
                    );
                    if selected {
                        ui.painter().hline(
                            response.rect.x_range(),
                            response.rect.bottom() + 2.0,
                            egui::Stroke::new(1.0_f32, colors.accent),
                        );
                    }
                    if response.clicked() {
                        self.panel_tab = tab;
                        if tab == PanelTab::Terminal {
                            self.ensure_terminal();
                            self.terminal_focus = true;
                        }
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(6.0);
                    if chrome::icon_button(ui, icons::Icon::Close, 20.0, colors.muted, colors.hover)
                        .clicked()
                    {
                        self.panel = false;
                        self.terminal_focus = false;
                    }
                    let response = chrome::icon_button(
                        ui,
                        icons::Icon::Ellipsis,
                        20.0,
                        colors.muted,
                        colors.hover,
                    );
                    let mut panel_action = None;
                    egui::Popup::menu(&response).show(|ui| {
                        ui.set_min_width(200.0);
                        for (label, id) in [
                            ("Clear Output", "clear-output"),
                            ("Clear Problems", "clear-problems"),
                            ("Toggle Word Wrap", "wrap"),
                            ("Maximize Panel", "maximize"),
                            ("Close Panel", "close"),
                        ] {
                            if ui.button(label).clicked() {
                                panel_action = Some(id);
                            }
                        }
                    });
                    if let Some(action) = panel_action {
                        match action {
                            "clear-output" => {
                                self.output.clear();
                                self.notify("Output cleared");
                            }
                            "clear-problems" => {
                                self.problems.clear();
                                self.notify("Problems cleared");
                            }
                            "wrap" => self.word_wrap = !self.word_wrap,
                            "maximize" => {
                                self.panel_maximized = !self.panel_maximized;
                            }
                            _ => self.panel = false,
                        }
                    }
                });
            });
            ui.painter().hline(
                ui.max_rect().x_range(),
                ui.cursor().top(),
                egui::Stroke::new(1.0_f32, colors.border),
            );
            ui.add_space(4.0);
            match self.panel_tab {
                PanelTab::Problems => {
                    let problems = self.problems.clone();
                    if problems.is_empty() {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.add_space(10.0);
                            ui.label(
                                egui::RichText::new(
                                    "No problems have been detected in the workspace.",
                                )
                                .size(12.0)
                                .color(colors.muted),
                            );
                        });
                    } else {
                        let mut jump = None;
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for problem in &problems {
                                    let colour = match problem.severity {
                                        editing::Severity::Error => {
                                            egui::Color32::from_rgb(0xF1, 0x4C, 0x4C)
                                        }
                                        editing::Severity::Info => {
                                            egui::Color32::from_rgb(0x37, 0x94, 0xFF)
                                        }
                                        editing::Severity::Warning => {
                                            egui::Color32::from_rgb(0xCC, 0xA7, 0x00)
                                        }
                                    };
                                    let row = ui.horizontal(|ui| {
                                        ui.add_space(10.0);
                                        let (dot, _) = ui.allocate_exact_size(
                                            egui::vec2(8.0, 8.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().circle_filled(dot.center(), 4.0, colour);
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&problem.message)
                                                    .size(12.0)
                                                    .color(colors.text),
                                            )
                                            .wrap(),
                                        );
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "[Ln {}, Col {}]",
                                                problem.line + 1,
                                                problem.character + 1
                                            ))
                                            .size(11.0)
                                            .color(colors.muted),
                                        );
                                    });
                                    let response = ui.interact(
                                        row.response.rect,
                                        egui::Id::new((
                                            "problem",
                                            problem.line,
                                            problem.character,
                                            problem.message.as_str(),
                                        )),
                                        egui::Sense::click(),
                                    );
                                    if response.hovered() {
                                        ui.painter().rect_filled(
                                            row.response.rect,
                                            2.0,
                                            colors.hover,
                                        );
                                    }
                                    if response.clicked() {
                                        jump = Some(problem.clone());
                                    }
                                }
                            });
                        if let Some(problem) = jump {
                            self.goto_line(problem.line + 1);
                            self.notify(format!(
                                "{}: {}",
                                problem.severity.label(),
                                problem.message
                            ));
                        }
                    }
                }
                PanelTab::Output => {
                    egui::ScrollArea::vertical()
                        .stick_to_bottom(true)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for line in &self.output {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(line)
                                            .monospace()
                                            .size(12.0)
                                            .color(colors.text),
                                    )
                                    .selectable(true),
                                );
                            }
                        });
                }
                PanelTab::Terminal => {
                    self.poll_terminal();
                    let mut view = terminal_pane::TerminalView {
                        panes: &mut self.terminals,
                        active: &mut self.active_terminal,
                        focus: &mut self.terminal_focus,
                        input: &mut self.terminal_input,
                        cwd: &self.root,
                        colors: &colors,
                        font_size: 12.0,
                    };
                    terminal_pane::show(ui, &mut view);
                }
            }
        });
    }

    fn editor(&mut self, ctx: &egui::Context) {
        let colors = self.colors;
        let mut diff_action = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(colors.editor))
            .show(ctx, |ui| {
                if let Some(mut tab) = self.merge_tab.take() {
                    match merge::view(ui, &mut tab, &colors) {
                        merge::Action::None => self.merge_tab = Some(tab),
                        merge::Action::Close => {
                            self.status = "Merge editor closed".to_string();
                        }
                        merge::Action::Apply(text) => self.apply_merge_result(tab, text),
                    }
                    return;
                }
                if self.show_diff {
                    if let Some(tab) = self.diff_tab.as_mut() {
                        diff_action = scm::diff_view(ui, tab, &colors);
                        return;
                    }
                    self.show_diff = false;
                }
                if self.show_welcome {
                    self.welcome(ui);
                    return;
                }
                if let Some(mut state) = self.settings_tab.take() {
                    let action =
                        settings_view::view(ui, &mut state, &self.settings, &self.keymap, &colors);
                    match action {
                        settings_view::Action::None => self.settings_tab = Some(state),
                        settings_view::Action::Close => {
                            self.settings_tab = None;
                            self.status = "Settings closed".into();
                        }
                        settings_view::Action::Applied(next) => {
                            self.apply_settings(next);
                            state.reset_to(&self.settings);
                            self.settings_tab = Some(state);
                        }
                    }
                    return;
                }
                if let Some(page) = self.walkthrough.take() {
                    let action = walkthrough::view(
                        ui,
                        &page,
                        &mut self.walkthrough_progress,
                        &self.facts,
                        &colors,
                    );
                    match action {
                        walkthrough::Action::Run(id) => {
                            self.walkthrough = Some(page);
                            self.run_command(id);
                        }
                        walkthrough::Action::Close => {
                            self.persist_walkthrough_progress();
                            self.open_welcome();
                        }
                        walkthrough::Action::None => {
                            self.persist_walkthrough_progress();
                            self.walkthrough = Some(page);
                        }
                    }
                    return;
                }
                if self.open.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(96.0);
                        ui.label(
                            egui::RichText::new("No editors are open")
                                .size(16.0)
                                .color(colors.muted),
                        );
                        ui.add_space(8.0);
                        if ui.add(egui::Link::new("Show the welcome page")).clicked() {
                            self.welcome_tab = true;
                            self.show_welcome = true;
                        }
                    });
                    return;
                }
                let active = self.active;
                let height = ui.available_height();
                let width = ui.available_width();
                if self.split && self.open.len() > 1 {
                    let right = self.split_doc.min(self.open.len() - 1);
                    ui.horizontal_top(|ui| {
                        ui.allocate_ui_with_layout(
                            egui::vec2(width / 2.0 - 1.0, height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                self.editor_body(ui, active);
                            },
                        );
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(1.0, height), egui::Sense::hover());
                        ui.painter().rect_filled(rect, 0.0, colors.border);
                        ui.allocate_ui_with_layout(
                            egui::vec2(width / 2.0 - 1.0, height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                self.editor_body(ui, right);
                            },
                        );
                    });
                } else {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            self.editor_body(ui, active);
                        },
                    );
                }
                if self.find.open {
                    self.find_bar(ctx);
                }
            });
        self.completion_popup(ctx);
        if let Some(action) = diff_action {
            self.apply_scm_action(action);
        }
    }

    /// One editor pane: gutter, text and the caret decorations.
    fn editor_body(&mut self, ui: &mut egui::Ui, index: usize) -> Option<egui::Rect> {
        if let Some(line) = self.pending_fold_line.take() {
            let unfold = self
                .open
                .get(index)
                .map(|doc| doc.folds.iter().any(|block| block.start == line))
                .unwrap_or(false);
            self.toggle_fold_line(index, line, !unfold);
        }
        if ai::ghost_stale(&self.ghost, self.caret_char) {
            self.ghost = None;
        }
        // Conflicts are resolved before the widget is built, so the rest of
        // this frame already draws the resolved text.
        let conflicts = self
            .open
            .get(index)
            .map(|doc| doc.conflicts.clone())
            .unwrap_or_default();
        if !conflicts.is_empty() {
            let line = if index == self.active {
                self.cursor.line as usize
            } else {
                conflicts[0].start
            };
            let current = conflicts
                .iter()
                .position(|conflict| conflict.start <= line && line <= conflict.end)
                .unwrap_or(0);
            let warning = egui::Color32::from_rgb(0xCC, 0xA7, 0x00);
            let mut choice = None;
            let mut open_merge = false;
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(format!(
                        "Merge conflict {} of {}",
                        current + 1,
                        conflicts.len()
                    ))
                    .size(11.0)
                    .color(warning),
                );
                for (label, side) in [
                    ("Accept Current", Some(ascode_scm::Side::Current)),
                    ("Accept Incoming", Some(ascode_scm::Side::Incoming)),
                    ("Accept Both", None),
                ] {
                    if ui
                        .add(egui::Button::new(egui::RichText::new(label).size(10.0)))
                        .clicked()
                    {
                        choice = Some((current, side));
                    }
                }
                if ui
                    .add(egui::Button::new(
                        egui::RichText::new("Merge Editor…").size(10.0),
                    ))
                    .clicked()
                {
                    open_merge = true;
                }
            });
            if let Some((conflict, side)) = choice {
                self.resolve_conflict(index, conflict, side);
            }
            if open_merge {
                self.open_merge_editor(index);
            }
        }
        let theme = self.theme.clone();
        let font_size = self.settings.get_i64("editor.fontSize").unwrap_or(14) as f32;
        let needs_job = self.needs_job;
        let active = index == self.active;
        let accent = self.colors.accent;
        // The git gutter refreshes after a pause, so typing does not run a
        // diff per keystroke and a burst of edits is one refresh.
        if active && self.gutter_due(index) {
            self.refresh_gutter(index);
        }
        // egui's text widget gives up focus on Escape, so collapsing the extra
        // cursors has to happen before the widget sees the key.
        if active
            && self.completion.is_none()
            && self
                .open
                .get(index)
                .map(|doc| doc.buffer.cursors().len() > 1)
                .unwrap_or(false)
            && ui.memory(|memory| memory.has_focus(editor_widget_id(index)))
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.remove_secondary_cursors();
        }
        let doc = self.open.get_mut(index)?;
        doc.ensure_display();
        let tab_width = self.settings.tab_size();
        let word_wrap = self.word_wrap;
        let sticky_bg = self.colors.editor;
        let sticky_fg = self.colors.muted;
        let guide_color = egui::Color32::from_rgba_unmultiplied(
            self.colors.border.r(),
            self.colors.border.g(),
            self.colors.border.b(),
            70,
        );
        if needs_job {
            doc.rehighlight();
            let wrap = if self.word_wrap {
                (ui.available_width() - 60.0).max(120.0)
            } else {
                f32::INFINITY
            };
            doc.rebuild_job(&theme, font_size, wrap);
        }
        let job = doc.highlight_job.clone();
        let line_count = doc.buffer.line_count();
        let decorations: Vec<LineDecoration> = doc
            .gutter
            .iter()
            .filter_map(|decoration| {
                doc.row_of_line
                    .get(decoration.line as usize)
                    .copied()
                    .flatten()
                    .map(|row| LineDecoration {
                        line: row,
                        kind: decoration.kind,
                    })
            })
            .collect();
        let gutter = parse_color(&theme.gutter).unwrap_or(Color32::GRAY);
        let rows = doc.line_of_row.len();
        let mut numbers = String::with_capacity(rows * 7);
        for (row, &line) in doc.line_of_row.iter().enumerate() {
            let folded = doc.folds.iter().any(|fold| fold.start == line);
            numbers.push_str(&format!(
                "{:>5}{}",
                line + 1,
                if folded { '\u{22EF}' } else { ' ' }
            ));
            if row + 1 < rows {
                numbers.push('\n');
            }
        }
        let id = editor_widget_id(index);
        let mut fold_starts: Vec<u32> = doc
            .fold_candidates
            .iter()
            .map(|block| block.start)
            .collect();
        fold_starts.sort_unstable();
        let mut folded_starts: Vec<u32> = doc.folds.iter().map(|block| block.start).collect();
        folded_starts.sort_unstable();
        let line_of_row = doc.line_of_row.clone();
        let row_height = ui
            .fonts_mut(|fonts| fonts.row_height(&egui::FontId::monospace(font_size)))
            .max(8.0);
        let height = ui.available_height();
        let viewport = ui.available_rect_before_wrap();
        let text = &mut doc.display;
        let mut layouter = move |ui: &egui::Ui, _string: &dyn egui::TextBuffer, _wrap: f32| {
            ui.painter().layout_job(job.clone())
        };
        let reveal = self.reveal_caret && active;
        let output = egui::ScrollArea::both()
            .id_salt(("editor-scroll", index))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let output = ui
                    .horizontal_top(|ui| {
                        let numbers_response = ui.add(
                            egui::Label::new(
                                egui::RichText::new(numbers)
                                    .monospace()
                                    .size(font_size)
                                    .color(gutter),
                            )
                            .selectable(false),
                        );
                        paint_gutter(ui, numbers_response.rect, &decorations, font_size);
                        paint_fold_glyphs(
                            ui,
                            numbers_response.rect,
                            &line_of_row,
                            &fold_starts,
                            &folded_starts,
                            row_height,
                            gutter,
                        );
                        let hit = ui.interact(
                            numbers_response.rect,
                            id.with("fold-hit"),
                            egui::Sense::click(),
                        );
                        if hit.clicked() {
                            if let Some(pos) = hit.interact_pointer_pos() {
                                let row =
                                    ((pos.y - numbers_response.rect.top()) / row_height).floor();
                                if row >= 0.0 {
                                    if let Some(&line) = line_of_row.get(row as usize) {
                                        let foldable = fold_starts.binary_search(&line).is_ok()
                                            || folded_starts.binary_search(&line).is_ok();
                                        if foldable {
                                            self.pending_fold_line = Some(line);
                                            ui.ctx().request_repaint();
                                        }
                                    }
                                }
                            }
                        }
                        let output = egui::TextEdit::multiline(text)
                            .id(id)
                            .font(egui::FontId::monospace(font_size))
                            .desired_width(f32::INFINITY)
                            .desired_rows(30)
                            .min_size(egui::vec2(0.0, height))
                            .lock_focus(true)
                            .layouter(&mut layouter)
                            .show(ui);
                        // Wrapped rows do not map one-to-one to lines, so the
                        // guides are only painted with wrapping off.
                        if !word_wrap {
                            paint_indent_guides(ui, &output, font_size, tab_width, guide_color);
                        }
                        output
                    })
                    .inner;
                if reveal {
                    let index = output
                        .cursor_range
                        .map(|range| range.primary.index)
                        .unwrap_or(0);
                    let caret = output
                        .galley
                        .pos_from_cursor(egui::text::CCursor::new(index))
                        .translate(output.galley_pos.to_vec2());
                    ui.scroll_to_rect(caret.expand(24.0), Some(egui::Align::Center));
                }
                output
            })
            .inner;
        paint_overview(ui, viewport, &doc.gutter, line_count);
        if !conflicts.is_empty() {
            let tint = egui::Color32::from_rgba_unmultiplied(0xF1, 0x4C, 0x4C, 24);
            let painter = ui.painter();
            for conflict in &conflicts {
                let start = display_of(
                    &doc.display_map,
                    caret_of(&doc.text, conflict.start as u32, 0),
                );
                let end = display_of(
                    &doc.display_map,
                    caret_of(&doc.text, conflict.end as u32 + 1, 0),
                );
                let from = output
                    .galley
                    .pos_from_cursor(egui::text::CCursor::new(start))
                    .translate(output.galley_pos.to_vec2());
                let to = output
                    .galley
                    .pos_from_cursor(egui::text::CCursor::new(end))
                    .translate(output.galley_pos.to_vec2());
                let rect = egui::Rect::from_min_max(
                    egui::pos2(output.text_clip_rect.left(), from.top()),
                    egui::pos2(
                        output.text_clip_rect.right(),
                        to.top().max(from.top() + from.height()),
                    ),
                );
                painter.rect_filled(rect, 0.0, tint);
            }
        }
        if !word_wrap {
            let mut first_visible = 0usize;
            let mut row_top = output.galley_pos.y;
            for (row_index, row) in output.galley.rows.iter().enumerate() {
                if row_top + row.size.y > output.text_clip_rect.top() {
                    first_visible = row_index;
                    break;
                }
                row_top += row.size.y;
            }
            let scrolled = row_top > output.text_clip_rect.top() + 1.0;
            if scrolled && first_visible > 0 {
                let lines: Vec<&str> = text.split('\n').collect();
                let scopes = editing::sticky_scopes(&lines, first_visible, tab_width);
                if !scopes.is_empty() {
                    let font = egui::FontId::monospace(font_size);
                    let char_width = ui.fonts_mut(|fonts| fonts.glyph_width(&font, ' '));
                    let row_height = ui.fonts_mut(|fonts| fonts.row_height(&font)).max(8.0);
                    let top = output.text_clip_rect.top();
                    let bar = egui::Rect::from_min_max(
                        egui::pos2(output.text_clip_rect.left(), top),
                        egui::pos2(
                            output.text_clip_rect.right(),
                            top + row_height * scopes.len() as f32,
                        ),
                    );
                    let painter = ui.painter().with_clip_rect(bar);
                    painter.rect_filled(bar, 0.0, sticky_bg);
                    for (slot, &line) in scopes.iter().enumerate() {
                        let indent = lines[line]
                            .chars()
                            .take_while(|c| c.is_whitespace())
                            .count();
                        let y = top + slot as f32 * row_height;
                        painter.text(
                            egui::pos2(bar.left() + indent as f32 * char_width, y),
                            egui::Align2::LEFT_TOP,
                            lines[line].trim(),
                            font.clone(),
                            sticky_fg,
                        );
                    }
                    painter.hline(
                        bar.x_range(),
                        bar.bottom(),
                        egui::Stroke::new(1.0_f32, self.colors.border),
                    );
                }
            }
        }
        if active {
            self.reveal_caret = false;
        }

        if active {
            paint_secondary_cursors(
                ui,
                &output,
                doc.buffer.cursors(),
                &doc.row_of_line,
                &doc.display_map,
                &doc.text,
                &doc.buffer,
                &self.colors,
                font_size,
                row_height,
            );
        }
        // Alt+drag selects a rectangle: the widget only knows about its own
        // linear selection, so the block is built from its two corners when the
        // drag ends.
        let mut column_drag = false;
        if active && ui.input(|input| input.modifiers.alt) && output.response.drag_stopped() {
            if let Some(range) = output.cursor_range {
                let at = |index: usize| {
                    doc.buffer
                        .position_at(byte_of(&doc.text, source_of(&doc.display_map, index)))
                };
                let (a, b) = (at(range.secondary.index), at(range.primary.index));
                let (first, last) = (a.line.min(b.line), a.line.max(b.line));
                let (from, to) = (a.character.min(b.character), a.character.max(b.character));
                let mut selections = Vec::new();
                for line in first..=last {
                    let end = to.min(doc.buffer.line_len_utf16(line));
                    let start = from.min(end);
                    selections.push(Selection::new(
                        Position::new(line, start),
                        Position::new(line, end),
                    ));
                }
                if !selections.is_empty() {
                    let primary = selections.len() - 1;
                    doc.buffer.set_cursors(CursorSet::new(selections, primary));
                    column_drag = true;
                }
            }
        }
        // A caret this frame placed by a command or a keystroke handler wins
        // over the widget's, which still reports the cursor it had when it
        // drew. Reading it back would undo the move and make the next
        // keystroke land one character short.
        let edited = output.response.changed();
        let was_caret = self.caret_char;
        // egui only places the caret on a press it saw itself, and a phone tap
        // focuses the widget without one, so take the position from the click.
        if active && output.response.clicked() {
            if let Some(pos) = output.response.interact_pointer_pos() {
                let at = output.galley.cursor_from_pos(pos - output.galley_pos).index;
                if Some(at) != output.cursor_range.map(|range| range.primary.index) {
                    self.pending_caret =
                        Some(source_of(&doc.display_map, at.min(text.chars().count())));
                }
            }
        }
        let mut applied = None;
        if active {
            let pending = match self.pending_selection.take() {
                Some(selection) => {
                    self.pending_caret = None;
                    Some(selection)
                }
                None => self.pending_caret.take().map(|at| (at, at)),
            };
            if let Some((anchor, at)) = pending {
                let anchor = display_of(&doc.display_map, anchor);
                let at = display_of(&doc.display_map, at);
                if let Some(mut state) = egui::widgets::text_edit::TextEditState::load(ui.ctx(), id)
                {
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(anchor),
                            egui::text::CCursor::new(at),
                        )));
                    state.store(ui.ctx(), id);
                }
                applied = Some(at);
                // The widget already drew its own (stale) caret this frame;
                // paint once more so the caret and the status bar catch up.
                ui.ctx().request_repaint();
            }
        }
        let caret_index = applied
            .or_else(|| output.cursor_range.map(|range| range.primary.index))
            .unwrap_or_else(|| display_of(&doc.display_map, self.caret_char));
        let caret_rect = output
            .galley
            .pos_from_cursor(egui::text::CCursor::new(caret_index))
            .translate(output.galley_pos.to_vec2());
        if let Some(ghost) = self.ghost.as_ref() {
            {
                if let Some(first) = ghost.text.lines().next() {
                    if !first.trim().is_empty() {
                        let color = egui::Color32::from_rgba_unmultiplied(
                            self.colors.muted.r(),
                            self.colors.muted.g(),
                            self.colors.muted.b(),
                            170,
                        );
                        ui.painter().with_clip_rect(output.text_clip_rect).text(
                            caret_rect.left_top(),
                            egui::Align2::LEFT_TOP,
                            first,
                            egui::FontId::monospace(font_size),
                            color,
                        );
                    }
                }
            }
        }
        if active {
            let painter = ui.painter();
            // The current line, like VS Code's `editor.lineHighlightBorder`.
            let row = egui::Rect::from_min_max(
                egui::pos2(caret_rect.left(), caret_rect.top()),
                egui::pos2(caret_rect.left() + 4000.0, caret_rect.bottom()),
            );
            painter.rect_filled(row, 0.0, egui::Color32::from_white_alpha(6));
            let error_red = egui::Color32::from_rgb(0xF1, 0x4C, 0x4C);
            let warning_amber = egui::Color32::from_rgb(0xCC, 0xA7, 0x00);
            for problem in &self.problems {
                let (start, end) = editing::problem_span(&doc.text, problem);
                let start = display_of(&doc.display_map, start);
                let end = display_of(&doc.display_map, end);
                let from = output
                    .galley
                    .pos_from_cursor(egui::text::CCursor::new(start))
                    .translate(output.galley_pos.to_vec2());
                let to = output
                    .galley
                    .pos_from_cursor(egui::text::CCursor::new(end))
                    .translate(output.galley_pos.to_vec2());
                let box_rect = egui::Rect::from_min_max(
                    from.min,
                    egui::pos2(to.min.x.max(from.min.x + 7.0), from.min.y + from.height()),
                );
                let color = if problem.is_error() {
                    error_red
                } else {
                    warning_amber
                };
                painter.rect_stroke(
                    box_rect.expand(1.0),
                    2.0,
                    egui::Stroke::new(1.5_f32, color),
                    egui::StrokeKind::Outside,
                );
            }
            let caret_source = source_of(&doc.display_map, caret_index);
            if let Some((open_at, close_at)) = editing::matching_brackets(&doc.text, caret_source) {
                for at in [open_at, close_at] {
                    let at = display_of(&doc.display_map, at);
                    let at_rect = output
                        .galley
                        .pos_from_cursor(egui::text::CCursor::new(at))
                        .translate(output.galley_pos.to_vec2());
                    let box_rect = egui::Rect::from_min_size(
                        at_rect.min,
                        egui::vec2(at_rect.width().max(7.0), at_rect.height()),
                    );
                    painter.rect_stroke(
                        box_rect,
                        1.0,
                        egui::Stroke::new(1.0_f32, accent),
                        egui::StrokeKind::Outside,
                    );
                }
            }
        }

        if edited {
            self.ghost = None;
            self.needs_job = true;
            self.text_changed = true;
            self.lsp_dirty = true;
            self.lsp_change_at = Some(std::time::Instant::now());
            doc.gutter_dirty = true;
            doc.gutter_touched = Some(std::time::Instant::now());
            if !doc.language_explicit {
                self.detect_pending = true;
            }
        }
        // `cursor_range` is `None` whenever the editor does not hold focus (the
        // palette, for one). Keeping the last known caret there is what lets
        // commands run against the right position after focus moved away.
        // The widget speaks display offsets; everything else in the app speaks
        // source offsets, so translate once, before the sync rebuilds the map.
        let mut moved: Option<(usize, usize)> = None;
        if active {
            if let Some(range) = output.cursor_range {
                let anchor = source_of(&doc.display_map, range.secondary.index);
                let head = source_of(&doc.display_map, range.primary.index);
                if applied.is_none() {
                    // A caret move without an edit ends the typing group; a
                    // keystroke that egui inserted itself must not, or every
                    // character would undo on its own.
                    if !edited && head != self.caret_char {
                        doc.buffer.break_undo_group();
                        self.ghost = None;
                    }
                    self.caret_char = head;
                }
                moved = Some((anchor, head));
                self.caret_screen = Some(caret_rect);
                let byte = doc
                    .text
                    .char_indices()
                    .nth(self.caret_char)
                    .map(|(offset, _)| offset)
                    .unwrap_or(doc.text.len());
                self.cursor = doc.buffer.position_at(byte);
            }
        }
        doc.sync_from_editor();
        // The widget carries one selection; writing it back is what lets
        // commands (Ctrl+D, indent, comment) act on what the user clicked or
        // dragged. It only happens when the widget moved the caret itself, so
        // a multi-cursor set from a command survives the next frame.
        if active && applied.is_none() && !column_drag {
            if let Some((anchor, head)) = moved {
                if head != was_caret {
                    let selection = Selection::new(
                        doc.buffer.position_at(byte_of(&doc.text, anchor)),
                        doc.buffer.position_at(byte_of(&doc.text, head)),
                    );
                    doc.buffer.set_cursors(CursorSet::single(selection));
                }
            }
        }
        if doc.dirty {
            let uri = doc.uri.clone();
            self.tabs.mark_dirty(&uri, true);
        }
        Some(caret_rect)
    }

    /// Keyboard handling that egui's text widget does not do itself:
    /// the suggestion popup, auto-indent and bracket pairs.
    fn editor_keys(&mut self, ctx: &egui::Context) {
        let active = self.active;
        if self.open.is_empty() {
            return;
        }
        let focused = ctx.memory(|memory| memory.has_focus(editor_widget_id(active)));
        if !focused {
            self.completion = None;
            // egui's text widget gives up focus on Escape, so by the time this
            // runs the editor may already be unfocused. Take the key here, hand
            // focus back and collapse, unless another surface wanted it.
            let multi = self
                .open
                .get(active)
                .map(|doc| doc.buffer.cursors().len() > 1)
                .unwrap_or(false);
            if multi
                && self.palette.is_none()
                && !self.find.open
                && !self.terminal_focus
                && ctx.input(|input| input.key_pressed(egui::Key::Escape))
            {
                ctx.memory_mut(|memory| memory.request_focus(editor_widget_id(active)));
                self.remove_secondary_cursors();
            }
            return;
        }
        let tab_size = self.settings.tab_size() as u32;
        let use_spaces = self.settings.insert_spaces();
        let caret = self.caret_char;

        // A ghost suggestion owns Tab and Escape before the popup and the
        // snippet session see them.
        if self.ghost.is_some() {
            let mut take = false;
            let mut drop = false;
            ctx.input_mut(|input| {
                if input.consume_key(egui::Modifiers::NONE, egui::Key::Tab) {
                    take = true;
                } else if input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                    drop = true;
                }
            });
            if take {
                self.accept_ghost();
                return;
            }
            if drop {
                self.ghost = None;
            }
        }

        if let Some(index) = self.pending_accept.take() {
            self.apply_completion(index);
            return;
        }

        let mut navigate: Option<i32> = None;
        let mut accept = false;
        let mut dismiss = false;
        if self.completion.is_some() {
            ctx.input_mut(|input| {
                if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                    navigate = Some(1);
                } else if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                    navigate = Some(-1);
                } else if input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                    || input.consume_key(egui::Modifiers::NONE, egui::Key::Tab)
                {
                    accept = true;
                } else if input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                    dismiss = true;
                }
            });
            if accept {
                let selected = self
                    .completion
                    .as_ref()
                    .map(|state| state.selected)
                    .unwrap_or(0);
                self.apply_completion(selected);
                return;
            }
            if dismiss {
                self.completion = None;
                return;
            }
            if let (Some(delta), Some(state)) = (navigate, self.completion.as_mut()) {
                let len = state.items.len().max(1) as i32;
                state.selected = ((state.selected as i32 + delta).rem_euclid(len)) as usize;
            }
        }

        // An accepted snippet owns Tab until its last field: Tab moves to the
        // next placeholder, Shift+Tab back, Escape leaves snippet mode.
        if self
            .open
            .get(active)
            .map(|doc| doc.snippet.is_some())
            .unwrap_or(false)
        {
            let mut step: Option<i32> = None;
            ctx.input_mut(|input| {
                input.events.retain(|event| match event {
                    egui::Event::Key {
                        key: egui::Key::Tab,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        step = Some(if modifiers.shift { -1 } else { 1 });
                        false
                    }
                    _ => true,
                });
                if input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                    step = Some(0);
                }
            });
            if let Some(dir) = step {
                self.snippet_step(dir);
                return;
            }
        }

        // With more than one cursor the widget would only type at its own
        // caret, so every keystroke is taken over and applied to all of them.
        let multi = self
            .open
            .get(active)
            .map(|doc| doc.buffer.cursors().len() > 1)
            .unwrap_or(false);
        let mut enter = false;
        let mut indent = 0;
        let mut typed: Vec<char> = Vec::new();
        // `None` leaves the key to the widget; with several cursors it would
        // only delete at its own caret, so the app takes it over.
        let mut delete: Option<bool> = None;
        ctx.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
                enter = true;
            }
            if multi {
                if input.consume_key(egui::Modifiers::NONE, egui::Key::Backspace) {
                    delete = Some(false);
                } else if input.consume_key(egui::Modifiers::NONE, egui::Key::Delete) {
                    delete = Some(true);
                }
            }
            // egui's text edit inserts a literal tab; editors insert the
            // configured indent instead, and Shift+Tab takes one back. The
            // event is matched by hand because `consume_key` ignores Shift.
            input.events.retain(|event| match event {
                egui::Event::Key {
                    key: egui::Key::Tab,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    indent = if modifiers.shift { -1 } else { 1 };
                    false
                }
                _ => true,
            });
            input.events.retain(|event| match event {
                egui::Event::Text(text) if text.chars().count() == 1 => {
                    let c = text.chars().next().unwrap_or(' ');
                    if multi || matches!(c, '(' | '[' | '{' | ')' | ']' | '}' | '"' | '\'' | '`') {
                        typed.push(c);
                        false
                    } else {
                        true
                    }
                }
                _ => true,
            });
        });
        if !enter && typed.is_empty() && indent == 0 && delete.is_none() {
            return;
        }

        if let Some(forward) = delete {
            self.delete_at_cursors(active, forward);
            return;
        }
        if !multi
            && indent == 0
            && !enter
            && typed.len() == 1
            && self.wrap_selection(active, typed[0])
        {
            return;
        }

        let Some(doc) = self.open.get_mut(active) else {
            return;
        };
        if indent != 0 {
            self.indent_cursors(indent, tab_size, use_spaces);
            return;
        }
        if multi {
            let cursors: Vec<(usize, usize)> = doc
                .buffer
                .cursors()
                .items()
                .iter()
                .map(|selection| {
                    (
                        caret_of(
                            &doc.text,
                            selection.start().line,
                            selection.start().character,
                        ),
                        caret_of(&doc.text, selection.end().line, selection.end().character),
                    )
                })
                .collect();
            let (edits, carets) =
                editing::type_at_cursors(&doc.text, &cursors, &typed, enter, tab_size, use_spaces);
            if !edits.is_empty() || enter {
                let text_edits: Vec<ascode_text::TextEdit> = edits
                    .iter()
                    .map(|edit| {
                        ascode_text::TextEdit::replace(
                            Range::new(
                                doc.buffer.position_at(byte_of(&doc.text, edit.start)),
                                doc.buffer.position_at(byte_of(&doc.text, edit.end)),
                            ),
                            &edit.text,
                        )
                    })
                    .collect();
                let positions: Vec<Position> = carets
                    .iter()
                    .map(|caret| doc.buffer.position_at(byte_of(&doc.text, *caret)))
                    .collect();
                if doc.buffer.type_edits(text_edits).is_ok() {
                    let primary = doc
                        .buffer
                        .cursors()
                        .primary_index()
                        .min(positions.len().saturating_sub(1));
                    doc.buffer.set_cursors(CursorSet::new(
                        positions.into_iter().map(Selection::cursor).collect(),
                        primary,
                    ));
                    self.after_buffer_edit(active);
                    return;
                }
            }
        }
        let typed = editing::type_into(&doc.text, caret, &typed, enter, tab_size, use_spaces);
        doc.text = typed.text;
        doc.dirty = true;
        doc.sync_from_editor();
        self.needs_job = true;
        self.pending_caret = Some(typed.caret);
        self.caret_char = typed.caret;
    }

    /// Backspace and Delete with several cursors: every cursor edits, in one
    /// undo step, instead of only the caret the widget owns.
    fn delete_at_cursors(&mut self, active: usize, forward: bool) {
        let Some(doc) = self.open.get_mut(active) else {
            return;
        };
        let cursors = doc.buffer.cursors().clone();
        let next = if forward {
            ops::delete_forward_at_cursors(&mut doc.buffer, &cursors)
        } else {
            ops::backspace_at_cursors(&mut doc.buffer, &cursors)
        };
        if next == cursors {
            return;
        }
        doc.buffer.set_cursors(next);
        self.after_buffer_edit(active);
    }

    /// Shift+Alt+I: a cursor at the end of every selected line.
    fn add_cursors_to_line_ends(&mut self) {
        let Some(doc) = self.open.get_mut(self.active) else {
            return;
        };
        let cursors = doc.buffer.cursors().clone();
        let next = ops::line_end_cursors(&doc.buffer, &cursors);
        if next == cursors {
            return;
        }
        let primary = next.primary();
        doc.buffer.set_cursors(next);
        let active = caret_of(&doc.text, primary.active.line, primary.active.character);
        self.caret_char = active;
        self.pending_caret = Some(active);
        self.cursor = primary.active;
    }

    /// Ctrl+Alt+Up/Down: one more cursor on the line above or below.
    fn add_cursor(&mut self, delta: i32) {
        let Some(doc) = self.open.get_mut(self.active) else {
            return;
        };
        let cursors = doc.buffer.cursors().clone();
        let next = ops::add_cursor(&doc.buffer, &cursors, delta);
        let primary = next.primary();
        doc.buffer.set_cursors(next);
        let active = caret_of(&doc.text, primary.active.line, primary.active.character);
        let anchor = caret_of(&doc.text, primary.anchor.line, primary.anchor.character);
        self.caret_char = active;
        self.pending_selection = Some((anchor, active));
        self.cursor = primary.active;
    }

    /// Ctrl+A: one cursor covering the whole document.
    fn select_all(&mut self) {
        let Some(doc) = self.open.get_mut(self.active) else {
            return;
        };
        let end = doc.buffer.position_at(doc.text.len());
        doc.buffer
            .set_cursors(CursorSet::single(Selection::new(Position::ZERO, end)));
        let active = caret_of(&doc.text, end.line, end.character);
        self.caret_char = active;
        self.cursor = end;
        // The widget owns the painted selection, so it has to be told; leaving
        // it behind would show nothing selected and put the next keystroke
        // back at the old caret.
        self.pending_selection = Some((0, active));
        self.needs_job = true;
    }

    /// Ctrl+Backspace and Ctrl+Delete, at every cursor.
    fn delete_word_at_cursors(&mut self, forward: bool) {
        let Some(doc) = self.open.get_mut(self.active) else {
            return;
        };
        let cursors = doc.buffer.cursors().clone();
        let next = ops::delete_word_at_cursors(&mut doc.buffer, &cursors, forward);
        if next == cursors {
            return;
        }
        doc.buffer.set_cursors(next);
        self.after_buffer_edit(self.active);
    }

    /// Escape's job with several cursors: keep the primary one, so the caret
    /// the widget paints is the only caret left.
    fn remove_secondary_cursors(&mut self) {
        let Some(doc) = self.open.get_mut(self.active) else {
            return;
        };
        let primary = doc.buffer.cursors().primary();
        doc.buffer.set_cursors(CursorSet::single(primary));
        self.caret_char = caret_of(&doc.text, primary.active.line, primary.active.character);
        self.cursor = primary.active;
        let anchor = caret_of(&doc.text, primary.anchor.line, primary.anchor.character);
        self.pending_selection = Some((anchor, self.caret_char));
        self.needs_job = true;
    }

    /// Char ranges of every cursor, in document order.
    fn selection_char_ranges(&self) -> Vec<(usize, usize)> {
        let Some(doc) = self.open.get(self.active) else {
            return Vec::new();
        };
        doc.buffer
            .cursors()
            .items()
            .iter()
            .map(|selection| {
                (
                    caret_of(
                        &doc.text,
                        selection.start().line,
                        selection.start().character,
                    ),
                    caret_of(&doc.text, selection.end().line, selection.end().character),
                )
            })
            .collect()
    }

    /// Replace every cursor's selection with `insert` and leave one caret
    /// after each replacement. The edits go in from the end so the char
    /// offsets of the ones still to do stay valid.
    fn replace_selections(&mut self, ranges: &[(usize, usize)], insert: &str) {
        let active = self.active;
        let Some(doc) = self.open.get_mut(active) else {
            return;
        };
        let mut sorted: Vec<(usize, usize)> = ranges
            .iter()
            .map(|(start, end)| (*start.min(end), *start.max(end)))
            .collect();
        sorted.sort();
        for (start, end) in sorted.iter().rev().copied() {
            let range = Range::new(
                doc.buffer.position_at(byte_of(&doc.text, start)),
                doc.buffer.position_at(byte_of(&doc.text, end)),
            );
            if doc
                .buffer
                .type_edits(vec![ascode_text::TextEdit::replace(range, insert)])
                .is_err()
            {
                continue;
            }
            doc.text = doc.buffer.text();
        }
        let carets = carets_after_replacements(&sorted, insert.chars().count());
        let positions: Vec<Position> = carets
            .iter()
            .map(|caret| doc.buffer.position_at(byte_of(&doc.text, *caret)))
            .collect();
        if !positions.is_empty() {
            let primary = doc
                .buffer
                .cursors()
                .primary_index()
                .min(positions.len() - 1);
            doc.buffer.set_cursors(CursorSet::new(
                positions.into_iter().map(Selection::cursor).collect(),
                primary,
            ));
        }
        self.after_buffer_edit(active);
    }

    /// Palette Copy/Cut. A phone has no Ctrl+C, so the palette is the only
    /// way to get text out of the editor.
    fn copy_selections(&mut self, cut: bool) {
        let ranges = self.selection_char_ranges();
        let Some(doc) = self.open.get(self.active) else {
            return;
        };
        let parts: Vec<String> = ranges
            .iter()
            .filter(|(start, end)| end > start)
            .map(|(start, end)| {
                doc.text[byte_of(&doc.text, *start)..byte_of(&doc.text, *end)].to_string()
            })
            .collect();
        if parts.is_empty() {
            self.status = "Nothing selected".into();
            return;
        }
        clipboard::write(&parts.join("\n"));
        let count = parts.len();
        self.status = format!(
            "{} {count} selection{}",
            if cut { "Cut" } else { "Copied" },
            if count == 1 { "" } else { "s" }
        );
        if cut {
            self.replace_selections(&ranges, "");
        }
    }

    fn paste_clipboard(&mut self) {
        let Some(text) = clipboard::read().filter(|text| !text.is_empty()) else {
            self.status = "Clipboard is empty".into();
            return;
        };
        let ranges = self.selection_char_ranges();
        self.replace_selections(&ranges, &text);
        let count = ranges.len();
        self.status = format!(
            "Pasted into {count} cursor{}",
            if count == 1 { "" } else { "s" }
        );
    }

    /// Tab and Shift+Tab: every line a cursor touches moves one level, so a
    /// selection indents as a block instead of only the line under the caret.
    fn indent_cursors(&mut self, delta: i32, tab_size: u32, use_spaces: bool) {
        let active = self.active;
        let Some(doc) = self.open.get_mut(active) else {
            return;
        };
        let ranges: Vec<(usize, usize)> = doc
            .buffer
            .cursors()
            .items()
            .iter()
            .map(|selection| {
                (
                    caret_of(
                        &doc.text,
                        selection.start().line,
                        selection.start().character,
                    ),
                    caret_of(&doc.text, selection.end().line, selection.end().character),
                )
            })
            .collect();
        if ranges.is_empty() {
            return;
        }
        let mut edits = Vec::new();
        let mut ranges_after = Vec::with_capacity(ranges.len());
        for (start, end) in ranges {
            let (line_edits, after) =
                editing::indent_selection(&doc.text, start, end, delta, tab_size, use_spaces);
            edits.extend(line_edits);
            ranges_after.push(after);
        }
        edits.sort_by_key(|edit| (edit.start, edit.end));
        let text_edits: Vec<ascode_text::TextEdit> = edits
            .iter()
            .map(|edit| {
                ascode_text::TextEdit::replace(
                    Range::new(
                        doc.buffer.position_at(byte_of(&doc.text, edit.start)),
                        doc.buffer.position_at(byte_of(&doc.text, edit.end)),
                    ),
                    &edit.text,
                )
            })
            .collect();
        let selections: Vec<Selection> = ranges_after
            .iter()
            .map(|(start, end)| {
                Selection::new(
                    doc.buffer.position_at(byte_of(&doc.text, *start)),
                    doc.buffer.position_at(byte_of(&doc.text, *end)),
                )
            })
            .collect();
        if text_edits.is_empty() {
            return;
        }
        if doc.buffer.type_edits(text_edits).is_err() {
            return;
        }
        let primary = doc
            .buffer
            .cursors()
            .primary_index()
            .min(selections.len().saturating_sub(1));
        doc.buffer.set_cursors(CursorSet::new(selections, primary));
        self.after_buffer_edit(active);
    }

    /// Move the caret to the next (or previous) snippet field. `dir == 0`
    /// leaves snippet mode without moving.
    fn snippet_step(&mut self, dir: i32) {
        let active = self.active;
        let Some(doc) = self.open.get_mut(active) else {
            return;
        };
        let Some(session) = doc.snippet.as_ref() else {
            return;
        };
        let len = session.stops.len();
        let mut finished = dir == 0;
        let mut next = session.index;
        if !finished {
            let candidate = session.index as i32 + dir;
            if candidate < 0 {
                next = session.index;
            } else if candidate as usize >= len {
                finished = true;
                next = len.saturating_sub(1);
            } else {
                next = candidate as usize;
            }
        }
        let target = session.stops[next];
        if finished {
            doc.snippet = None;
            self.status = "Snippet finished".into();
            self.pending_caret = Some(target.1);
            self.pending_selection = None;
            self.caret_char = target.1;
        } else {
            if let Some(session) = doc.snippet.as_mut() {
                session.index = next;
            }
            self.pending_selection = Some(target);
            self.pending_caret = None;
            self.caret_char = target.1;
        }
    }

    fn apply_completion(&mut self, index: usize) {
        let Some(state) = self.completion.take() else {
            return;
        };
        let Some(item) = state.items.get(index).cloned() else {
            return;
        };
        let caret = self.caret_char;
        let Some(doc) = self.open.get_mut(self.active) else {
            return;
        };
        let applied = completion::apply(&doc.text, caret, &item);
        doc.text = applied.text;
        doc.dirty = true;
        doc.sync_from_editor();
        // More than one target means the user can Tab through fields; a lone
        // final caret needs no session.
        doc.snippet = if applied.tabstops.len() > 1 {
            Some(SnippetSession {
                stops: applied.tabstops.clone(),
                index: 0,
            })
        } else {
            None
        };
        let (start, end) = applied
            .tabstops
            .first()
            .copied()
            .unwrap_or((applied.caret, applied.caret));
        self.needs_job = true;
        self.pending_selection = Some((start, end));
        self.pending_caret = None;
        self.caret_char = end;
        self.completion_suppressed = true;
        if doc.snippet.is_some() {
            self.status = format!("Inserted {} — Tab for the next field", item.label);
        } else {
            self.status = format!("Inserted {}", item.label);
        }
    }

    fn refresh_completion(&mut self, ctx: &egui::Context) {
        if self.completion_suppressed {
            self.completion_suppressed = false;
            self.text_changed = false;
            return;
        }
        if !self.text_changed && !self.completion_forced {
            return;
        }
        self.text_changed = false;
        let forced = std::mem::take(&mut self.completion_forced);
        let focused = ctx.memory(|memory| memory.has_focus(editor_widget_id(self.active)));
        if !focused {
            self.completion = None;
            return;
        }
        let caret = self.caret_char;
        let Some(doc) = self.open.get(self.active) else {
            return;
        };
        let (_, prefix) = completion::prefix_at(&doc.text, caret);
        let typed = doc.text.chars().nth(caret.saturating_sub(1));
        let triggered = typed.map(completion::triggers_on).unwrap_or(false);
        if !forced && (!triggered || prefix.chars().count() < 2) {
            self.completion = None;
            return;
        }
        let items = completion::suggest(
            &doc.text,
            caret,
            &doc.language,
            doc.highlighter.keywords(),
            doc.highlighter.types(),
            40,
        );
        if items.is_empty() {
            self.completion = None;
            return;
        }
        let selected = self
            .completion
            .as_ref()
            .map(|state| state.selected.min(items.len() - 1))
            .unwrap_or(0);
        self.completion = Some(CompletionState { items, selected });
        let (language, path) = (doc.language.clone(), doc.path.clone());
        let (line, character) = line_char_of(&doc.text, caret);
        let opened_call = typed == Some('(');
        if opened_call {
            self.request_signature();
        }
        self.completion_token = self.lsp.request(
            &language,
            lsp::Kind::Completion,
            &path,
            line,
            character,
            None,
            None,
        );
    }

    /// The suggestion list, anchored under the caret.
    fn completion_popup(&mut self, ctx: &egui::Context) {
        let Some(state) = self.completion.as_ref() else {
            return;
        };
        if state.items.is_empty() {
            return;
        }
        let Some(caret) = self.caret_screen else {
            return;
        };
        let colors = self.colors;
        let screen = ctx.content_rect();
        let row = 22.0;
        let width = 320.0_f32.min(screen.width() - 16.0);
        let shown = state.items.len().min(12);
        let height = shown as f32 * row + 8.0;
        let mut pos = egui::pos2(caret.left(), caret.bottom() + 2.0);
        if pos.y + height > screen.bottom() - 8.0 {
            pos.y = (caret.top() - height - 2.0).max(screen.top() + 8.0);
        }
        pos.x = pos.x.clamp(
            screen.left() + 8.0,
            (screen.right() - width - 8.0).max(screen.left() + 8.0),
        );
        let mut clicked = None;
        egui::Area::new(egui::Id::new("completion-popup"))
            .order(egui::Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(colors.side_bar)
                    .stroke(egui::Stroke::new(1.0_f32, colors.border))
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for (index, item) in state.items.iter().take(12).enumerate() {
                            let (rect, response) = ui
                                .allocate_exact_size(egui::vec2(width, row), egui::Sense::click());
                            if index == state.selected {
                                ui.painter().rect_filled(rect, 2.0, colors.active);
                            } else if response.hovered() {
                                ui.painter().rect_filled(rect, 2.0, colors.hover);
                            }
                            let badge = egui::Rect::from_min_size(
                                egui::pos2(rect.left() + 4.0, rect.center().y - 7.0),
                                egui::vec2(22.0, 14.0),
                            );
                            ui.painter()
                                .rect_filled(badge, 3.0, kind_color(item.kind, colors));
                            ui.painter().text(
                                badge.center(),
                                egui::Align2::CENTER_CENTER,
                                item.kind.badge(),
                                egui::FontId::proportional(9.5),
                                colors.editor,
                            );
                            ui.painter().text(
                                egui::pos2(rect.left() + 32.0, rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                &item.label,
                                egui::FontId::proportional(12.5),
                                colors.text,
                            );
                            ui.painter().text(
                                egui::pos2(rect.right() - 8.0, rect.center().y),
                                egui::Align2::RIGHT_CENTER,
                                &item.detail,
                                egui::FontId::proportional(10.5),
                                colors.muted,
                            );
                            if response.clicked() {
                                clicked = Some(index);
                            }
                        }
                    });
            });
        if let Some(index) = clicked {
            self.pending_accept = Some(index);
        }
    }

    /// The find and replace bar, floating over the top of the editor.
    fn find_bar(&mut self, ctx: &egui::Context) {
        let colors = self.colors;
        let screen = ctx.content_rect();
        let width = 400.0_f32.min(screen.width() - 24.0);
        egui::Area::new(egui::Id::new("find-bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(
                screen.right() - width - 24.0,
                screen.top() + 44.0,
            ))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(colors.side_bar)
                    .stroke(egui::Stroke::new(1.0_f32, colors.border))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.horizontal(|ui| {
                            let response = ui.add(
                                egui::TextEdit::singleline(&mut self.find.query)
                                    .desired_width(150.0)
                                    .hint_text("Find"),
                            );
                            if self.find.focus {
                                response.request_focus();
                                self.find.focus = false;
                            }
                            if response.changed() {
                                self.update_find_matches();
                            }
                            let position = if self.find.matches.is_empty() {
                                "0 of 0".to_string()
                            } else {
                                format!("{} of {}", self.find.current + 1, self.find.matches.len())
                            };
                            ui.label(egui::RichText::new(position).size(11.0).color(colors.muted));
                            if ui.button("↑").clicked() {
                                self.find_step(-1);
                            }
                            if ui.button("↓").clicked() {
                                self.find_step(1);
                            }
                            if ui.button("✕").clicked() {
                                self.find.open = false;
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.find.replace)
                                    .desired_width(150.0)
                                    .hint_text("Replace"),
                            );
                            if ui.button("Replace").clicked() {
                                self.replace_current();
                            }
                            if ui.button("All").clicked() {
                                self.replace_all();
                            }
                        });
                    });
            });
    }

    fn update_find_matches(&mut self) {
        self.find.matches.clear();
        self.find.current = 0;
        let query = self.find.query.clone();
        if query.is_empty() {
            return;
        }
        if let Some(doc) = self.open.get(self.active) {
            let mut from = 0;
            while let Some(relative) = doc.text[from..].find(&query) {
                let at = from + relative;
                self.find.matches.push(at);
                from = at + query.len().max(1);
                if self.find.matches.len() > 10_000 {
                    break;
                }
            }
        }
        if !self.find.matches.is_empty() {
            self.find_step(1);
        }
    }

    fn find_step(&mut self, delta: i32) {
        if self.find.matches.is_empty() {
            return;
        }
        let count = self.find.matches.len() as i32;
        self.find.current = ((self.find.current as i32 + delta).rem_euclid(count)) as usize;
        let at = self.find.matches[self.find.current];
        if let Some(doc) = self.open.get(self.active) {
            let char_index = doc.text[..at].chars().count();
            self.pending_caret = Some(char_index);
            self.caret_char = char_index;
        }
    }

    fn find_at(&self) -> usize {
        self.find
            .matches
            .get(self.find.current)
            .copied()
            .unwrap_or(0)
    }

    fn replace_current(&mut self) {
        let query = self.find.query.clone();
        let with = self.find.replace.clone();
        if query.is_empty() {
            return;
        }
        let at = self.find_at();
        let mut replaced = false;
        if let Some(doc) = self.open.get_mut(self.active) {
            if let Some(found) = doc.text[at..].find(&query).map(|relative| at + relative) {
                let mut text = doc.text.clone();
                text.replace_range(found..found + query.len(), &with);
                doc.text = text;
                doc.dirty = true;
                doc.sync_from_editor();
                replaced = true;
            }
        }
        if replaced {
            self.needs_job = true;
            self.update_find_matches();
        }
    }

    fn replace_all(&mut self) {
        let query = self.find.query.clone();
        let with = self.find.replace.clone();
        if query.is_empty() {
            return;
        }
        let mut count = 0;
        if let Some(doc) = self.open.get_mut(self.active) {
            count = doc.text.matches(&query).count();
            doc.text = doc.text.replace(&query, &with);
            doc.dirty = true;
            doc.sync_from_editor();
        }
        if count > 0 {
            self.needs_job = true;
            self.notify(format!("Replaced {count} occurrences"));
        }
        self.update_find_matches();
    }

    /// Show a short message in the corner and in the status bar.
    fn notify(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.status = text.clone();
        self.notifications.push(text.clone());
        if self.notifications.len() > 100 {
            self.notifications.remove(0);
        }
        self.output.push(text.clone());
        if self.output.len() > 500 {
            self.output.remove(0);
        }
        self.toast = Some(Toast {
            text,
            born: std::time::Instant::now(),
        });
    }

    /// Show two editors side by side.
    fn toggle_split(&mut self) {
        if self.open.len() < 2 {
            self.notify("Open a second file to split the editor");
            return;
        }
        self.split = !self.split;
        if self.split {
            self.split_doc = (self.active + 1) % self.open.len();
            self.notify("Split editor");
        } else {
            self.notify("Single editor");
        }
    }

    /// The corner message, for two and a half seconds.
    fn toast_window(&mut self, ctx: &egui::Context) {
        let Some(toast) = self.toast.as_ref() else {
            return;
        };
        if toast.born.elapsed().as_secs_f32() > 2.5 {
            self.toast = None;
            return;
        }
        let colors = self.colors;
        let screen = ctx.content_rect();
        let text = toast.text.clone();
        egui::Area::new(egui::Id::new("toast"))
            .order(egui::Order::Tooltip)
            .fixed_pos(egui::pos2(screen.right() - 332.0, screen.bottom() - 96.0))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(colors.side_bar)
                    .stroke(egui::Stroke::new(1.0_f32, colors.border))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_max_width(300.0);
                        ui.label(egui::RichText::new(text).size(12.0).color(colors.text));
                    });
            });
    }

    /// Re-run the cheap diagnostics when the document changed.
    /// Debounced document sync plus the server event pump.
    fn pump_language_servers(&mut self, ctx: &egui::Context) {
        if self.lsp_dirty {
            let due = self
                .lsp_change_at
                .map(|at| at.elapsed() >= std::time::Duration::from_millis(220))
                .unwrap_or(true);
            if due {
                self.lsp_dirty = false;
                if let Some(doc) = self.open.get_mut(self.active) {
                    let version = doc.buffer.version();
                    let events = doc.buffer.take_changes();
                    let changes = lsp::incremental_changes(&events, doc.synced_version, version)
                        .unwrap_or_default();
                    doc.synced_version = version;
                    let (language, path, text) =
                        (doc.language.clone(), doc.path.clone(), doc.text.clone());
                    self.lsp.change(&language, &path, &changes, &text);
                }
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
            }
        }
        for response in self.lsp.poll() {
            self.handle_lsp(response);
        }
        if let Some(card) = self.hover_card.as_ref() {
            if std::time::Instant::now() > card.expires {
                self.hover_card = None;
            }
        }
        // Servers talk on their own schedule; keep the frame loop turning so
        // diagnostics land without the user touching anything.
        if self.lsp.any_started() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }

    fn handle_lsp(&mut self, response: lsp::Response) {
        match response {
            lsp::Response::Ready { language } => {
                self.status = format!("{language}: language server ready");
                let docs: Vec<(PathBuf, String)> = self
                    .open
                    .iter()
                    .filter(|doc| doc.language == language)
                    .map(|doc| (doc.path.clone(), doc.text.clone()))
                    .collect();
                for (path, text) in docs {
                    self.lsp.open(&language, &path, &text);
                }
                self.problems_key = (0, 0, 0);
            }
            lsp::Response::Failed { language, message } => {
                self.notify(format!(
                    "{language}: language server unavailable ({message})"
                ));
            }
            lsp::Response::Diagnostics { .. } => {
                self.lsp_epoch += 1;
                self.refresh_problems();
            }
            lsp::Response::Reply {
                kind,
                token,
                result,
                ..
            } => self.apply_lsp_reply(kind, token, result),
            lsp::Response::ReplyFailed { kind, message, .. } => {
                self.status = format!("{}: {message}", lsp_kind_label(kind));
            }
            lsp::Response::Log { .. } => {}
        }
    }

    fn apply_lsp_reply(&mut self, kind: lsp::Kind, token: u64, result: serde_json::Value) {
        match kind {
            lsp::Kind::Completion => {
                if self.completion_token != Some(token) {
                    return;
                }
                let items = ascode_lsp::parse_completion(&result);
                if items.is_empty() {
                    return;
                }
                let Some(state) = self.completion.as_mut() else {
                    return;
                };
                let mut merged: Vec<completion::Item> = items
                    .into_iter()
                    .map(|item| completion::Item {
                        label: item.label.clone(),
                        insert: snippet_to_plain(&item.insert_text),
                        kind: completion_kind(item.kind),
                        detail: item
                            .detail
                            .or_else(|| item.documentation.map(|doc| first_line(&doc)))
                            .unwrap_or_else(|| "language server".into()),
                    })
                    .collect();
                for existing in &state.items {
                    if !merged.iter().any(|item| item.label == existing.label) {
                        merged.push(existing.clone());
                    }
                }
                merged.truncate(60);
                state.items = merged;
                state.selected = state.selected.min(state.items.len().saturating_sub(1));
            }
            lsp::Kind::Hover => {
                let Some(hover) = ascode_lsp::parse_hover(&result) else {
                    self.status = "No hover information".into();
                    return;
                };
                let at = self
                    .caret_screen
                    .map(|rect| rect.left_bottom() + egui::vec2(0.0, 4.0))
                    .unwrap_or(egui::Pos2::new(24.0, 120.0));
                self.hover_card = Some(HoverCard {
                    text: hover.text,
                    at,
                    expires: std::time::Instant::now() + std::time::Duration::from_secs(20),
                });
            }
            lsp::Kind::Definition => {
                let locations = ascode_lsp::parse_locations(&result);
                match locations.first() {
                    Some(location) => {
                        let uri = location.uri.clone();
                        let (line, character) =
                            (location.range.start.line, location.range.start.character);
                        self.goto_location(&uri, line, character);
                        self.notify(format!("Definition: line {}", line + 1));
                    }
                    None => self.notify("No definition found"),
                }
            }
            lsp::Kind::References => {
                let locations = ascode_lsp::parse_locations(&result);
                if locations.is_empty() {
                    self.notify("No references found");
                    return;
                }
                let count = locations.len();
                let items = self.location_items(&locations);
                self.palette = Some(Palette {
                    query: String::new(),
                    items,
                    mode: PaletteMode::References,
                    selected: 0,
                });
                self.status = format!("{count} reference(s)");
            }
            lsp::Kind::Symbols => {
                let symbols = ascode_lsp::parse_symbols(&result);
                if symbols.is_empty() {
                    self.notify("No symbols in this file");
                    return;
                }
                let uri = self
                    .open
                    .get(self.active)
                    .map(|doc| lsp::path_to_uri(&doc.path))
                    .unwrap_or_default();
                let mut flat = Vec::new();
                flatten_symbols(&symbols, 0, &mut flat);
                let items: Vec<(String, String)> = flat
                    .into_iter()
                    .map(|(label, line, character)| (format!("{uri}:{line}:{character}"), label))
                    .collect();
                self.palette = Some(Palette {
                    query: String::new(),
                    items,
                    mode: PaletteMode::Symbols,
                    selected: 0,
                });
            }
            lsp::Kind::WorkspaceSymbols => {
                let symbols = ascode_lsp::parse_workspace_symbols(&result);
                if let Some(palette) = self.palette.as_mut() {
                    if palette.mode == PaletteMode::WorkspaceSymbols {
                        palette.items = symbols
                            .into_iter()
                            .map(|symbol| {
                                let label = if symbol.container.is_empty() {
                                    symbol.name.clone()
                                } else {
                                    format!("{}  {}", symbol.name, symbol.container)
                                };
                                (
                                    format!("{}:{}:{}", symbol.uri, symbol.line, symbol.character),
                                    label,
                                )
                            })
                            .collect();
                        palette.selected = 0;
                    }
                }
            }
            lsp::Kind::Rename => {
                let edit = ascode_lsp::parse_workspace_edit(&result);
                let files = self.apply_workspace_edit(&edit);
                if files == 0 {
                    self.notify("Rename produced no edits");
                } else {
                    self.notify(format!("Renamed symbols in {files} file(s)"));
                }
            }
            lsp::Kind::Format => {
                let edits = ascode_lsp::parse_text_edits(&result);
                if edits.is_empty() {
                    self.notify("Already formatted");
                } else if self.apply_edits_to_active(&edits) {
                    self.notify("Formatted document");
                }
            }
            lsp::Kind::CodeActions => {
                let actions = ascode_lsp::parse_code_actions(&result);
                if actions.is_empty() {
                    self.notify("No code actions available");
                    return;
                }
                let items = actions
                    .iter()
                    .enumerate()
                    .map(|(index, action)| {
                        let label = match &action.kind {
                            Some(kind) => format!("{}  ({kind})", action.title),
                            None => action.title.clone(),
                        };
                        (index.to_string(), label)
                    })
                    .collect();
                self.code_actions = actions;
                self.palette = Some(Palette {
                    query: String::new(),
                    items,
                    mode: PaletteMode::CodeActions,
                    selected: 0,
                });
            }
            lsp::Kind::Signature => {
                let help = ascode_lsp::parse_signature_help(&result);
                self.signature_hint = help.active().map(|signature| {
                    let parameter = help
                        .active_parameter
                        .and_then(|index| signature.parameters.get(index))
                        .map(|param| param.label.clone())
                        .unwrap_or_default();
                    let text = if parameter.is_empty() {
                        signature.label.clone()
                    } else {
                        format!("{}   ▸ {parameter}", signature.label)
                    };
                    (text, std::time::Instant::now())
                });
            }
        }
    }

    fn location_items(&self, locations: &[ascode_lsp::Location]) -> Vec<(String, String)> {
        locations
            .iter()
            .map(|location| {
                let path = lsp::uri_to_path(&location.uri);
                let name = path
                    .as_deref()
                    .and_then(|path| path.strip_prefix(&self.root).ok())
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| location.uri.clone());
                (
                    format!(
                        "{}:{}:{}",
                        location.uri, location.range.start.line, location.range.start.character
                    ),
                    format!(
                        "{name}:{}:{}",
                        location.range.start.line + 1,
                        location.range.start.character + 1
                    ),
                )
            })
            .collect()
    }

    /// Open `uri` and put the caret at `line`/`character` (zero based).
    fn goto_location(&mut self, uri: &str, line: u32, character: u32) {
        let Some(path) = lsp::uri_to_path(uri) else {
            self.status = format!("Cannot open {uri}");
            return;
        };
        self.open_path(&path);
        let Some(doc) = self.open.get(self.active) else {
            return;
        };
        let caret = caret_of(&doc.text, line, character);
        self.set_caret(caret);
        self.needs_job = true;
        self.show_diff = false;
    }

    fn apply_edits_to_active(&mut self, edits: &[ascode_lsp::TextEdit]) -> bool {
        let Some(doc) = self.open.get_mut(self.active) else {
            return false;
        };
        let updated = apply_text_edits(&doc.text, edits);
        doc.text = updated;
        doc.dirty = true;
        doc.sync_from_editor();
        // The server computed these edits from its own copy; without pushing the
        // result back, the next request is answered against stale text.
        self.lsp_dirty = true;
        self.needs_job = true;
        self.problems_key = (0, 0, 0);
        true
    }

    fn apply_workspace_edit(&mut self, edit: &ascode_lsp::WorkspaceEdit) -> usize {
        let mut files = 0;
        for (uri, edits) in &edit.changes {
            let Some(path) = lsp::uri_to_path(uri) else {
                continue;
            };
            if edits.is_empty() {
                continue;
            }
            if self.open.iter().all(|doc| doc.path != path) {
                self.open_path(&path);
            }
            let Some(index) = self.open.iter().position(|doc| doc.path == path) else {
                continue;
            };
            let updated = apply_text_edits(&self.open[index].text, edits);
            let doc = &mut self.open[index];
            doc.text = updated;
            doc.dirty = true;
            doc.sync_from_editor();
            files += 1;
        }
        self.lsp_dirty = true;
        self.needs_job = true;
        self.problems_key = (0, 0, 0);
        files
    }

    fn apply_code_action(&mut self, index: usize) {
        let Some(action) = self.code_actions.get(index).cloned() else {
            return;
        };
        match action.edit {
            Some(edit) => {
                let files = self.apply_workspace_edit(&edit);
                self.notify(format!("{} ({files} file(s))", action.title));
            }
            None => match action.command {
                Some(command) => self.notify(format!(
                    "{} needs the server command `{command}`",
                    action.title
                )),
                None => self.notify(format!("{} has no edits", action.title)),
            },
        }
    }

    fn perform_rename(&mut self, new_name: &str) {
        let Some((language, path, line, character)) = self.caret_context() else {
            return;
        };
        let new_name = new_name.trim().to_string();
        if new_name.is_empty() {
            return;
        }
        match self.lsp.request(
            &language,
            lsp::Kind::Rename,
            &path,
            line,
            character,
            Some(new_name.clone()),
            None,
        ) {
            Some(_) => self.status = format!("Renaming to {new_name}…"),
            None => self.notify(format!("{language}: no language server is running")),
        }
    }

    fn request_hover(&mut self) {
        let Some((language, path, line, character)) = self.caret_context() else {
            return;
        };
        if self
            .lsp
            .request(
                &language,
                lsp::Kind::Hover,
                &path,
                line,
                character,
                None,
                None,
            )
            .is_none()
        {
            self.notify(format!("{language}: no language server is running"));
        }
    }

    fn request_definition(&mut self) {
        let Some((language, path, line, character)) = self.caret_context() else {
            return;
        };
        if self
            .lsp
            .request(
                &language,
                lsp::Kind::Definition,
                &path,
                line,
                character,
                None,
                None,
            )
            .is_none()
        {
            self.notify(format!("{language}: no language server is running"));
        }
    }

    fn request_references(&mut self) {
        let Some((language, path, line, character)) = self.caret_context() else {
            return;
        };
        if self
            .lsp
            .request(
                &language,
                lsp::Kind::References,
                &path,
                line,
                character,
                None,
                None,
            )
            .is_none()
        {
            self.notify(format!("{language}: no language server is running"));
        }
    }

    fn request_symbols(&mut self) {
        let Some((language, path, line, character)) = self.caret_context() else {
            return;
        };
        if self
            .lsp
            .request(
                &language,
                lsp::Kind::Symbols,
                &path,
                line,
                character,
                None,
                None,
            )
            .is_none()
        {
            self.notify(format!("{language}: no language server is running"));
        }
    }

    /// Open the workspace symbol palette and ask the server for everything it
    /// knows; the query is re-sent as the user types.
    fn request_workspace_symbols(&mut self) {
        self.open_palette(PaletteMode::WorkspaceSymbols);
        self.symbol_query = None;
        self.send_symbol_query(String::new());
    }

    fn send_symbol_query(&mut self, query: String) {
        let Some((language, path, line, character)) = self.caret_context() else {
            self.notify("Open a file before searching the workspace");
            return;
        };
        if self.symbol_query.as_deref() == Some(query.as_str()) {
            return;
        }
        let sent = self
            .lsp
            .request(
                &language,
                lsp::Kind::WorkspaceSymbols,
                &path,
                line,
                character,
                Some(query.clone()),
                None,
            )
            .is_some();
        if sent {
            self.symbol_query = Some(query);
        } else {
            self.notify(format!("{language}: no language server is running"));
        }
    }

    fn request_format(&mut self) {
        let Some((language, path, line, character)) = self.caret_context() else {
            return;
        };
        if self
            .lsp
            .request(
                &language,
                lsp::Kind::Format,
                &path,
                line,
                character,
                None,
                None,
            )
            .is_none()
        {
            self.notify(format!("{language}: no language server is running"));
        }
    }

    fn request_code_actions(&mut self) {
        let Some((language, path, line, character)) = self.caret_context() else {
            return;
        };
        // Servers match assists against the range they cover, so widen a
        // caret-only request to the diagnostic under the caret.
        let end = self
            .lsp
            .diagnostics_for(&path)
            .iter()
            .find(|d| {
                (d.line, d.character) <= (line, character)
                    && (line, character) <= (d.end_line, d.end_character)
            })
            .map(|d| (d.end_line, d.end_character))
            .unwrap_or((line, character));
        let range = Some((line, character, end.0, end.1));
        if self
            .lsp
            .request(
                &language,
                lsp::Kind::CodeActions,
                &path,
                line,
                character,
                None,
                range,
            )
            .is_none()
        {
            self.notify(format!("{language}: no language server is running"));
        }
    }

    fn request_signature(&mut self) {
        let Some((language, path, line, character)) = self.caret_context() else {
            return;
        };
        self.lsp.request(
            &language,
            lsp::Kind::Signature,
            &path,
            line,
            character,
            None,
            None,
        );
    }

    /// Language, path and zero-based caret position of the active document.
    fn caret_context(&self) -> Option<(String, PathBuf, u32, u32)> {
        let doc = self.open.get(self.active)?;
        let (line, character) = line_char_of(&doc.text, self.caret_char);
        Some((doc.language.clone(), doc.path.clone(), line, character))
    }

    /// Signature help for the call the caret is inside, shown above it.
    fn signature_popup(&mut self, ctx: &egui::Context) {
        let Some((text, shown)) = self.signature_hint.as_ref() else {
            return;
        };
        if shown.elapsed() > std::time::Duration::from_secs(10) {
            self.signature_hint = None;
            return;
        }
        let Some(caret) = self.caret_screen else {
            return;
        };
        let colors = self.colors;
        let screen = ctx.content_rect();
        let pos = egui::pos2(
            caret
                .left()
                .clamp(screen.left() + 8.0, (screen.right() - 320.0).max(8.0)),
            (caret.top() - 30.0).max(screen.top() + 8.0),
        );
        egui::Area::new(egui::Id::new("signature-help"))
            .order(egui::Order::Tooltip)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(colors.side_bar)
                    .stroke(egui::Stroke::new(1.0_f32, colors.border))
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(text)
                                .font(egui::FontId::monospace(11.5))
                                .color(colors.text),
                        );
                    });
            });
    }

    /// The hover result, as a floating card under the caret.
    fn hover_card(&mut self, ctx: &egui::Context) {
        let Some(card) = self.hover_card.as_ref() else {
            return;
        };
        let colors = self.colors;
        let screen = ctx.content_rect();
        let width = 460.0_f32.min(screen.width() - 24.0);
        let mut close = false;
        egui::Area::new(egui::Id::new("hover-card"))
            .order(egui::Order::Tooltip)
            .fixed_pos(card.at)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(colors.side_bar)
                    .stroke(egui::Stroke::new(1.0_f32, colors.border))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_max_width(width);
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .show(ui, |ui| {
                                hover_markdown(ui, &card.text, colors);
                            });
                        if ui.small_button("Dismiss").clicked() {
                            close = true;
                        }
                    });
            });
        if close {
            self.hover_card = None;
        }
    }

    fn refresh_problems(&mut self) {
        let Some(doc) = self.open.get(self.active) else {
            self.problems.clear();
            return;
        };
        let key = (doc.text.len(), doc.buffer.version(), self.lsp_epoch);
        if key == self.problems_key {
            return;
        }
        self.problems_key = key;
        let raw: Vec<String> = doc.text.split('\n').map(|line| line.to_string()).collect();
        let code = editing::code_only(&doc.tokens);
        let mut known: Vec<&'static str> = doc.highlighter.keywords().to_vec();
        known.extend_from_slice(doc.highlighter.types());
        // A language server reports far more than the heuristic pass can, so
        // when one is attached its diagnostics replace the syntactic guesses
        // instead of being mixed with them.
        let mut found: Vec<editing::Problem> = if self.lsp.running(&doc.language) {
            self.lsp
                .diagnostics_for(&doc.path)
                .iter()
                .map(lsp_problem)
                .collect()
        } else {
            editing::problems(&code, &raw)
        };
        found.extend(editing::keyword_typos(&code, &raw, &known));
        found.sort_by_key(|problem| (problem.line, problem.character));
        found.dedup_by(|a, b| {
            a.line == b.line && a.character == b.character && a.message == b.message
        });
        self.problems = found;
    }

    /// The welcome tab: VS Code's start page, rebranded.
    fn welcome(&mut self, ui: &mut egui::Ui) {
        let colors = self.colors;
        let mut action: Option<&'static str> = None;
        let mut show_on_startup = self.welcome_on_startup;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(28.0);
                ui.vertical_centered(|ui| {
                    let (mark_rect, _) =
                        ui.allocate_exact_size(egui::Vec2::splat(44.0), egui::Sense::hover());
                    icons::mark(ui.painter(), mark_rect);
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("AsCode").size(30.0).color(colors.text));
                    ui.add_space(2.0);
                    ui.label(
                        egui::RichText::new("Editing evolved")
                            .size(15.0)
                            .color(colors.muted),
                    );
                });
                ui.add_space(24.0);
                let width = ui.available_width().min(860.0);
                if width < 640.0 {
                    // One column: the two-column layout does not survive a
                    // phone-sized editor area.
                    let margin = ((ui.available_width() - width) * 0.5).max(12.0);
                    ui.horizontal(|ui| {
                        ui.add_space(margin);
                        ui.vertical(|ui| {
                            ui.set_max_width(width - 2.0 * margin);
                            self.welcome_start(ui, &mut action);
                            ui.add_space(22.0);
                            self.welcome_learn(ui, &mut action);
                        });
                    });
                } else {
                    let margin = ((ui.available_width() - width) * 0.5).max(12.0);
                    let column = width * 0.46;
                    ui.horizontal_top(|ui| {
                        ui.add_space(margin);
                        ui.vertical(|ui| {
                            ui.set_max_width(column);
                            ui.set_min_width(column);
                            self.welcome_start(ui, &mut action);
                        });
                        ui.add_space(36.0);
                        ui.vertical(|ui| {
                            ui.set_max_width(column);
                            ui.set_min_width(column);
                            self.welcome_learn(ui, &mut action);
                        });
                    });
                }
                ui.add_space(28.0);
                ui.vertical_centered(|ui| {
                    ui.checkbox(&mut show_on_startup, "Show welcome page on startup");
                });
                ui.add_space(20.0);
            });
        if show_on_startup != self.welcome_on_startup {
            self.welcome_on_startup = show_on_startup;
            self.settings.set(
                "workbench.startupEditor",
                serde_json::Value::Bool(show_on_startup),
            );
            save_settings(&self.settings);
        }
        if let Some(path) = self.pending_recent.take() {
            self.open_path(&path);
        }
        if let Some(path) = self.pending_folder.take() {
            self.open_folder(&path);
        }
        if let Some(action) = action {
            self.menu_action(action);
        }
    }

    fn welcome_start(&mut self, ui: &mut egui::Ui, action: &mut Option<&'static str>) {
        let colors = self.colors;
        section(ui, "Start", colors);
        for (label, id) in [
            ("New File...", "file.new"),
            ("Open File...", "workbench.action.files.openFile"),
            ("Open Folder...", "workbench.action.files.openFolder"),
            ("Open Workspace...", "workbench.action.files.openWorkspace"),
            (
                "Add Folder to Workspace...",
                "workbench.action.files.addFolder",
            ),
            ("Clone Git Repository...", "git.clone"),
        ] {
            if start_link(ui, label, colors) {
                *action = Some(id);
            }
        }
        ui.add_space(22.0);
        section(ui, "Recent", colors);
        if self.open.is_empty() && self.recent.is_empty() {
            ui.label(
                egui::RichText::new("You have no recently opened files.")
                    .size(12.0)
                    .color(colors.muted),
            );
        }
        let mut open: Option<usize> = None;
        for (index, doc) in self.open.iter().enumerate() {
            if start_link(ui, &doc.title(), colors) {
                open = Some(index);
            }
        }
        let recent: Vec<PathBuf> = self
            .recent
            .iter()
            .filter(|path| !self.open.iter().any(|doc| &doc.path == *path))
            .take(6)
            .cloned()
            .collect();
        for path in recent {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            if start_link(ui, &name, colors) {
                self.pending_recent = Some(path.clone());
            }
        }
        if let Some(index) = open {
            self.active = index;
            self.show_welcome = false;
            self.needs_job = true;
        }
    }

    fn welcome_learn(&mut self, ui: &mut egui::Ui, action: &mut Option<&'static str>) {
        let colors = self.colors;
        section(ui, "Recommended", colors);
        card(
            ui,
            colors,
            "AsCode Guide",
            "Everything this workbench can do, from the command palette to the built-in terminal.",
            action,
            "help.readme",
        );
        ui.add_space(20.0);
        section(ui, "Walkthroughs", colors);
        let mut pick = None;
        for page in walkthrough::catalog() {
            let done = self.walkthrough_progress.done_count(&page);
            let subtitle = format!("{}/{} · {}", done, page.steps.len(), page.subtitle);
            if walkthrough(ui, colors, page.title, &subtitle) {
                pick = Some(page.id);
            }
        }
        if let Some(id) = pick {
            self.open_walkthrough(id);
        }
        ui.add_space(20.0);
        section(ui, "Projects", colors);
        let recent: Vec<PathBuf> = self.recent_projects.list().into_iter().take(5).collect();
        if recent.is_empty() {
            ui.label(
                egui::RichText::new("Folders you open appear here.")
                    .size(12.0)
                    .color(colors.muted),
            );
        }
        for path in recent {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            if start_link(ui, &format!("{name}  {}", path.display()), colors) {
                self.pending_folder = Some(path);
            }
        }
    }

    fn browser_window(&mut self, ctx: &egui::Context) {
        let Some(mut browser) = self.browser.take() else {
            return;
        };
        let mut close = false;
        let mut open_file = None;
        let mut picked_dir = None;
        let mut vsix = None;
        let colors = self.colors;
        egui::Window::new("Files")
            .collapsible(false)
            .resizable(true)
            .default_size([
                (ctx.content_rect().width() - 32.0).clamp(280.0, 560.0),
                (ctx.content_rect().height() - 96.0).clamp(320.0, 520.0),
            ])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .add_sized([70.0, 32.0], egui::Button::new("⬆ Up"))
                        .clicked()
                    {
                        if let Some(parent) = browser.dir.parent() {
                            let parent = parent.to_path_buf();
                            browser.navigate(parent);
                        }
                    }
                    let go = ui
                        .add_sized(
                            [ui.available_width(), 32.0],
                            egui::TextEdit::singleline(&mut browser.path_edit)
                                .hint_text("type a path"),
                        )
                        .lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if go {
                        let typed = PathBuf::from(browser.path_edit.trim());
                        if typed.is_dir() {
                            browser.navigate(typed);
                        } else {
                            self.status = format!("Not a folder: {}", typed.display());
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    let paths = ascode_platform::PlatformPaths::resolve();
                    let places = [
                        ("Workspace", self.root.clone()),
                        ("App data", paths.data_dir.clone()),
                        ("Cache", paths.cache_dir.clone()),
                    ];
                    for (label, path) in places {
                        if ui.small_button(label).clicked() && path.is_dir() {
                            browser.navigate(path);
                        }
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height((ui.available_height() - 120.0).max(160.0))
                    .show(ui, |ui| {
                        if browser.entries.is_empty() {
                            ui.label("Empty folder");
                        }
                        for (path, name, is_dir) in browser.entries.clone() {
                            let label = if is_dir {
                                format!("{name}/")
                            } else {
                                name.clone()
                            };
                            if ui
                                .add_sized([ui.available_width(), 34.0], egui::Button::new(label))
                                .clicked()
                            {
                                if is_dir {
                                    browser.navigate(path);
                                } else if browser.purpose == BrowserPurpose::InstallVsix {
                                    vsix = Some(path);
                                    close = true;
                                } else {
                                    open_file = Some(path);
                                }
                            }
                        }
                    });
                if browser.purpose != BrowserPurpose::OpenFile {
                    ui.separator();
                    let label = match browser.purpose {
                        BrowserPurpose::AddFolder => "Add this folder to the workspace",
                        _ => "Open this folder",
                    };
                    let button =
                        egui::Button::new(egui::RichText::new(label).color(Color32::WHITE))
                            .fill(colors.accent);
                    if ui.add_sized([ui.available_width(), 34.0], button).clicked() {
                        picked_dir = Some((browser.dir.clone(), browser.purpose));
                        close = true;
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - 240.0).max(120.0);
                    let field = ui.add_sized(
                        [width, 32.0],
                        egui::TextEdit::singleline(&mut browser.new_name).hint_text("file name"),
                    );
                    if browser.focus_new {
                        field.request_focus();
                        browser.focus_new = false;
                    }
                    if ui
                        .add_sized([110.0, 32.0], egui::Button::new("Create file"))
                        .clicked()
                    {
                        let name = browser.new_name.trim().to_string();
                        if !name.is_empty() {
                            let path = browser.dir.join(&name);
                            match ascode_platform::write_atomic(&path, b"") {
                                Ok(()) => open_file = Some(path),
                                Err(error) => self.status = format!("Create failed: {error}"),
                            }
                        }
                    }
                    if ui
                        .add_sized([110.0, 32.0], egui::Button::new("Create folder"))
                        .clicked()
                    {
                        let name = browser.new_name.trim().to_string();
                        if !name.is_empty() {
                            let path = browser.dir.join(&name);
                            match std::fs::create_dir_all(&path) {
                                Ok(()) => {
                                    browser.new_name.clear();
                                    browser.refresh();
                                    self.status = format!("Created folder {}", path.display());
                                }
                                Err(error) => self.status = format!("mkdir failed: {error}"),
                            }
                        }
                    }
                });
            });
        if let Some(path) = open_file {
            self.open_path(&path);
            self.refresh_tree();
            close = true;
        }
        if let Some(path) = vsix {
            self.install_extension(&path);
        }
        if let Some((dir, purpose)) = picked_dir {
            match purpose {
                BrowserPurpose::AddFolder => self.add_folder(&dir),
                _ => self.open_folder(&dir),
            }
        }
        if !close {
            self.browser = Some(browser);
        }
    }

    fn install_extension(&mut self, vsix: &Path) {
        let dir = ascode_platform::PlatformPaths::resolve().extensions_dir();
        if let Err(error) = std::fs::create_dir_all(&dir) {
            self.notify(format!("Cannot create {}: {error}", dir.display()));
            return;
        }
        match ascode_ext::install_vsix(vsix, &dir) {
            Ok(installed) => {
                if let Some(host) = self.extension_host.as_mut() {
                    if let Err(error) = host.activate(&installed) {
                        self.notify(format!(
                            "{} failed to activate: {error}",
                            installed.manifest.id()
                        ));
                    }
                }
                for command in &installed.manifest.contributes.commands {
                    self.commands.register(
                        Command::new(command.command.clone(), command.title.clone())
                            .with_category("Extension"),
                    );
                }
                self.extensions.refresh(&self.settings);
                self.show_activity(Activity::Extensions);
                self.notify(format!(
                    "Installed {} ({})",
                    installed.manifest.label(),
                    installed.manifest.id()
                ));
            }
            Err(error) => self.notify(format!("Install failed: {error}")),
        }
    }

    /// Add a folder to the open workspace instead of replacing it.
    fn add_folder(&mut self, path: &Path) {
        if self.folders.iter().any(|folder| folder.path == path) {
            self.notify(format!("{} is already in the workspace", path.display()));
            return;
        }
        self.folders.push(ascode_workspace::Folder::new(path));
        self.refresh_tree();
        self.watch_workspace();
        self.project_view.refresh(&self.folders);
        self.notify(format!("Added {} to the workspace", path.display()));
    }

    fn save_workspace(&mut self) {
        let target = self.root.join(ascode_workspace::projects::WORKSPACE_FILE);
        let workspace = ascode_workspace::WorkspaceFile::new(self.folders.clone());
        match workspace.save(&target) {
            Ok(()) => self.notify(format!("Saved {}", target.display())),
            Err(error) => self.notify(format!("Could not save workspace: {error}")),
        }
    }

    fn palette_window(&mut self, ctx: &egui::Context) {
        let Some(mut palette) = self.palette.take() else {
            return;
        };
        let mut close = false;
        egui::Window::new(match palette.mode {
            PaletteMode::Commands => "Command Palette",
            PaletteMode::Files => "Go to File",
            PaletteMode::GotoLine => "Go to Line",
            PaletteMode::Language => "Change Language Mode",
            PaletteMode::Symbols => "Go to Symbol in File",
            PaletteMode::WorkspaceSymbols => "Go to Symbol in Workspace",
            PaletteMode::References => "References",
            PaletteMode::CodeActions => "Code Actions",
            PaletteMode::Rename => "Rename Symbol",
            PaletteMode::Themes => "Color Theme",
        })
        .collapsible(false)
        .resizable(true)
        .default_width(600.0)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 8.0])
        .show(ctx, |ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut palette.query)
                    .hint_text(if palette.mode == PaletteMode::WorkspaceSymbols {
                        "Type to search symbols across the workspace"
                    } else {
                        "Type to filter"
                    })
                    .desired_width(f32::INFINITY),
            );
            response.request_focus();
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
            let query = palette.query.to_lowercase();
            let matches: Vec<(String, String)> = palette
                .items
                .iter()
                .filter(|(id, label)| {
                    // The server already ranked and filtered these; re-filtering
                    // here would drop the matches it found semantically.
                    palette.mode == PaletteMode::WorkspaceSymbols
                        || query.is_empty()
                        || label.to_lowercase().contains(&query)
                        || id.to_lowercase().contains(&query)
                })
                .cloned()
                .collect();
            if response.changed() {
                palette.selected = 0;
                if palette.mode == PaletteMode::WorkspaceSymbols {
                    self.send_symbol_query(palette.query.clone());
                }
            }
            let last = matches.len().saturating_sub(1);
            if ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                palette.selected = (palette.selected + 1).min(last);
            }
            if ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                palette.selected = palette.selected.saturating_sub(1);
            }
            palette.selected = palette.selected.min(last);
            ui.separator();
            let mut chosen = None;
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if palette.mode == PaletteMode::GotoLine {
                        let line: u32 = palette.query.parse().unwrap_or(1);
                        if ui.button(format!("Go to line {line}")).clicked() || enter {
                            self.goto_line(line);
                            close = true;
                        }
                        return;
                    }
                    if palette.mode == PaletteMode::Rename {
                        let name = palette.query.clone();
                        let go = enter && !name.trim().is_empty();
                        if ui
                            .add_enabled(
                                !name.trim().is_empty(),
                                egui::Button::new(format!("Rename to {name}")),
                            )
                            .clicked()
                            || go
                        {
                            self.perform_rename(&name);
                            close = true;
                        }
                        ui.label(
                            egui::RichText::new("Type the new name, then press Enter.")
                                .size(11.0)
                                .color(self.colors.muted),
                        );
                        return;
                    }
                    for (index, (id, label)) in matches.iter().enumerate() {
                        let added = ui
                            .selectable_label(index == palette.selected, label)
                            .clicked();
                        if added {
                            chosen = Some(id.clone());
                        }
                    }
                    if matches.is_empty() {
                        ui.label(
                            egui::RichText::new("No matching results").color(self.colors.muted),
                        );
                    }
                });
            if let Some(id) = chosen {
                let query = palette.query.clone();
                self.palette_choose(palette.mode, &id, &query);
                close = true;
            }
            // Modes handled inside the list area act on Enter themselves; running
            // this as well applied their edit twice.
            if !close && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                if let Some((id, _)) = matches.get(palette.selected).or_else(|| matches.first()) {
                    let id = id.clone();
                    let query = palette.query.clone();
                    self.palette_choose(palette.mode, &id, &query);
                    close = true;
                } else if palette.mode == PaletteMode::Rename {
                    let query = palette.query.clone();
                    self.perform_rename(&query);
                    close = true;
                }
            }
        });
        if !close {
            self.palette = Some(palette);
        } else {
            // Without this the keyboard belongs to nobody once the palette
            // disappears, and arrows/typing go nowhere.
            ctx.memory_mut(|memory| memory.request_focus(editor_widget_id(self.active)));
        }
    }

    /// Act on a palette selection. One entry point keeps the click and Enter
    /// paths from drifting apart.
    fn palette_choose(&mut self, mode: PaletteMode, id: &str, query: &str) {
        match mode {
            PaletteMode::Commands => self.run_command(id),
            PaletteMode::Files => self.open_path(Path::new(id)),
            PaletteMode::Language => self.set_language(id),
            PaletteMode::GotoLine => {
                let line: u32 = query.parse().unwrap_or(1);
                self.goto_line(line);
            }
            PaletteMode::Symbols | PaletteMode::WorkspaceSymbols | PaletteMode::References => {
                if let Some((uri, line, character)) = split_location(id) {
                    self.goto_location(&uri, line, character);
                }
            }
            PaletteMode::CodeActions => {
                if let Ok(index) = id.parse::<usize>() {
                    self.apply_code_action(index);
                }
            }
            PaletteMode::Rename => self.perform_rename(query),
            PaletteMode::Themes => self.pick_theme(id),
        }
    }

    /// Apply a theme picked from the palette, live and persisted.
    fn pick_theme(&mut self, name: &str) {
        if !Theme::all().iter().any(|theme| theme.name == name) {
            return;
        }
        let mut next = self.settings.clone();
        next.set(
            "workbench.colorTheme",
            serde_json::Value::String(name.to_string()),
        );
        self.apply_settings(next);
        self.facts.theme_changed = true;
        self.notify(format!("Theme: {name}"));
    }

    fn open_theme_palette(&mut self) {
        self.open_palette(PaletteMode::Themes);
    }

    /// Re-run content detection on files whose name says nothing, so pasting a
    /// JSON blob into `notes` highlights it as JSON.
    fn auto_detect_language(&mut self) {
        let Some(doc) = self.open.get(self.active) else {
            return;
        };
        if doc.language_explicit {
            return;
        }
        if ascode_syntax::language_id_for_path(&doc.path.to_string_lossy())
            != ascode_syntax::LanguageId::PlainText
        {
            return;
        }
        let detection = ascode_syntax::detect_content(&doc.text);
        if detection.id == ascode_syntax::LanguageId::PlainText
            || detection.id.as_str() == doc.language
        {
            return;
        }
        let before = doc.language.clone();
        let label = detection.id.display().to_string();
        let explain = detection.explain();
        let Some(doc) = self.open.get_mut(self.active) else {
            return;
        };
        doc.apply_language(detection.id);
        self.needs_job = true;
        if detection.is_confident() && before == "plaintext" {
            self.notify(format!("Detected {label} {explain}"));
        }
    }

    /// Re-highlight the active document as another language, or hand it back
    /// to the detector.
    fn set_language(&mut self, id: &str) {
        let text = self
            .active_doc()
            .map(|doc| doc.text.clone())
            .unwrap_or_default();
        let Some(doc) = self.open.get_mut(self.active) else {
            return;
        };
        if id == "__auto" {
            doc.language_explicit = false;
        } else if let Some(language) = ascode_syntax::language_for_id_str(id) {
            doc.language_explicit = true;
            doc.highlighter = Highlighter::new(language);
            doc.language = id.to_string();
        } else {
            return;
        }
        if !doc.language_explicit {
            let detection = ascode_syntax::detect_content(&text);
            doc.apply_language(detection.id);
        }
        doc.rehighlight();
        self.needs_job = true;
        let label = ascode_syntax::LanguageId::from_name(&doc.language)
            .map(|id| id.display().to_string())
            .unwrap_or_else(|| doc.language.clone());
        let suffix = if doc.language_explicit { "" } else { " (auto)" };
        self.notify(format!("Language mode: {label}{suffix}"));
    }

    /// Flip the document between LF and CRLF, like clicking the status bar.
    fn toggle_eol(&mut self) {
        let Some(doc) = self.open.get_mut(self.active) else {
            return;
        };
        let crlf = doc.text.contains("\r\n");
        if crlf {
            doc.text = doc.text.replace("\r\n", "\n");
        } else {
            doc.text = doc.text.replace('\n', "\r\n");
        }
        doc.dirty = true;
        doc.sync_from_editor();
        self.needs_job = true;
        let label = if crlf { "LF" } else { "CRLF" };
        self.notify(format!("Line endings: {label}"));
    }

    /// Step the tab size through 2, 4 and 8 and remember it.
    fn cycle_indent(&mut self) {
        let current = self.settings.tab_size();
        let next = match current {
            2 => 4,
            4 => 8,
            _ => 2,
        };
        self.settings
            .set("editor.tabSize", serde_json::Value::from(next as i64));
        save_settings(&self.settings);
        self.notify(format!("Tab size: {next}"));
    }

    fn goto_line(&mut self, line: u32) {
        let Some(doc) = self.open.get(self.active) else {
            return;
        };
        let caret = caret_of(&doc.text, line.saturating_sub(1), 0);
        self.set_caret(caret);
        self.status = format!("Moved to line {line}");
    }

    /// Move the editor caret and the status bar together.
    fn set_caret(&mut self, caret: usize) {
        let Some(doc) = self.open.get_mut(self.active) else {
            return;
        };
        let caret = caret.min(doc.text.chars().count());
        let byte = doc
            .text
            .char_indices()
            .nth(caret)
            .map(|(offset, _)| offset)
            .unwrap_or(doc.text.len());
        self.caret_char = caret;
        self.pending_caret = Some(caret);
        self.cursor = doc.buffer.position_at(byte);
    }
}

// ------------------------------------------------------------------ helpers

/// Stable widget id per editor pane, so the caret can be placed from code.
fn editor_widget_id(index: usize) -> egui::Id {
    egui::Id::new(("ascode-editor", index))
}

/// The colour of a suggestion's badge, following VS Code's icon colours.
fn kind_color(kind: completion::Kind, colors: chrome::Colors) -> Color32 {
    match kind {
        completion::Kind::Keyword => Color32::from_rgb(0xC5, 0x86, 0xC0),
        completion::Kind::Type => Color32::from_rgb(0x4E, 0xC9, 0xB0),
        completion::Kind::Function => Color32::from_rgb(0xDC, 0xDC, 0xAA),
        completion::Kind::Variable => Color32::from_rgb(0x9C, 0xDC, 0xFE),
        completion::Kind::Constant => Color32::from_rgb(0x4F, 0xC1, 0xFF),
        completion::Kind::Module => Color32::from_rgb(0xC5, 0x86, 0xC0),
        completion::Kind::Snippet => Color32::from_rgb(0xF9, 0x77, 0x9F),
        completion::Kind::Text => colors.muted,
    }
}

fn menu_item(ui: &mut egui::Ui, label: &str, shortcut: &str) -> bool {
    // Drawn by hand: a button centres its label and lets the shortcut run past
    // the popup, which clipped the right column.
    let (rect, response) = ui.allocate_exact_size(egui::vec2(248.0, 22.0), egui::Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, 3.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let painter = ui.painter();
    let font = egui::FontId::proportional(13.0);
    painter.text(
        egui::Pos2::new(rect.left() + 10.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font.clone(),
        ui.visuals().text_color(),
    );
    if !shortcut.is_empty() {
        painter.text(
            egui::Pos2::new(rect.right() - 10.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            shortcut,
            font,
            ui.visuals().weak_text_color(),
        );
    }
    response.clicked()
}

fn section(ui: &mut egui::Ui, title: &str, colors: chrome::Colors) {
    ui.label(egui::RichText::new(title).size(14.0).color(colors.text));
    ui.add_space(2.0);
}

fn start_link(ui: &mut egui::Ui, label: &str, colors: chrome::Colors) -> bool {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(14.0), egui::Sense::hover());
        icons::paint(
            ui.painter(),
            rect,
            icons::Icon::ChevronRight,
            colors.link,
            1.0,
        );
        ui.add(egui::Link::new(
            egui::RichText::new(label).size(13.0).color(colors.link),
        ))
        .clicked()
    })
    .inner
}

fn card(
    ui: &mut egui::Ui,
    colors: chrome::Colors,
    title: &str,
    body: &str,
    action: &mut Option<&'static str>,
    id: &'static str,
) {
    egui::Frame::NONE
        .fill(colors.hover)
        .stroke(egui::Stroke::new(1.0_f32, colors.border))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(title).size(13.0).color(colors.text));
            ui.add_space(2.0);
            ui.label(egui::RichText::new(body).size(12.0).color(colors.muted));
            ui.add_space(6.0);
            if ui
                .add(egui::Link::new(
                    egui::RichText::new("Open the guide")
                        .size(12.0)
                        .color(colors.link),
                ))
                .clicked()
            {
                *action = Some(id);
            }
        });
}

fn walkthrough(ui: &mut egui::Ui, colors: chrome::Colors, title: &str, subtitle: &str) -> bool {
    let response = egui::Frame::NONE
        .fill(colors.hover)
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width((ui.available_width() - 22.0).max(120.0));
            ui.horizontal(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(22.0), egui::Sense::hover());
                icons::paint(ui.painter(), rect, icons::Icon::Debug, colors.accent, 1.2);
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(title).size(13.0).color(colors.text));
                    ui.label(egui::RichText::new(subtitle).size(11.0).color(colors.muted));
                });
            });
        })
        .response;
    let response = response.interact(egui::Sense::click());
    response.clicked()
}

/// Persist the settings file next to the user's other AsCode state.
fn save_settings(settings: &Settings) {
    let paths = ascode_platform::PlatformPaths::resolve();
    let file = paths.settings_file();
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(error) = std::fs::write(&file, settings.to_pretty_string()) {
        log::warn!("cannot write {}: {error}", file.display());
    }
}

impl eframe::App for EditorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump_file_events();
        self.pump_presence(ctx);
        if !self.watchers.is_empty() {
            // Disk changes cannot wake egui by themselves; poll while idle.
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        let rect = ctx.content_rect();
        self.narrow = rect.width() < 600.0;
        if rect != self.last_rect {
            if rect.height() < self.last_rect.height() - 1.0 {
                self.reveal_caret = true;
            }
            self.last_rect = rect;
            log::info!("content_rect now {rect:?}");
        }
        #[cfg(target_os = "android")]
        let ime = {
            android_ime::ensure_immersive();
            android_ime::ime_height_px() as f32 / ctx.pixels_per_point()
        };
        #[cfg(not(target_os = "android"))]
        let ime: f32 = 0.0;
        if ime > 0.0 {
            let limit = rect.height() * 0.6;
            egui::TopBottomPanel::bottom("soft-keyboard")
                .exact_height(ime.min(limit))
                .frame(egui::Frame::NONE)
                .show(ctx, |_| {});
        }
        // The keyboard (or a panel) takes the bottom of the window, so a caret
        // that sat near it is now hidden: ask the editor to bring it back.
        if ime > self.ime_height + 1.0 {
            self.reveal_caret = true;
        }
        self.ime_height = ime;
        // Android drops the surface while a system dialog is up; a slow
        // heartbeat keeps the window from staying black afterwards.
        if cfg!(target_os = "android") {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        self.pump_background(ctx);
        self.handle_shortcuts(ctx);
        self.pump_language_servers(ctx);
        self.poll_ai(ctx);
        self.poll_inline_suggestion(ctx);
        self.editor_keys(ctx);
        // A phone fits one pane: the explorer is drawn full width, which would
        // leave the panel zero wide, so opening the panel dismisses it.
        if self.panel && !self.panel_was_open && self.narrow {
            self.sidebar = false;
        }
        self.panel_was_open = self.panel;
        self.title_bar(ctx);
        self.status_bar(ctx);
        self.activity_bar(ctx);
        self.side_bar(ctx);
        self.panel(ctx);
        self.tab_strip(ctx);
        self.breadcrumbs(ctx);
        self.editor(ctx);
        self.ai_panel(ctx);
        self.reveal_caret = false;
        self.palette_window(ctx);
        self.signature_popup(ctx);
        self.hover_card(ctx);
        self.browser_window(ctx);
        self.refresh_completion(ctx);
        self.toast_window(ctx);
        self.wizard_window(ctx);
        self.accounts_window(ctx);
        self.dialogs(ctx);
        self.notifications_window(ctx);
        if let Some(splash) = self.splash.as_mut() {
            if splash.show(ctx) {
                self.splash = None;
            }
        }
        self.refresh_problems();
        if self.detect_pending {
            self.detect_pending = false;
            self.auto_detect_language();
        }
        if self.panel_tab == PanelTab::Terminal && self.panel {
            self.poll_terminal();
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

/// The files the welcome page offers, restored from settings.
fn load_recent(settings: &Settings) -> Vec<PathBuf> {
    settings
        .get("workbench.recentFiles")
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(PathBuf::from))
                .filter(|path| path.exists())
                .collect()
        })
        .unwrap_or_default()
}

/// Workspace root: `ASCODE_DATA_DIR` when the platform sets one (Android),
/// otherwise the process working directory.
fn default_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("ASCODE_DATA_DIR") {
        return PathBuf::from(dir);
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// A fresh Android install has no files and no way to create them without a
/// keyboard, so the workspace starts with a short guide and a sample file.
fn seed_workspace(root: &Path) {
    let empty = std::fs::read_dir(root)
        .map(|mut d| d.next().is_none())
        .unwrap_or(true);
    if !empty {
        return;
    }
    let readme = "# Welcome to AsCode\n\n\
AsCode is a Rust rebuild of the VS Code workbench. This file is editable: tap\
 it and the on-screen keyboard appears.\n\n\
## Getting around\n\n\
- **Open** browses the workspace folder.\n\
- **New** creates a file or folder.\n\
- **Save** writes the current editor to disk.\n\
- **Cmds** is the command palette (everything is a command).\n\
- **Find** searches every file in the workspace.\n\
- **Term** opens a shell in the workspace.\n\n\
Files live in the app's private folder, so nothing else on the device can\n\
read or change them.\n";
    let _ = std::fs::write(root.join("README.md"), readme);
    let _ = std::fs::create_dir_all(root.join("src"));
    let _ = std::fs::write(
        root.join("src/main.rs"),
        "fn main() {\n    let editor = \"AsCode\";\n    println!(\"hello from {editor}\");\n}\n",
    );
}

fn path_to_uri(path: &Path) -> String {
    ascode_platform::path_to_uri(path)
}

fn is_function_key(key: egui::Key) -> bool {
    matches!(
        key,
        egui::Key::F1
            | egui::Key::F2
            | egui::Key::F3
            | egui::Key::F4
            | egui::Key::F5
            | egui::Key::F6
            | egui::Key::F7
            | egui::Key::F8
            | egui::Key::F9
            | egui::Key::F10
            | egui::Key::F11
            | egui::Key::F12
            | egui::Key::ArrowUp
            | egui::Key::ArrowDown
            | egui::Key::ArrowLeft
            | egui::Key::ArrowRight
            | egui::Key::Escape
            | egui::Key::Enter
            | egui::Key::Tab
            | egui::Key::Backspace
            | egui::Key::Delete
            | egui::Key::Home
            | egui::Key::End
            | egui::Key::PageUp
            | egui::Key::PageDown
    )
}

/// A hover result shown until it is dismissed or times out.
struct HoverCard {
    text: String,
    at: egui::Pos2,
    expires: std::time::Instant,
}

fn lsp_problem(diagnostic: &ascode_lsp::Diagnostic) -> editing::Problem {
    let length = diagnostic
        .end_character
        .saturating_sub(diagnostic.character)
        .max(1);
    editing::Problem {
        line: diagnostic.line,
        character: diagnostic.character,
        message: match &diagnostic.source {
            Some(source) if !source.is_empty() => format!("{} ({source})", diagnostic.message),
            _ => diagnostic.message.clone(),
        },
        severity: match diagnostic.severity {
            1 => editing::Severity::Error,
            2 => editing::Severity::Warning,
            _ => editing::Severity::Info,
        },
        length,
    }
}

fn lsp_kind_label(kind: lsp::Kind) -> &'static str {
    match kind {
        lsp::Kind::Completion => "Completion",
        lsp::Kind::Hover => "Hover",
        lsp::Kind::Definition => "Definition",
        lsp::Kind::References => "References",
        lsp::Kind::Rename => "Rename",
        lsp::Kind::Format => "Format",
        lsp::Kind::Symbols => "Symbols",
        lsp::Kind::WorkspaceSymbols => "Workspace symbols",
        lsp::Kind::CodeActions => "Code actions",
        lsp::Kind::Signature => "Signature help",
    }
}

/// LSP `CompletionItemKind` to the popup's own vocabulary.
fn completion_kind(kind: u8) -> completion::Kind {
    match kind {
        3 | 2 | 4 | 23 => completion::Kind::Function,
        7 | 8 | 13 | 22 | 25 => completion::Kind::Type,
        9 | 19 => completion::Kind::Module,
        11 | 12 | 16 | 20 | 21 => completion::Kind::Constant,
        14 | 24 => completion::Kind::Keyword,
        15 => completion::Kind::Snippet,
        1 | 17 => completion::Kind::Text,
        _ => completion::Kind::Variable,
    }
}

/// Snippet syntax reduced to what plain insertion can do.
fn snippet_to_plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '$' {
            out.push(ch);
            continue;
        }
        if chars.peek() == Some(&'{') {
            chars.next();
            let mut body = String::new();
            let mut depth = 1;
            for next in chars.by_ref() {
                match next {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                body.push(next);
            }
            // `${1:name}` keeps the placeholder text; `${1|a,b|}` keeps the first.
            if let Some((_, rest)) = body.split_once(':') {
                out.push_str(rest);
            } else if let Some((_, rest)) = body.split_once('|') {
                out.push_str(rest.split([',', '|']).next().unwrap_or(""));
            }
        } else {
            while matches!(chars.peek(), Some(next) if next.is_ascii_digit()) {
                chars.next();
            }
        }
    }
    out
}

/// Hover text arrives as markdown; render the parts a code card needs
/// (fenced code, headings, rules) without pulling in a markdown engine.
fn hover_markdown(ui: &mut egui::Ui, text: &str, colors: chrome::Colors) {
    let mut in_code = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            if !in_code {
                ui.add_space(4.0);
            }
            continue;
        }
        if trimmed == "---" || trimmed == "***" {
            ui.add_space(2.0);
            ui.separator();
            continue;
        }
        if in_code {
            ui.label(
                egui::RichText::new(line)
                    .font(egui::FontId::monospace(11.5))
                    .color(colors.text),
            );
            continue;
        }
        if let Some(heading) = trimmed.strip_prefix('#') {
            let depth = heading.chars().take_while(|ch| *ch == '#').count();
            ui.label(
                egui::RichText::new(heading.trim_start_matches('#').trim())
                    .size((15.0 - depth as f32).max(12.0))
                    .strong()
                    .color(colors.text),
            );
            continue;
        }
        if trimmed.is_empty() {
            ui.add_space(4.0);
            continue;
        }
        ui.label(egui::RichText::new(trimmed).size(12.0).color(colors.muted));
    }
}

/// `uri:line:character` payloads used by the symbol and reference palettes.
fn split_location(id: &str) -> Option<(String, u32, u32)> {
    let (rest, character) = id.rsplit_once(':')?;
    let (uri, line) = rest.rsplit_once(':')?;
    Some((uri.to_string(), line.parse().ok()?, character.parse().ok()?))
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or("").trim().to_string()
}

/// Zero-based line and character of a char offset.
fn line_char_of(text: &str, caret: usize) -> (u32, u32) {
    let mut line = 0;
    let mut character = 0;
    for (index, ch) in text.chars().enumerate() {
        if index >= caret {
            break;
        }
        if ch == '\n' {
            line += 1;
            character = 0;
        } else {
            character += 1;
        }
    }
    (line, character)
}

/// Char offset of a zero-based line and character, clamped to the text.
/// Character offset to the byte offset `TextBuffer::position_at` expects.
/// Where each caret lands after every range in `sorted` is replaced by
/// `inserted` characters: the replacement itself, then the net change of the
/// edits before it.
fn carets_after_replacements(sorted: &[(usize, usize)], inserted: usize) -> Vec<usize> {
    let mut shift: i64 = 0;
    let mut carets = Vec::with_capacity(sorted.len());
    for (start, end) in sorted.iter().copied() {
        carets.push((start as i64 + shift + inserted as i64).max(0) as usize);
        shift += inserted as i64 - (end - start) as i64;
    }
    carets
}

/// Display char offset for a source char offset. A position inside a folded
/// block lands on the first visible character after it.
fn display_of(map: &[usize], source: usize) -> usize {
    match map.binary_search(&source) {
        Ok(index) => index,
        Err(index) => index.min(map.len().saturating_sub(1)),
    }
}

/// Source char offset for a display char offset.
fn source_of(map: &[usize], display: usize) -> usize {
    map.get(display)
        .copied()
        .unwrap_or_else(|| map.last().copied().unwrap_or(0))
}

fn byte_of(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len())
}

fn caret_of(text: &str, line: u32, character: u32) -> usize {
    let mut current_line = 0;
    let mut offset = 0;
    for (index, ch) in text.chars().enumerate() {
        if current_line == line {
            break;
        }
        if ch == '\n' {
            current_line += 1;
            offset = index + 1;
        }
    }
    if current_line < line {
        return text.chars().count();
    }
    let remaining = text.chars().count().saturating_sub(offset);
    offset + (character as usize).min(remaining)
}

/// Apply LSP edits (which are in terms of the original text) to a document.
fn apply_text_edits(text: &str, edits: &[ascode_lsp::TextEdit]) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    let mut ordered: Vec<&ascode_lsp::TextEdit> = edits.iter().collect();
    ordered.sort_by_key(|edit| (edit.range.start.line, edit.range.start.character));
    ordered.reverse();
    for edit in ordered {
        let start = caret_of(text, edit.range.start.line, edit.range.start.character);
        let end = caret_of(text, edit.range.end.line, edit.range.end.character);
        if start > end || end > chars.len() {
            continue;
        }
        chars.splice(start..end, edit.new_text.chars());
    }
    chars.into_iter().collect()
}

fn flatten_symbols(
    symbols: &[ascode_lsp::DocumentSymbol],
    depth: usize,
    out: &mut Vec<(String, u32, u32)>,
) {
    for symbol in symbols {
        let indent = "  ".repeat(depth);
        let detail = symbol
            .detail
            .as_deref()
            .filter(|detail| !detail.is_empty())
            .map(|detail| format!("  {detail}"))
            .unwrap_or_default();
        out.push((
            format!("{indent}{}{detail}", symbol.name),
            symbol.selection.start.line,
            symbol.selection.start.character,
        ));
        flatten_symbols(&symbol.children, depth + 1, out);
    }
}

/// Keys that installed extensions asked for, ready to register.
fn extension_keybindings(
    extensions: &[ascode_ext::InstalledExtension],
) -> Vec<ascode_keymap::Keybinding> {
    let mut bindings = Vec::new();
    for extension in extensions {
        for binding in &extension.manifest.contributes.keybindings {
            let Ok(mut parsed) = ascode_keymap::Keybinding::parse(&binding.key, &binding.command)
            else {
                log::warn!(
                    "{}: cannot parse keybinding {}",
                    extension.manifest.id(),
                    binding.key
                );
                continue;
            };
            if !binding.when.is_empty() {
                match parsed.clone().with_when(&binding.when) {
                    Ok(bound) => parsed = bound,
                    Err(_) => log::warn!("{}: ignoring when clause", extension.manifest.id()),
                }
            }
            bindings.push(parsed);
        }
    }
    bindings
}

fn key_name(key: egui::Key) -> String {
    match key {
        egui::Key::ArrowUp => "up".into(),
        egui::Key::ArrowDown => "down".into(),
        egui::Key::ArrowLeft => "left".into(),
        egui::Key::ArrowRight => "right".into(),
        egui::Key::Escape => "escape".into(),
        egui::Key::Enter => "enter".into(),
        egui::Key::Tab => "tab".into(),
        egui::Key::Backspace => "backspace".into(),
        egui::Key::Delete => "delete".into(),
        egui::Key::Home => "home".into(),
        egui::Key::End => "end".into(),
        egui::Key::PageUp => "pageup".into(),
        egui::Key::PageDown => "pagedown".into(),
        egui::Key::Space => "space".into(),
        // Keymap chords spell punctuation as the character itself (`ctrl+/`),
        // while the `Debug` name is the word (`Slash`), so the two have to be
        // lined up by hand or those bindings never fire.
        egui::Key::Slash => "/".into(),
        egui::Key::Backslash => "\\".into(),
        egui::Key::Backtick => "`".into(),
        egui::Key::Period => ".".into(),
        egui::Key::Comma => ",".into(),
        egui::Key::Semicolon => ";".into(),
        egui::Key::Minus => "-".into(),
        egui::Key::Equals => "=".into(),
        egui::Key::Plus => "+".into(),
        egui::Key::Quote => "'".into(),
        egui::Key::OpenBracket => "[".into(),
        egui::Key::CloseBracket => "]".into(),
        other => format!("{other:?}").to_lowercase(),
    }
}

fn collect_files(entry: &TreeEntry, out: &mut Vec<(String, String)>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    if !entry.is_dir {
        out.push((entry.path.display().to_string(), entry.name.clone()));
        return;
    }
    for child in &entry.children {
        collect_files(child, out, limit);
    }
}

fn tree_node(
    ui: &mut egui::Ui,
    entry: &TreeEntry,
    depth: usize,
    to_open: &mut Option<PathBuf>,
    active: &Option<PathBuf>,
    context: &mut Option<PathBuf>,
) {
    if entry.is_dir {
        if depth == 0 {
            for child in &entry.children {
                tree_node(ui, child, depth + 1, to_open, active, context);
            }
            return;
        }
        let header = egui::CollapsingHeader::new(format!("📁 {}", entry.name))
            .id_salt(&entry.path)
            .default_open(depth < 2);
        let response = header.show(ui, |ui| {
            for child in &entry.children {
                tree_node(ui, child, depth + 1, to_open, active, context);
            }
        });
        if response.header_response.secondary_clicked() {
            *context = Some(entry.path.clone());
        }
    } else {
        let selected = active.as_ref() == Some(&entry.path);
        let icon = file_icon(&entry.name);
        let response = ui.selectable_label(selected, format!("{icon} {}", entry.name));
        if response.clicked() {
            *to_open = Some(entry.path.clone());
        }
        if response.secondary_clicked() {
            *context = Some(entry.path.clone());
        }
    }
}

/// A glyph per file kind, so the tree reads at a glance like VS Code's.
fn file_icon(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "rs" => "🦀",
        "md" => "📘",
        "json" | "jsonc" => "🔧",
        "toml" => "⚙",
        "py" => "🐍",
        "ts" | "tsx" | "js" | "jsx" => "🟨",
        "html" => "🌐",
        "css" | "scss" => "🎨",
        "sh" | "bash" => "💻",
        "png" | "jpg" | "jpeg" | "svg" | "webp" => "🖼",
        "lock" => "🔒",
        _ => "📄",
    }
}

/// `YYYY-MM-DD HH:MM` without pulling in a date library.
fn chrono_like_now() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let days = seconds / 86_400;
    let time = seconds % 86_400;
    // Civil-from-days, as in the Hinnant algorithm.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        time / 3600,
        (time % 3600) / 60
    )
}

fn load_settings() -> Settings {
    let paths = ascode_platform::PlatformPaths::resolve();
    let defaults = Settings::defaults();
    match Settings::from_file(paths.settings_file()) {
        Ok(user) => defaults.merged(&user),
        Err(_) => defaults,
    }
}

/// Compute the editor geometry for the current window, used by tests and by
/// future custom renderers.
pub fn editor_rect(window: egui::Rect, metrics: Metrics, sidebar: bool, panel: bool) -> Rect {
    let rect = Rect::new(window.min.x, window.min.y, window.width(), window.height());
    let layout = layout(rect, WorkbenchVisibility { sidebar, panel }, metrics);
    layout.editor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_hides_lines_from_the_display() {
        let mut doc = OpenDocument::new(
            std::path::Path::new("/tmp/fold.rs"),
            "fn main() {\n    a;\n    b;\n}\n",
        );
        assert_eq!(doc.display, doc.text);
        doc.folds = vec![ascode_text::fold::Fold { start: 0, end: 2 }];
        doc.rebuild_display();
        assert_eq!(doc.display, "fn main() {\n}\n");
        assert_eq!(doc.line_of_row, vec![0, 3, 4]);
        assert_eq!(doc.row_of_line, vec![Some(0), None, None, Some(1), Some(2)]);
        // A caret inside the hidden block lands on the line after it.
        let hidden = caret_of(&doc.text, 2, 0);
        let displaced = source_of(&doc.display_map, display_of(&doc.display_map, hidden));
        assert_eq!(displaced, caret_of(&doc.text, 3, 0));
        // A caret on the header line is unaffected.
        let header = caret_of(&doc.text, 0, 3);
        assert_eq!(
            source_of(&doc.display_map, display_of(&doc.display_map, header)),
            header
        );
    }

    #[test]
    fn editing_the_display_edits_the_hidden_source() {
        let mut doc = OpenDocument::new(
            std::path::Path::new("/tmp/fold.rs"),
            "fn main() {\n    a;\n    b;\n}\n",
        );
        doc.folds = vec![ascode_text::fold::Fold { start: 0, end: 2 }];
        doc.rebuild_display();
        let start = caret_of(&doc.display, 1, 0);
        let from = byte_of(&doc.display, start);
        let to = byte_of(&doc.display, start + 1);
        doc.display.replace_range(from..to, "");
        doc.sync_from_editor();
        assert_eq!(doc.text, "fn main() {\n    a;\n    b;\n\n");
        assert_eq!(doc.display, "fn main() {\n\n");
    }

    #[test]
    fn a_source_replacement_rebuilds_the_display() {
        let mut doc = OpenDocument::new(
            std::path::Path::new("/tmp/fold.rs"),
            "fn main() {\n    a;\n}\n",
        );
        doc.folds = vec![ascode_text::fold::Fold { start: 0, end: 1 }];
        doc.rebuild_display();
        doc.text = "fn main() {\n    a;\n    b;\n}\n".to_string();
        doc.sync_from_editor();
        assert_eq!(doc.display, "fn main() {\n    b;\n}\n");
        assert_eq!(doc.buffer.text(), doc.text);
    }

    #[test]
    fn timestamp_has_the_expected_shape() {
        let stamp = chrono_like_now();
        assert_eq!(stamp.len(), 16, "{stamp}");
        let (date, time) = stamp.split_once(' ').expect("date and time");
        let year: i32 = date[0..4].parse().expect("year");
        assert!(year >= 2024, "{stamp}");
        assert_eq!(date.matches('-').count(), 2);
        assert_eq!(time.matches(':').count(), 1);
    }

    #[test]
    fn punctuation_chords_reach_the_keymap() {
        let map = Keymap::with_defaults();
        let ctx = ContextMap::from_pairs(&[("editorFocus", "true")]);
        for (key, spelling) in [
            (egui::Key::Slash, "ctrl+/"),
            (egui::Key::Backslash, "ctrl+\\"),
            (egui::Key::Backtick, "ctrl+`"),
        ] {
            let typed = KeyChord::parse(&format!("ctrl+{}", key_name(key))).expect("chord");
            assert_eq!(
                typed,
                KeyChord::parse(spelling).expect("default"),
                "{spelling}"
            );
            assert!(map.lookup(&typed, &ctx).is_some(), "{spelling}");
        }
    }

    #[test]
    fn editor_rect_matches_layout_model() {
        let window = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, 800.0));
        let rect = editor_rect(window, Metrics::default(), true, false);
        assert!(rect.width > 0.0);
        assert!(rect.height > 0.0);
    }

    /// The palette runs its picks through `run_command`, and an id with no
    /// arm there falls through to "Command not wired to the UI yet" — which
    /// on a phone is invisible, because the status bar sits under the
    /// keyboard. Every command the palette lists has to have an arm.
    #[test]
    fn every_palette_command_reaches_a_handler() {
        let source = include_str!("lib.rs");
        let start = source.find("fn run_command").expect("run_command");
        let end = source[start..]
            .find("\n    fn ")
            .map(|offset| start + offset)
            .unwrap_or(source.len());
        let body = &source[start..end];
        let registry = default_commands();
        for id in registry.ids() {
            assert!(
                body.contains(&format!("\"{id}\"")),
                "{id} is in the palette but has no arm in run_command"
            );
        }
    }

    #[test]
    fn every_default_keybinding_reaches_a_handler() {
        let source = include_str!("lib.rs");
        let start = source.find("fn run_command").expect("run_command");
        let end = source[start..]
            .find("\n    fn ")
            .map(|offset| start + offset)
            .unwrap_or(source.len());
        let body = &source[start..end];
        for binding in ascode_keymap::Keymap::with_defaults().bindings() {
            assert!(
                body.contains(&format!("\"{}\"", binding.command)),
                "{} runs {} but run_command has no arm for it",
                binding.chords[0].display(),
                binding.command
            );
        }
    }

    #[test]
    fn replacement_carets_follow_the_edits_before_them() {
        // Deleting "ab" and "e" from "abcdef" leaves "cd f" cut to "cdf":
        // the first caret stays at 0, the second slides left by two.
        assert_eq!(carets_after_replacements(&[(0, 2), (4, 5)], 0), vec![0, 2]);
        // Pasting one char over "a" and "d" keeps the second caret at 4.
        assert_eq!(carets_after_replacements(&[(0, 1), (3, 4)], 1), vec![1, 4]);
        // Pasting "XY" over "bc" leaves the caret after the paste.
        assert_eq!(carets_after_replacements(&[(1, 3)], 2), vec![3]);
    }

    #[test]
    fn diff_sync_applies_minimal_edit() {
        let mut doc = OpenDocument::new(Path::new("test.rs"), "fn main() {}");
        doc.text = "fn main() { println!(\"hi\"); }".to_string();
        doc.sync_from_editor();
        assert_eq!(doc.buffer.text(), "fn main() { println!(\"hi\"); }");
        assert!(doc.dirty);
        assert_eq!(doc.buffer.undo_len(), 1);
    }

    #[test]
    fn highlight_job_matches_text() {
        let mut doc = OpenDocument::new(Path::new("test.rs"), "let x = 1;\nfn main() {}\n");
        doc.rebuild_job(&Theme::dark(), 14.0, f32::INFINITY);
        assert_eq!(doc.highlight_job.text, doc.text);
    }

    #[test]
    fn cursor_math_roundtrips_through_char_indices() {
        let doc = OpenDocument::new(Path::new("t.rs"), "a😀b\nc");
        let index = 2; // after the emoji, before `b`
        let byte = doc
            .text
            .char_indices()
            .nth(index)
            .map(|(b, _)| b)
            .unwrap_or(doc.text.len());
        assert_eq!(doc.buffer.position_at(byte), Position::new(0, 3));
    }

    #[test]
    fn text_edits_apply_in_original_coordinates() {
        let text = "    let total=add(1,2);\n";
        let edits = vec![
            ascode_lsp::TextEdit {
                range: ascode_lsp::Range {
                    start: ascode_lsp::Position {
                        line: 0,
                        character: 13,
                    },
                    end: ascode_lsp::Position {
                        line: 0,
                        character: 14,
                    },
                },
                new_text: " = ".into(),
            },
            ascode_lsp::TextEdit {
                range: ascode_lsp::Range {
                    start: ascode_lsp::Position {
                        line: 0,
                        character: 20,
                    },
                    end: ascode_lsp::Position {
                        line: 0,
                        character: 20,
                    },
                },
                new_text: " ".into(),
            },
        ];
        assert_eq!(
            apply_text_edits(text, &edits),
            "    let total = add(1, 2);\n"
        );
    }

    #[test]
    fn rename_edits_touch_only_their_ranges() {
        let text = "fn main() {\n    let total=add(1,2);\n    println!(\"{}\", total);\n}\n";
        let edits = vec![
            ascode_lsp::TextEdit {
                range: ascode_lsp::Range {
                    start: ascode_lsp::Position {
                        line: 1,
                        character: 8,
                    },
                    end: ascode_lsp::Position {
                        line: 1,
                        character: 13,
                    },
                },
                new_text: "sum".into(),
            },
            ascode_lsp::TextEdit {
                range: ascode_lsp::Range {
                    start: ascode_lsp::Position {
                        line: 2,
                        character: 19,
                    },
                    end: ascode_lsp::Position {
                        line: 2,
                        character: 24,
                    },
                },
                new_text: "sum".into(),
            },
        ];
        assert_eq!(
            apply_text_edits(text, &edits),
            "fn main() {\n    let sum=add(1,2);\n    println!(\"{}\", sum);\n}\n"
        );
    }

    #[test]
    fn text_edits_survive_multibyte_text() {
        let text = "// héllo wörld\nlet x = 1;\n";
        let edits = vec![ascode_lsp::TextEdit {
            range: ascode_lsp::Range {
                start: ascode_lsp::Position {
                    line: 0,
                    character: 3,
                },
                end: ascode_lsp::Position {
                    line: 0,
                    character: 8,
                },
            },
            new_text: "HELLO".into(),
        }];
        assert_eq!(
            apply_text_edits(text, &edits),
            "// HELLO wörld\nlet x = 1;\n"
        );
    }

    #[test]
    fn caret_clamps_past_line_end() {
        let text = "ab\ncd\n";
        assert_eq!(caret_of(text, 1, 0), 3);
        assert_eq!(caret_of(text, 1, 1), 4);
        assert_eq!(caret_of(text, 99, 0), text.chars().count());
    }

    #[test]
    fn tree_collection_respects_limit() {
        let tree = TreeEntry {
            path: PathBuf::from("/r"),
            name: "r".into(),
            is_dir: true,
            children: (0..5)
                .map(|i| TreeEntry {
                    path: PathBuf::from(format!("/r/{i}.rs")),
                    name: format!("{i}.rs"),
                    is_dir: false,
                    children: Vec::new(),
                })
                .collect(),
        };
        let mut out = Vec::new();
        collect_files(&tree, &mut out, 3);
        assert_eq!(out.len(), 3);
    }
}

#[cfg(test)]
mod extension_keybinding_tests {
    use super::*;

    fn installed(name: &str, manifest: &str) -> ascode_ext::InstalledExtension {
        let root =
            std::env::temp_dir().join(format!("ascode-keybinding-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("package.json"), manifest).unwrap();
        ascode_ext::InstalledExtension {
            manifest: ascode_ext::load_manifest(&root.join("package.json")).unwrap(),
            root,
        }
    }

    #[test]
    fn a_key_an_extension_declares_becomes_a_live_binding() {
        let keys = installed(
            "live",
            r#"{"name":"keys","version":"1.0.0","contributes":{"keybindings":[
                {"key":"ctrl+alt+d","command":"demoKeys.hello"},
                {"key":"ctrl+alt+e","command":"demoKeys.other","when":"editorFocus"},
                {"key":"ctrl+","command":"demoKeys.broken"}
            ]}}"#,
        );
        let bindings = extension_keybindings(&[keys]);
        assert_eq!(bindings.len(), 2, "the unparseable key is dropped");
        assert_eq!(bindings[0].command, "demoKeys.hello");
        assert!(bindings[0].when.is_none());

        let mut keymap = Keymap::with_defaults();
        for binding in bindings {
            keymap.register(binding);
        }

        let mut resolver = ascode_keymap::Resolver::default();
        let context = ascode_keymap::ContextMap::from_pairs(&[("editorFocus", "false")]);
        let chord = ascode_keymap::KeyChord::parse("ctrl+alt+d").unwrap();
        match resolver.press(&keymap, chord, &context) {
            ascode_keymap::Resolution::Command { command, .. } => {
                assert_eq!(command, "demoKeys.hello")
            }
            other => panic!("expected the extension command, got {other:?}"),
        }

        let mut resolver = ascode_keymap::Resolver::default();
        let chord = ascode_keymap::KeyChord::parse("ctrl+alt+e").unwrap();
        assert!(matches!(
            resolver.press(&keymap, chord.clone(), &context),
            ascode_keymap::Resolution::None
        ));
        let context = ascode_keymap::ContextMap::from_pairs(&[("editorFocus", "true")]);
        let mut resolver = ascode_keymap::Resolver::default();
        assert!(matches!(
            resolver.press(&keymap, chord, &context),
            ascode_keymap::Resolution::Command { .. }
        ));
    }
}
