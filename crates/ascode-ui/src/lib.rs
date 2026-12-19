//! Framework-agnostic view models for the AsCode workbench.
//!
//! Everything here is pure geometry and state: layout rectangles, tab strips,
//! viewport scrolling, hit testing, minimap scaling and decoration placement.
//! The desktop renderer and the Android surface both consume these models, so
//! both platforms behave identically.

use ascode_text::{CursorSet, Position, Range};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.width && py >= self.y && py < self.y + self.height
    }

    pub fn inset(&self, amount: f32) -> Rect {
        Rect {
            x: self.x + amount,
            y: self.y + amount,
            width: (self.width - amount * 2.0).max(0.0),
            height: (self.height - amount * 2.0).max(0.0),
        }
    }
}

/// Text metrics for a monospace grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub char_width: f32,
    pub line_height: f32,
    pub gutter_width: f32,
    pub padding: f32,
    /// Width of the minimap column; zero hides it.
    pub minimap_width: f32,
    pub tab_height: f32,
    pub status_height: f32,
}

impl Default for Metrics {
    fn default() -> Self {
        Metrics {
            char_width: 8.4,
            line_height: 19.0,
            gutter_width: 56.0,
            padding: 8.0,
            minimap_width: 90.0,
            tab_height: 35.0,
            status_height: 22.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkbenchVisibility {
    pub sidebar: bool,
    pub panel: bool,
}

impl Default for WorkbenchVisibility {
    fn default() -> Self {
        WorkbenchVisibility {
            sidebar: true,
            panel: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub sidebar: Rect,
    pub tabs: Rect,
    pub editor: Rect,
    pub minimap: Rect,
    pub panel: Rect,
    pub status: Rect,
}

pub const SIDEBAR_WIDTH: f32 = 260.0;
pub const PANEL_HEIGHT: f32 = 200.0;

/// Split a window into workbench regions.
pub fn layout(window: Rect, visibility: WorkbenchVisibility, metrics: Metrics) -> Layout {
    let status = Rect::new(
        window.x,
        window.y + window.height - metrics.status_height,
        window.width,
        metrics.status_height,
    );
    let mut content_height = (window.height - metrics.status_height).max(0.0);
    let panel = if visibility.panel {
        let height = PANEL_HEIGHT.min(content_height * 0.5);
        content_height -= height;
        Rect::new(window.x, window.y + content_height, window.width, height)
    } else {
        Rect::new(window.x, window.y + content_height, window.width, 0.0)
    };
    let sidebar = if visibility.sidebar {
        Rect::new(
            window.x,
            window.y,
            SIDEBAR_WIDTH.min(window.width),
            content_height,
        )
    } else {
        Rect::new(window.x, window.y, 0.0, content_height)
    };
    let main_x = sidebar.x + sidebar.width;
    let main_width = (window.width - sidebar.width).max(0.0);
    let tabs = Rect::new(main_x, window.y, main_width, metrics.tab_height);
    let editor_top = window.y + metrics.tab_height;
    let editor_height = (content_height - metrics.tab_height).max(0.0);
    let minimap_width = if metrics.minimap_width > 0.0 && main_width > metrics.minimap_width * 3.0 {
        metrics.minimap_width
    } else {
        0.0
    };
    let editor = Rect::new(
        main_x,
        editor_top,
        (main_width - minimap_width).max(0.0),
        editor_height,
    );
    let minimap = Rect::new(
        main_x + editor.width,
        editor_top,
        minimap_width,
        editor_height,
    );
    Layout {
        sidebar,
        tabs,
        editor,
        minimap,
        panel,
        status,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    pub uri: String,
    pub title: String,
    pub dirty: bool,
    pub pinned: bool,
}

impl Tab {
    pub fn new(uri: impl Into<String>, title: impl Into<String>) -> Self {
        Tab {
            uri: uri.into(),
            title: title.into(),
            dirty: false,
            pinned: false,
        }
    }

    /// Title with the `●` dirty marker VS Code shows.
    pub fn display_title(&self) -> String {
        if self.dirty {
            format!("● {}", self.title)
        } else {
            self.title.clone()
        }
    }
}

#[derive(Debug, Default)]
pub struct Tabs {
    tabs: Vec<Tab>,
    active: usize,
}

impl Tabs {
    pub fn new() -> Self {
        Tabs::default()
    }

    pub fn open(&mut self, tab: Tab) -> usize {
        if let Some(index) = self.tabs.iter().position(|t| t.uri == tab.uri) {
            self.active = index;
            return index;
        }
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        self.active
    }

    pub fn close(&mut self, uri: &str) -> Option<Tab> {
        let index = self.tabs.iter().position(|t| t.uri == uri)?;
        let tab = self.tabs.remove(index);
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        Some(tab)
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub fn set_active(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active = index;
        }
    }

    pub fn next(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + 1) % self.tabs.len();
        }
    }

    pub fn previous(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
        }
    }

    /// Point a tab at a new path after an on-disk rename.
    pub fn retitle(&mut self, uri: &str, new_uri: &str, new_title: &str) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.uri == uri) {
            tab.uri = new_uri.to_string();
            tab.title = new_title.to_string();
        }
    }

    pub fn mark_dirty(&mut self, uri: &str, dirty: bool) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.uri == uri) {
            tab.dirty = dirty;
        }
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// Which tab is under `x` in the tab strip, using a fixed tab width.
    pub fn tab_at(&self, x: f32, tab_width: f32) -> Option<usize> {
        if tab_width <= 0.0 {
            return None;
        }
        let index = (x / tab_width).floor() as usize;
        (index < self.tabs.len()).then_some(index)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Viewport {
    pub top_line: u32,
    pub scroll_x: f32,
    pub width: f32,
    pub height: f32,
}

impl Viewport {
    /// Number of fully visible lines.
    pub fn visible_lines(&self, metrics: Metrics) -> u32 {
        (self.height / metrics.line_height).floor().max(1.0) as u32
    }

    pub fn line_range(&self, line_count: u32, metrics: Metrics) -> std::ops::Range<u32> {
        let start = self.top_line.min(line_count.saturating_sub(1));
        let end = (start + self.visible_lines(metrics) + 1).min(line_count);
        start..end
    }

    pub fn ensure_visible(&mut self, cursor: Position, line_count: u32, metrics: Metrics) {
        let visible = self.visible_lines(metrics);
        if cursor.line < self.top_line {
            self.top_line = cursor.line;
        } else if cursor.line >= self.top_line + visible {
            self.top_line = cursor.line + 1 - visible;
        }
        let max_top = line_count.saturating_sub(visible);
        self.top_line = self.top_line.min(max_top);
    }

    /// Convert a screen point inside `editor` to a text position.
    pub fn hit_test(
        &self,
        editor: Rect,
        metrics: Metrics,
        line_count: u32,
        px: f32,
        py: f32,
    ) -> Position {
        let local_y = (py - editor.y).max(0.0);
        let line = self.top_line + (local_y / metrics.line_height) as u32;
        let local_x =
            (px - editor.x - metrics.gutter_width - metrics.padding + self.scroll_x).max(0.0);
        let character = (local_x / metrics.char_width).round() as u32;
        Position::new(line.min(line_count.saturating_sub(1)), character)
    }

    /// Screen rectangle for a text range, in editor-local coordinates.
    pub fn range_rect(&self, editor: Rect, metrics: Metrics, range: Range) -> Rect {
        let top = editor.y
            + (range.start.line.saturating_sub(self.top_line)) as f32 * metrics.line_height;
        let x = editor.x
            + metrics.gutter_width
            + metrics.padding
            + range.start.character as f32 * metrics.char_width
            - self.scroll_x;
        let width =
            (range.end.character.saturating_sub(range.start.character)) as f32 * metrics.char_width;
        Rect::new(x, top, width, metrics.line_height)
    }

    /// Cursor rectangles for every cursor in the set.
    pub fn cursor_rects(&self, editor: Rect, metrics: Metrics, cursors: &CursorSet) -> Vec<Rect> {
        cursors
            .items()
            .iter()
            .map(|selection| {
                let range = Range::new(
                    selection.active,
                    Position::new(selection.active.line, selection.active.character),
                );
                let mut rect = self.range_rect(editor, metrics, range);
                rect.width = 2.0;
                rect
            })
            .collect()
    }
}

/// Minimap projection: map lines to a vertical band.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Minimap {
    pub line_height: f32,
}

impl Minimap {
    pub fn new(height: f32, line_count: u32) -> Self {
        let line_height = if line_count == 0 {
            1.0
        } else {
            (height / line_count as f32).clamp(0.5, 3.0)
        };
        Minimap { line_height }
    }

    pub fn y_for_line(&self, line: u32) -> f32 {
        line as f32 * self.line_height
    }

    pub fn visible_slider(&self, top_line: u32, visible_lines: u32) -> Rect {
        Rect::new(
            0.0,
            self.y_for_line(top_line),
            1.0,
            self.line_height * visible_lines as f32,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Decoration {
    pub range: Range,
    pub severity: Severity,
    pub message: String,
}

/// Decorations whose lines intersect the viewport, with screen rects.
pub fn visible_decorations(
    decorations: &[Decoration],
    viewport: &Viewport,
    editor: Rect,
    metrics: Metrics,
    line_count: u32,
) -> Vec<(Rect, Severity)> {
    let lines = viewport.line_range(line_count, metrics);
    decorations
        .iter()
        .filter(|d| d.range.start.line >= lines.start && d.range.start.line < lines.end)
        .map(|d| (viewport.range_rect(editor, metrics, d.range), d.severity))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window() -> Rect {
        Rect::new(0.0, 0.0, 1200.0, 800.0)
    }

    #[test]
    fn layout_reserves_status_sidebar_and_tabs() {
        let metrics = Metrics::default();
        let layout = layout(
            window(),
            WorkbenchVisibility {
                sidebar: true,
                panel: true,
            },
            metrics,
        );
        assert_eq!(layout.status.y, 800.0 - metrics.status_height);
        assert_eq!(layout.sidebar.width, SIDEBAR_WIDTH);
        assert_eq!(layout.tabs.x, SIDEBAR_WIDTH);
        assert!(layout.panel.height > 0.0);
        assert_eq!(
            layout.editor.height + layout.panel.height + layout.tabs.height,
            800.0 - metrics.status_height
        );
        assert_eq!(
            layout.editor.width + layout.minimap.width,
            1200.0 - SIDEBAR_WIDTH
        );
    }

    #[test]
    fn hidden_sidebar_gives_full_width_editor() {
        let metrics = Metrics::default();
        let layout = layout(
            window(),
            WorkbenchVisibility {
                sidebar: false,
                panel: false,
            },
            metrics,
        );
        assert_eq!(layout.sidebar.width, 0.0);
        assert_eq!(layout.editor.width + layout.minimap.width, 1200.0);
        assert_eq!(layout.panel.height, 0.0);
    }

    #[test]
    fn viewport_scrolls_to_keep_cursor_visible() {
        let metrics = Metrics::default();
        let mut viewport = Viewport {
            height: 190.0,
            width: 800.0,
            ..Default::default()
        };
        assert_eq!(viewport.visible_lines(metrics), 10);
        viewport.ensure_visible(Position::new(42, 0), 100, metrics);
        assert_eq!(viewport.top_line, 33);
        viewport.ensure_visible(Position::new(2, 0), 100, metrics);
        assert_eq!(viewport.top_line, 2);
        viewport.ensure_visible(Position::new(99, 0), 100, metrics);
        assert_eq!(viewport.top_line, 90);
    }

    #[test]
    fn hit_test_accounts_for_gutter_and_scroll() {
        let metrics = Metrics::default();
        let editor = Rect::new(0.0, 35.0, 900.0, 700.0);
        let viewport = Viewport {
            top_line: 10,
            scroll_x: 0.0,
            width: 900.0,
            height: 700.0,
        };
        let pos = viewport.hit_test(
            editor,
            metrics,
            500,
            metrics.gutter_width + metrics.padding + 3.0 * metrics.char_width,
            35.0 + 2.0 * metrics.line_height,
        );
        assert_eq!(pos, Position::new(12, 3));
        let scrolled = Viewport {
            scroll_x: 5.0 * metrics.char_width,
            ..viewport
        };
        let pos = scrolled.hit_test(
            editor,
            metrics,
            500,
            metrics.gutter_width + metrics.padding,
            35.0,
        );
        assert_eq!(pos, Position::new(10, 5));
    }

    #[test]
    fn tabs_open_close_and_cycle() {
        let mut tabs = Tabs::new();
        tabs.open(Tab::new("a", "a.rs"));
        tabs.open(Tab::new("b", "b.rs"));
        assert_eq!(tabs.active().unwrap().title, "b.rs");
        tabs.open(Tab::new("a", "a.rs"));
        assert_eq!(tabs.len(), 2);
        tabs.next();
        assert_eq!(tabs.active().unwrap().title, "b.rs");
        tabs.mark_dirty("b", true);
        assert_eq!(tabs.active().unwrap().display_title(), "● b.rs");
        assert_eq!(tabs.tab_at(15.0, 100.0), Some(0));
        tabs.close("b");
        assert_eq!(tabs.len(), 1);
    }

    #[test]
    fn decorations_are_culled_to_viewport() {
        let metrics = Metrics::default();
        let editor = Rect::new(0.0, 35.0, 900.0, 380.0);
        let viewport = Viewport {
            top_line: 0,
            scroll_x: 0.0,
            width: 900.0,
            height: 380.0,
        };
        let decorations = vec![
            Decoration {
                range: Range::new(Position::new(1, 0), Position::new(1, 5)),
                severity: Severity::Error,
                message: "e".into(),
            },
            Decoration {
                range: Range::new(Position::new(500, 0), Position::new(500, 5)),
                severity: Severity::Warning,
                message: "w".into(),
            },
        ];
        let visible = visible_decorations(&decorations, &viewport, editor, metrics, 1000);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].1, Severity::Error);
    }

    #[test]
    fn minimap_scales_lines() {
        let minimap = Minimap::new(600.0, 1200);
        assert_eq!(minimap.y_for_line(600), 300.0);
        let slider = minimap.visible_slider(0, 20);
        assert_eq!(slider.height, 10.0);
    }
}
