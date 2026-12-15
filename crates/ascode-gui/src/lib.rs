//! The AsCode workbench: one egui application shared by the desktop binary
//! and the Android activity. The UI is a thin layer over the platform-neutral
//! crates (`ascode-text`, `ascode-syntax`, `ascode-workspace`, ...), which is
//! what keeps both targets at feature parity.

use std::path::{Path, PathBuf};

use ascode_commands::{default_commands, Command, Registry};
use ascode_config::Settings;
use ascode_keymap::{ContextMap, KeyChord, Keymap, Resolution, Resolver};
use ascode_syntax::{Highlighter, Theme, TokenKind, TokenizedLine};
use ascode_terminal::{PtySize, Session};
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
    Search,
    Terminal,
}

struct Palette {
    query: String,
    items: Vec<(String, String)>,
    mode: PaletteMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaletteMode {
    Commands,
    Files,
    GotoLine,
}

/// In-app file browser. Android has no OS file dialog and scoped storage
/// blocks arbitrary paths, so navigation happens inside the workspace root.
struct Browser {
    dir: PathBuf,
    entries: Vec<(PathBuf, String, bool)>,
    new_name: String,
    focus_new: bool,
}

impl Browser {
    fn open(dir: PathBuf) -> Self {
        let mut browser = Browser {
            dir,
            entries: Vec::new(),
            new_name: String::new(),
            focus_new: false,
        };
        browser.refresh();
        browser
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
}

impl OpenDocument {
    fn new(path: &Path, text: &str) -> Self {
        let uri = ascode_platform::path_to_uri(path);
        let language = Highlighter::for_path(&path.to_string_lossy())
            .language_id()
            .as_str()
            .to_string();
        let mut doc = OpenDocument {
            path: path.to_path_buf(),
            uri,
            language,
            text: text.to_string(),
            buffer: TextBuffer::new(text),
            highlighter: Highlighter::for_path(&path.to_string_lossy()),
            tokens: Vec::new(),
            highlight_job: LayoutJob::default(),
            dirty: false,
        };
        doc.rehighlight();
        doc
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

    fn rebuild_job(&mut self, theme: &Theme, font_size: f32) {
        let mut job = LayoutJob::default();
        let font = FontId::monospace(font_size);
        let plain = parse_color(&theme.style(TokenKind::Plain).color);
        for (index, line) in self.tokens.iter().enumerate() {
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
            if index + 1 < self.tokens.len() {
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
        job.wrap.max_width = f32::INFINITY;
        self.highlight_job = job;
    }

    /// Apply the difference between the editor string and the buffer.
    fn sync_from_editor(&mut self) {
        let current = self.buffer.text();
        if current == self.text {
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
        let start = self.buffer.position_at(start_byte);
        let end = self.buffer.position_at(old_end);
        self.buffer.replace(Range::new(start, end), &replacement);
        self.dirty = true;
        self.rehighlight();
    }
}

fn parse_color(hex: &str) -> Option<Color32> {
    let hex = hex.trim_start_matches('#');
    if hex.len() < 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color32::from_rgb(r, g, b))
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
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    static ACTIVITY: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
    static IME_PX: AtomicU32 = AtomicU32::new(0);
    static LAST_POLL: Mutex<Option<Instant>> = Mutex::new(None);
    static FAILURES: AtomicU32 = AtomicU32::new(0);

    pub fn set_activity(pointer: *mut c_void) {
        ACTIVITY.store(pointer, Ordering::Relaxed);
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
        let activity = unsafe { jni::objects::JObject::from_raw(activity.cast()) };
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

    static IMMERSIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// Hide the taskbar and navigation bar so they stop covering the status
    /// bar. Runs once, from the first frame, when the window is attached.
    pub fn ensure_immersive() {
        if IMMERSIVE.swap(true, Ordering::Relaxed) {
            return;
        }
        let activity = ACTIVITY.load(Ordering::Relaxed);
        if activity.is_null() {
            IMMERSIVE.store(false, Ordering::Relaxed);
            return;
        }
        let Ok(vm) = (unsafe { jni::JavaVM::from_raw(ndk_context::android_context().vm().cast()) })
        else {
            return;
        };
        let Ok(mut env) = vm.attach_current_thread_permanently() else {
            return;
        };
        let activity = unsafe { jni::objects::JObject::from_raw(activity.cast()) };
        let modern = (|| -> jni::errors::Result<()> {
            let window = env
                .call_method(&activity, "getWindow", "()Landroid/view/Window;", &[])?
                .l()?;
            let decor = env
                .call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?
                .l()?;
            let controller = env
                .call_method(
                    &decor,
                    "getWindowInsetsController",
                    "()Landroid/view/WindowInsetsController;",
                    &[],
                )?
                .l()?;
            let bars = env
                .call_static_method("android/view/WindowInsets$Type", "systemBars", "()I", &[])?
                .i()?;
            env.call_method(
                &controller,
                "hide",
                "(I)V",
                &[jni::objects::JValue::Int(bars)],
            )?;
            let swipe = env
                .get_static_field(
                    "android/view/WindowInsetsController",
                    "BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE",
                    "I",
                )?
                .i()?;
            env.call_method(
                &controller,
                "setSystemBarsBehavior",
                "(I)V",
                &[jni::objects::JValue::Int(swipe)],
            )?;
            Ok(())
        })();
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        if modern.is_ok() {
            log::info!("system bars hidden");
            return;
        }
        // Android 10 and older only have the systemUiVisibility flags.
        let legacy = (|| -> jni::errors::Result<()> {
            let window = env
                .call_method(&activity, "getWindow", "()Landroid/view/Window;", &[])?
                .l()?;
            let decor = env
                .call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?
                .l()?;
            const FLAG_FULLSCREEN: i32 = 1024;
            env.call_method(
                &window,
                "setFlags",
                "(II)V",
                &[
                    jni::objects::JValue::Int(FLAG_FULLSCREEN),
                    jni::objects::JValue::Int(FLAG_FULLSCREEN),
                ],
            )?;
            let flags = 0x2 | 0x4 | 0x100 | 0x200 | 0x400 | 0x1000;
            env.call_method(
                &decor,
                "setSystemUiVisibility",
                "(I)V",
                &[jni::objects::JValue::Int(flags)],
            )?;
            Ok(())
        })();
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        match legacy {
            Ok(()) => log::info!("system bars hidden with the legacy flags"),
            Err(error) => log::warn!("immersive mode unavailable: {error}"),
        }
    }

    pub fn ime_height_px() -> u32 {
        // A device that rejects the inset query should not be asked again on
        // every frame.
        if FAILURES.load(Ordering::Relaxed) >= 5 {
            return 0;
        }
        let mut last = match LAST_POLL.lock() {
            Ok(last) => last,
            Err(poisoned) => poisoned.into_inner(),
        };
        let now = Instant::now();
        let due = last.is_none_or(|at| now.duration_since(at) > Duration::from_millis(120));
        if due {
            *last = Some(now);
            let height = query();
            IME_PX.store(height, Ordering::Relaxed);
            if height == 0 {
                FAILURES.fetch_add(1, Ordering::Relaxed);
            } else {
                FAILURES.store(0, Ordering::Relaxed);
            }
        }
        IME_PX.load(Ordering::Relaxed)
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
    panel_tab: PanelTab,
    terminal: Option<Session>,
    terminal_output: String,
    terminal_input: String,
    tree: Option<TreeEntry>,
    root: PathBuf,
    search_query: String,
    search_results: Vec<ascode_workspace::SearchMatch>,
    cursor: Position,
    needs_job: bool,
    focus_search: bool,
    last_rect: egui::Rect,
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
        let theme = Theme::by_name(&settings.theme_name());
        let mut style = (*cc.egui_ctx.style()).clone();
        style.visuals.dark_mode = theme.kind == ascode_syntax::ThemeKind::Dark;
        style.visuals.panel_fill =
            parse_color(&theme.background).unwrap_or(Color32::from_rgb(30, 30, 30));
        style.visuals.window_fill = style.visuals.panel_fill;
        style.visuals.override_text_color = parse_color(&theme.foreground);
        cc.egui_ctx.set_style(style);

        let mut commands = default_commands();
        for command in &[
            Command::new("ascode.action.newFile", "New File").with_category("File"),
            Command::new("ascode.action.openFolder", "Open Folder...").with_category("File"),
            Command::new("ascode.action.toggleTheme", "Toggle Light/Dark Theme")
                .with_category("View"),
        ] {
            commands.register(command.clone());
        }

        if ascode_platform::PlatformKind::current() == ascode_platform::PlatformKind::Android {
            seed_workspace(&root);
        }
        let mut app = EditorApp {
            settings,
            theme,
            keymap: Keymap::with_defaults(),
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
            panel_tab: PanelTab::Problems,
            terminal: None,
            terminal_output: String::new(),
            terminal_input: String::new(),
            tree: None,
            root: root.clone(),
            search_query: String::new(),
            search_results: Vec::new(),
            cursor: Position::ZERO,
            needs_job: true,
            focus_search: false,
            last_rect: egui::Rect::NOTHING,
        };
        app.refresh_tree();
        app.open_welcome();
        app
    }

    fn open_welcome(&mut self) {
        let readme = self.root.join("README.md");
        if readme.is_file() {
            self.open_path(&readme);
        } else {
            self.status = "Tap Open or New in the toolbar to start".into();
        }
    }

    fn refresh_tree(&mut self) {
        let options = TreeOptions {
            excludes: self.settings.file_excludes(),
            ..Default::default()
        };
        self.tree = file_tree(&self.root, &options).ok();
    }

    fn open_path(&mut self, path: &Path) {
        if let Some(index) = self.open.iter().position(|d| d.path == path) {
            self.active = index;
            self.tabs.set_active(index);
            return;
        }
        match ascode_platform::read_text(path) {
            Ok(text) => {
                let doc = OpenDocument::new(path, &text);
                self.tabs.open(Tab::new(doc.uri.clone(), doc.title()));
                self.docs.open(&doc.uri, &doc.path, &doc.language, &text);
                self.open.push(doc);
                self.active = self.open.len() - 1;
                self.needs_job = true;
                self.status = format!("Opened {}", path.display());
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
        match ascode_platform::write_atomic(&doc.path, text.as_bytes()) {
            Ok(()) => {
                doc.buffer.mark_saved();
                doc.dirty = false;
                doc.text = text;
                let path = doc.path.clone();
                self.tabs.mark_dirty(&path_to_uri(&path), false);
                self.status = format!("Saved {}", path.display());
            }
            Err(error) => self.status = format!("Save failed: {error}"),
        }
    }

    fn run_command(&mut self, id: &str) {
        let Some(doc_index) = self.open.get(self.active).map(|_| self.active) else {
            return;
        };
        let font_size = self.settings.get_i64("editor.fontSize").unwrap_or(14) as f32;
        match id {
            "workbench.action.files.save" => self.save(false),
            "workbench.action.files.saveAs" => self.save(true),
            "workbench.action.files.openFile" | "workbench.action.quickOpen" => {
                self.open_palette(PaletteMode::Files)
            }
            "workbench.action.showCommands" | "ascode.action.commandPalette" => {
                self.open_palette(PaletteMode::Commands)
            }
            "workbench.action.gotoLine" => self.open_palette(PaletteMode::GotoLine),
            "workbench.action.toggleSidebarVisibility" => self.sidebar = !self.sidebar,
            "workbench.action.togglePanel" => self.panel = !self.panel,
            "workbench.action.terminal.toggleTerminal" => {
                self.panel = true;
                self.panel_tab = PanelTab::Terminal;
                self.ensure_terminal();
            }
            "workbench.action.closeActiveEditor" => {
                if self.open.len() > 1 {
                    self.open.remove(self.active);
                    self.tabs.close(&path_to_uri(&PathBuf::from("")));
                    self.active = self.active.min(self.open.len() - 1);
                    self.needs_job = true;
                }
            }
            "workbench.action.nextEditor" => self.cycle_tab(1),
            "workbench.action.previousEditor" => self.cycle_tab(-1),
            "undo" => {
                if let Some(doc) = self.open.get_mut(doc_index) {
                    doc.buffer.undo();
                    doc.text = doc.buffer.text();
                    doc.dirty = true;
                    doc.rehighlight();
                }
            }
            "redo" => {
                if let Some(doc) = self.open.get_mut(doc_index) {
                    doc.buffer.redo();
                    doc.text = doc.buffer.text();
                    doc.dirty = true;
                    doc.rehighlight();
                }
            }
            "editor.action.commentLine" => {
                if let Some(doc) = self.open.get_mut(doc_index) {
                    let cursors = doc.buffer.cursors().clone();
                    let token = doc.highlighter.line_comment().to_string();
                    ops::toggle_comment(&mut doc.buffer, &cursors, &token);
                    doc.text = doc.buffer.text();
                    doc.dirty = true;
                    doc.rehighlight();
                }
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
            "ascode.action.toggleTheme" => {
                self.theme = if self.theme.kind == ascode_syntax::ThemeKind::Dark {
                    Theme::light()
                } else {
                    Theme::dark()
                };
                self.needs_job = true;
            }
            "ascode.action.openFolder" => {
                self.root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                self.refresh_tree();
            }
            "workbench.action.findInFiles" => {
                self.panel = true;
                self.panel_tab = PanelTab::Search;
            }
            "editor.action.formatDocument" => {
                self.status = "No formatter configured for this document".into()
            }
            "editor.action.rename" => {
                self.status = "Rename needs a language server; start one from Settings".into()
            }
            "editor.action.addSelectionToNextFindMatch" => self.select_next_occurrence(),
            other => self.status = format!("Command not wired to the UI yet: {other}"),
        }
        let _ = font_size;
    }

    fn line_op(&mut self, op: impl Fn(&mut TextBuffer, &CursorSet) -> CursorSet) {
        if let Some(doc) = self.open.get_mut(self.active) {
            let cursors = doc.buffer.cursors().clone();
            let next = op(&mut doc.buffer, &cursors);
            doc.buffer.set_cursors(next);
            doc.text = doc.buffer.text();
            doc.dirty = true;
            doc.rehighlight();
        }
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
        };
        self.palette = Some(Palette {
            query: String::new(),
            items,
            mode,
        });
    }

    fn root_files(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if let Some(tree) = &self.tree {
            collect_files(tree, &mut out, 200);
        }
        out
    }

    fn ensure_terminal(&mut self) {
        if self.terminal.is_none() {
            let size = PtySize {
                rows: 24,
                cols: 100,
            };
            match Session::spawn(None, size, Some(&self.root.to_string_lossy())) {
                Ok(session) => {
                    self.terminal = Some(session);
                    self.terminal_output
                        .push_str("AsCode terminal — type a command and press Enter\n");
                }
                Err(error) => self
                    .terminal_output
                    .push_str(&format!("terminal failed: {error}\n")),
            }
        }
    }

    fn poll_terminal(&mut self) {
        if let Some(session) = self.terminal.as_mut() {
            if let Ok(bytes) = session.read_available() {
                if !bytes.is_empty() {
                    self.terminal_output
                        .push_str(&String::from_utf8_lossy(&bytes));
                    if self.terminal_output.len() > 200_000 {
                        let cut = self.terminal_output.len() - 100_000;
                        self.terminal_output.drain(..cut);
                    }
                }
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let events = ctx.input(|i| i.events.clone());
        let modifiers = ctx.input(|i| i.modifiers);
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
            let mut context = ContextMap::from_pairs(&[("editorFocus", "true")]);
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
        let _ = modifiers;
    }

    fn top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("tabs").show(ctx, |ui| {
            ui.horizontal(|ui| {
                for index in 0..self.open.len() {
                    let doc = &self.open[index];
                    let label = if doc.dirty {
                        format!("● {}", doc.title())
                    } else {
                        doc.title()
                    };
                    let selected = index == self.active;
                    if ui.selectable_label(selected, label).clicked() {
                        self.active = index;
                        self.tabs.set_active(index);
                        self.needs_job = true;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("⌘").clicked() {
                        self.open_palette(PaletteMode::Commands);
                    }
                });
            });
        });
    }

    fn sidebar(&mut self, ctx: &egui::Context) {
        if !self.sidebar {
            return;
        }
        egui::SidePanel::left("explorer")
            .default_width(240.0)
            .show(ctx, |ui| {
                ui.heading("Explorer");
                ui.label(self.root.display().to_string());
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if let Some(tree) = self.tree.clone() {
                        let mut to_open = None;
                        let active_path = self.active_doc().map(|d| d.path.clone());
                        tree_node(ui, &tree, 0, &mut to_open, &active_path);
                        if let Some(path) = to_open {
                            self.open_path(&path);
                        }
                    }
                });
            });
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let (language, dirty, cursors) = self
                    .active_doc()
                    .map(|d| (d.language.clone(), d.dirty, d.buffer.cursors().len()))
                    .unwrap_or_default();
                let compact = ui.available_width() < 760.0;
                ui.label(format!(
                    "Ln {}, Col {}",
                    self.cursor.line + 1,
                    self.cursor.character + 1
                ));
                ui.separator();
                ui.label(language);
                ui.separator();
                ui.label(if dirty { "Modified" } else { "Saved" });
                if !compact {
                    ui.separator();
                    ui.label(format!("{cursors} cursor(s)"));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(&self.status);
                });
            });
        });
    }

    fn panel(&mut self, ctx: &egui::Context) {
        if !self.panel {
            return;
        }
        egui::TopBottomPanel::bottom("panel")
            .resizable(true)
            .default_height(200.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    for (tab, label) in [
                        (PanelTab::Problems, "Problems"),
                        (PanelTab::Output, "Output"),
                        (PanelTab::Search, "Search"),
                        (PanelTab::Terminal, "Terminal"),
                    ] {
                        if ui.selectable_label(self.panel_tab == tab, label).clicked() {
                            self.panel_tab = tab;
                            if tab == PanelTab::Terminal {
                                self.ensure_terminal();
                            }
                            if tab == PanelTab::Search {
                                self.focus_search = true;
                            }
                        }
                    }
                });
                ui.separator();
                match self.panel_tab {
                    PanelTab::Problems => {
                        ui.label("No problems have been detected in the workspace.");
                    }
                    PanelTab::Output => {
                        ui.label(&self.status);
                    }
                    PanelTab::Search => {
                        let mut run = false;
                        ui.horizontal(|ui| {
                            ui.label("Find:");
                            let width = (ui.available_width() - 96.0).max(120.0);
                            let response = ui.add_sized(
                                [width, 30.0],
                                egui::TextEdit::singleline(&mut self.search_query)
                                    .hint_text("search the workspace"),
                            );
                            if self.focus_search {
                                response.request_focus();
                                self.focus_search = false;
                            }
                            run |= response.changed();
                            run |= ui.button("Search").clicked();
                        });
                        if run {
                            let options = SearchOptions::default();
                            self.search_results = search(&self.root, &self.search_query, &options)
                                .unwrap_or_default();
                        }
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            let mut to_open = None;
                            for result in &self.search_results {
                                let label = format!(
                                    "{}:{}  {}",
                                    result.path.display(),
                                    result.line + 1,
                                    result.preview
                                );
                                if ui.selectable_label(false, label).clicked() {
                                    to_open = Some(result.path.clone());
                                }
                            }
                            if let Some(path) = to_open {
                                self.open_path(&path);
                            }
                        });
                    }
                    PanelTab::Terminal => {
                        self.poll_terminal();
                        egui::ScrollArea::vertical()
                            .stick_to_bottom(true)
                            .max_height(120.0)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&self.terminal_output).monospace(),
                                    )
                                    .selectable(false),
                                );
                            });
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut self.terminal_input)
                                .hint_text("shell command")
                                .desired_width(f32::INFINITY),
                        );
                        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            let line = std::mem::take(&mut self.terminal_input);
                            if let Some(session) = self.terminal.as_mut() {
                                let _ = session.send_line(&line);
                            }
                            response.request_focus();
                        }
                    }
                }
            });
    }

    fn editor(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            if self.open.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(72.0);
                    ui.heading("AsCode");
                    ui.label("A Rust workbench for desktop and Android.");
                    ui.add_space(12.0);
                    if ui
                        .add_sized([220.0, 42.0], egui::Button::new("Open a file"))
                        .clicked()
                    {
                        self.browser = Some(Browser::open(self.root.clone()));
                    }
                    ui.add_space(6.0);
                    if ui
                        .add_sized([220.0, 42.0], egui::Button::new("New file"))
                        .clicked()
                    {
                        let mut browser = Browser::open(self.root.clone());
                        browser.new_name = "untitled.md".into();
                        browser.focus_new = true;
                        self.browser = Some(browser);
                    }
                    ui.add_space(12.0);
                    ui.label("Workspace: ".to_string() + &self.root.display().to_string());
                });
                return;
            }
            let theme = self.theme.clone();
            let font_size = self.settings.get_i64("editor.fontSize").unwrap_or(14) as f32;
            let Some(doc) = self.open.get_mut(self.active) else {
                return;
            };
            if self.needs_job {
                doc.rehighlight();
                doc.rebuild_job(&theme, font_size);
            }
            let job = doc.highlight_job.clone();
            let text = &mut doc.text;
            let mut layouter = move |ui: &egui::Ui, _string: &dyn egui::TextBuffer, _wrap: f32| {
                ui.painter().layout_job(job.clone())
            };
            let editor_height = ui.available_height();
            egui::ScrollArea::both()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        let line_count = doc.buffer.line_count();
                        let mut numbers = String::with_capacity(line_count as usize * 4);
                        for line in 1..=line_count {
                            numbers.push_str(&format!("{line:>5}\n"));
                        }
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(numbers)
                                    .monospace()
                                    .size(font_size)
                                    .color(parse_color(&theme.gutter).unwrap_or(Color32::GRAY)),
                            )
                            .selectable(false),
                        );
                        let output = egui::TextEdit::multiline(text)
                            .font(egui::FontId::monospace(font_size))
                            .desired_width(f32::INFINITY)
                            .desired_rows(30)
                            .min_size(egui::vec2(0.0, editor_height))
                            .lock_focus(true)
                            .layouter(&mut layouter)
                            .show(ui);
                        if let Some(range) = output.cursor_range {
                            let char_index = range.primary.index;
                            let byte = text
                                .char_indices()
                                .nth(char_index)
                                .map(|(b, _)| b)
                                .unwrap_or(text.len());
                            self.cursor = doc.buffer.position_at(byte);
                        }
                        if output.response.changed() {
                            self.needs_job = true;
                        }
                    });
                });
            doc.sync_from_editor();
            if doc.dirty {
                self.tabs.mark_dirty(&doc.uri, true);
            }
            if self.needs_job {
                doc.rehighlight();
                doc.rebuild_job(&theme, font_size);
                self.needs_job = false;
            }
        });
    }

    /// Touch-first toolbar. Android has no F1/F10 and often no hardware
    /// keyboard, so every essential action needs a visible button.
    fn toolbar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                let height = 34.0;
                let button = |ui: &mut egui::Ui, width: f32, label: &str| {
                    ui.add_sized([width, height], egui::Button::new(label))
                        .clicked()
                };
                if button(ui, 64.0, "Menu") {
                    self.sidebar = !self.sidebar;
                }
                if button(ui, 76.0, "Open") {
                    self.browser = Some(Browser::open(self.root.clone()));
                }
                if button(ui, 70.0, "New") {
                    let mut browser = Browser::open(self.root.clone());
                    browser.new_name = "untitled.md".into();
                    browser.focus_new = true;
                    self.browser = Some(browser);
                }
                if button(ui, 70.0, "Save") {
                    self.save(false);
                }
                if button(ui, 76.0, "Cmds") {
                    self.open_palette(PaletteMode::Commands);
                }
                if button(ui, 70.0, "Find") {
                    self.panel = true;
                    self.panel_tab = PanelTab::Search;
                    self.focus_search = true;
                }
                if button(ui, 70.0, "Term") {
                    self.run_command("workbench.action.terminal.toggleTerminal");
                }
            });
        });
    }

    fn browser_window(&mut self, ctx: &egui::Context) {
        let Some(mut browser) = self.browser.take() else {
            return;
        };
        let mut close = false;
        let mut open_file = None;
        egui::Window::new("Files")
            .collapsible(false)
            .resizable(true)
            .default_size([560.0, 520.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .add_sized([70.0, 32.0], egui::Button::new("⬆ Up"))
                        .clicked()
                    {
                        if let Some(parent) = browser.dir.parent() {
                            browser.dir = parent.to_path_buf();
                            browser.refresh();
                        }
                    }
                    ui.label(browser.dir.display().to_string());
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(300.0)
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
                                    browser.dir = path;
                                    browser.refresh();
                                } else {
                                    open_file = Some(path);
                                }
                            }
                        }
                    });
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
                        .add_sized([110.0, 32.0], egui::Button::new("Create dir"))
                        .clicked()
                    {
                        let name = browser.new_name.trim().to_string();
                        if !name.is_empty() {
                            let path = browser.dir.join(&name);
                            match std::fs::create_dir_all(&path) {
                                Ok(()) => browser.refresh(),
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
        if !close {
            self.browser = Some(browser);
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
        })
        .collapsible(false)
        .resizable(true)
        .default_width(560.0)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 80.0])
        .show(ctx, |ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut palette.query)
                    .hint_text("Type to filter")
                    .desired_width(f32::INFINITY),
            );
            response.request_focus();
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    if palette.mode == PaletteMode::GotoLine {
                        let line: u32 = palette.query.parse().unwrap_or(1);
                        if ui.button(format!("Go to line {line}")).clicked() {
                            self.goto_line(line);
                            close = true;
                        }
                        return;
                    }
                    let query = palette.query.to_lowercase();
                    let mut chosen = None;
                    for (id, label) in palette.items.iter().filter(|(id, label)| {
                        query.is_empty()
                            || label.to_lowercase().contains(&query)
                            || id.to_lowercase().contains(&query)
                    }) {
                        if ui.selectable_label(false, label).clicked() {
                            chosen = Some(id.clone());
                        }
                    }
                    if let Some(id) = chosen {
                        match palette.mode {
                            PaletteMode::Commands => self.run_command(&id),
                            PaletteMode::Files => self.open_path(Path::new(&id)),
                            PaletteMode::GotoLine => {}
                        }
                        close = true;
                    }
                });
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                if let Some((id, _)) = palette.items.first() {
                    let id = id.clone();
                    match palette.mode {
                        PaletteMode::Commands => self.run_command(&id),
                        PaletteMode::Files => self.open_path(Path::new(&id)),
                        PaletteMode::GotoLine => {
                            let line: u32 = palette.query.parse().unwrap_or(1);
                            self.goto_line(line);
                        }
                    }
                    close = true;
                }
            }
        });
        if !close {
            self.palette = Some(palette);
        }
    }

    fn goto_line(&mut self, line: u32) {
        if let Some(doc) = self.open.get_mut(self.active) {
            let target = Position::new(line.saturating_sub(1), 0);
            doc.buffer
                .set_cursors(CursorSet::single(Selection::cursor(target)));
            self.status = format!("Moved to line {line}");
        }
    }
}

impl eframe::App for EditorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let rect = ctx.content_rect();
        if rect != self.last_rect {
            self.last_rect = rect;
            log::info!("content_rect now {rect:?}");
        }
        #[cfg(target_os = "android")]
        {
            android_ime::ensure_immersive();
            let ime = android_ime::ime_height_px() as f32 / ctx.pixels_per_point();
            let limit = ctx.content_rect().height() * 0.6;
            if ime > 0.0 {
                egui::TopBottomPanel::bottom("soft-keyboard")
                    .exact_height(ime.min(limit))
                    .frame(egui::Frame::NONE)
                    .show(ctx, |_| {});
            }
        }
        self.handle_shortcuts(ctx);
        self.toolbar(ctx);
        self.top_bar(ctx);
        self.status_bar(ctx);
        self.sidebar(ctx);
        self.panel(ctx);
        self.editor(ctx);
        self.palette_window(ctx);
        self.browser_window(ctx);
        if self.panel_tab == PanelTab::Terminal && self.panel {
            self.poll_terminal();
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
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
) {
    if entry.is_dir {
        if depth == 0 {
            for child in &entry.children {
                tree_node(ui, child, depth + 1, to_open, active);
            }
            return;
        }
        egui::CollapsingHeader::new(format!("📁 {}", entry.name))
            .default_open(depth < 2)
            .show(ui, |ui| {
                for child in &entry.children {
                    tree_node(ui, child, depth + 1, to_open, active);
                }
            });
    } else {
        let selected = active.as_ref() == Some(&entry.path);
        let icon = if entry.name.ends_with(".rs") {
            "🦀"
        } else {
            "📄"
        };
        if ui
            .selectable_label(selected, format!("{icon} {}", entry.name))
            .clicked()
        {
            *to_open = Some(entry.path.clone());
        }
    }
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
    fn editor_rect_matches_layout_model() {
        let window = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, 800.0));
        let rect = editor_rect(window, Metrics::default(), true, false);
        assert!(rect.width > 0.0);
        assert!(rect.height > 0.0);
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
        doc.rebuild_job(&Theme::dark(), 14.0);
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
