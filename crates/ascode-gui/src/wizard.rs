//! First-run setup.
//!
//! Six short pages, each writing a setting the workbench really reads, so the
//! wizard cannot drift from the settings it claims to change. Finishing sets
//! `workbench.setupComplete`, which is what stops it appearing again.

use std::path::PathBuf;

use eframe::egui::{self, Color32, RichText};

use crate::chrome;
use crate::icons;

/// What the wizard came back with.
pub enum Action {
    /// Still open.
    None,
    /// Reached the end; the caller applies these.
    Finish(Settings),
    /// "Skip for now" or the window was closed.
    Cancel,
}

/// The settings the wizard collected.
#[derive(Debug, Clone)]
pub struct Settings {
    pub theme: String,
    pub font_size: i64,
    pub tab_size: i64,
    pub word_wrap: bool,
    pub open_folder: Option<PathBuf>,
}

pub struct Wizard {
    step: usize,
    theme: String,
    font_size: i64,
    tab_size: i64,
    word_wrap: bool,
    /// Folders offered on the project page.
    projects: Vec<PathBuf>,
    chosen_project: Option<PathBuf>,
}

const STEPS: [(&str, &str); 6] = [
    ("Welcome", "A Rust editor for desktops and phones"),
    ("Colours", "Pick a theme you can read all day"),
    ("Editing", "How the editor lays text out"),
    ("Tools", "What is installed on this machine"),
    ("Project", "Open a folder to work in"),
    ("Ready", "You can change all of this later"),
];

impl Wizard {
    pub fn new(theme: &str, font_size: i64, tab_size: i64, projects: Vec<PathBuf>) -> Self {
        Wizard {
            step: 0,
            theme: theme.to_string(),
            font_size,
            tab_size,
            word_wrap: false,
            chosen_project: projects.first().cloned(),
            projects,
        }
    }

    /// Draw the wizard window and report what the user did.
    pub fn show(&mut self, ctx: &egui::Context, colors: &crate::Colors) -> Action {
        let mut action = Action::None;
        let mut close = false;
        let screen = ctx.content_rect();
        egui::Window::new("Set up AsCode")
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .default_width(screen.width().min(720.0) - 40.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(
                egui::Frame::NONE
                    .fill(colors.side_bar)
                    .stroke(egui::Stroke::new(1.0_f32, colors.border)),
            )
            .show(ctx, |ui| {
                ui.set_width((screen.width().min(720.0) - 56.0).max(320.0));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::Vec2::splat(26.0), egui::Sense::hover());
                    icons::mark(ui.painter(), rect);
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!(
                            "Step {} of {} — {}",
                            self.step + 1,
                            STEPS.len(),
                            STEPS[self.step].0
                        ))
                        .size(13.0)
                        .color(colors.muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if chrome::icon_button(
                            ui,
                            icons::Icon::Close,
                            20.0,
                            colors.muted,
                            colors.hover,
                        )
                        .clicked()
                        {
                            close = true;
                        }
                    });
                });
                // Step pips double as a progress bar.
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for index in 0..STEPS.len() {
                        let (rect, response) = ui.allocate_exact_size(
                            egui::Vec2::new(
                                (ui.available_width() - 36.0) / STEPS.len() as f32,
                                3.0,
                            ),
                            egui::Sense::hover(),
                        );
                        let color = if index <= self.step {
                            colors.accent
                        } else {
                            colors.border
                        };
                        ui.painter().rect_filled(rect, 1.5, color);
                        if index < self.step && response.hovered() {
                            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                    }
                });
                ui.add_space(14.0);
                ui.label(
                    RichText::new(STEPS[self.step].0)
                        .size(24.0)
                        .color(colors.text)
                        .strong(),
                );
                ui.label(
                    RichText::new(STEPS[self.step].1)
                        .size(13.0)
                        .color(colors.muted),
                );
                ui.add_space(14.0);
                egui::ScrollArea::vertical()
                    .max_height((screen.height() - 320.0).max(220.0))
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.step {
                        0 => self.welcome_page(ui, colors),
                        1 => self.colours_page(ui, colors),
                        2 => self.editing_page(ui, colors),
                        3 => self.tools_page(ui, colors),
                        4 => self.project_page(ui, colors),
                        _ => self.ready_page(ui, colors),
                    });
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if self.step > 0
                        && ui
                            .add_sized([90.0, 32.0], egui::Button::new("Back"))
                            .clicked()
                    {
                        self.step -= 1;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if self.step + 1 == STEPS.len() {
                            "Start coding"
                        } else {
                            "Next"
                        };
                        let primary = egui::Button::new(RichText::new(label).color(Color32::WHITE))
                            .fill(colors.accent);
                        if ui.add_sized([150.0, 32.0], primary).clicked() {
                            if self.step + 1 == STEPS.len() {
                                action = Action::Finish(Settings {
                                    theme: self.theme.clone(),
                                    font_size: self.font_size,
                                    tab_size: self.tab_size,
                                    word_wrap: self.word_wrap,
                                    open_folder: self.chosen_project.clone(),
                                });
                            } else {
                                self.step += 1;
                            }
                        }
                        if ui
                            .add_sized([110.0, 32.0], egui::Button::new("Skip for now"))
                            .clicked()
                        {
                            action = Action::Cancel;
                        }
                    });
                });
                ui.add_space(4.0);
            });
        if close && matches!(action, Action::None) {
            return Action::Cancel;
        }
        action
    }

    fn welcome_page(&self, ui: &mut egui::Ui, colors: &crate::Colors) {
        ui.label(
            RichText::new(
                "AsCode is a workbench written in Rust: the editor, the terminal, source control, \
                 language servers and the file tree are one binary, and the same binary runs on \
                 Android. Nothing here phones home unless you sign in to GitHub.",
            )
            .size(13.5)
            .color(colors.text),
        );
        ui.add_space(10.0);
        for (icon, title, body) in [
            (
                icons::Icon::Sparkle,
                "Language detection",
                "Files pick their language from the name or the content, so a pasted JSON blob highlights itself.",
            ),
            (
                icons::Icon::SourceControl,
                "Source control",
                "Stage, commit, branch, stash and diff without leaving the keybinding you already know.",
            ),
            (
                icons::Icon::Flask,
                "Testing",
                "Tests are found by reading the sources, then run with the project's own runner.",
            ),
        ] {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(20.0), egui::Sense::hover());
                icons::paint(ui.painter(), rect, icon, colors.accent, 1.1);
                ui.add_space(2.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).size(13.0).color(colors.text).strong());
                    ui.label(RichText::new(body).size(12.0).color(colors.muted));
                });
            });
            ui.add_space(8.0);
        }
    }

    fn colours_page(&mut self, ui: &mut egui::Ui, colors: &crate::Colors) {
        ui.label(
            RichText::new("The preview uses the real palette.")
                .size(12.0)
                .color(colors.muted),
        );
        ui.add_space(8.0);
        let width = ((ui.available_width() - 24.0) / 2.0).max(140.0);
        let themes = ascode_syntax::Theme::all();
        for row in themes.chunks(2) {
            ui.horizontal(|ui| {
                for theme in row {
                    let selected = theme.name == self.theme;
                    let (rect, response) =
                        ui.allocate_exact_size(egui::Vec2::new(width, 72.0), egui::Sense::click());
                    let background =
                        crate::parse_color(&theme.background).unwrap_or(Color32::from_gray(30));
                    let foreground =
                        crate::parse_color(&theme.foreground).unwrap_or(Color32::WHITE);
                    let keyword =
                        crate::parse_color(&theme.style(ascode_syntax::TokenKind::Keyword).color)
                            .unwrap_or(foreground);
                    let string =
                        crate::parse_color(&theme.style(ascode_syntax::TokenKind::String).color)
                            .unwrap_or(foreground);
                    ui.painter().rect_filled(rect, 5.0, background);
                    ui.painter().rect_stroke(
                        rect,
                        5.0,
                        egui::Stroke::new(
                            if selected { 2.0_f32 } else { 1.0_f32 },
                            if selected {
                                colors.accent
                            } else {
                                colors.border
                            },
                        ),
                        egui::StrokeKind::Inside,
                    );
                    let text = egui::Pos2::new(rect.left() + 10.0, rect.top() + 16.0);
                    ui.painter().text(
                        text,
                        egui::Align2::LEFT_TOP,
                        "fn main() {",
                        egui::FontId::monospace(12.0),
                        keyword,
                    );
                    ui.painter().text(
                        text + egui::Vec2::new(0.0, 18.0),
                        egui::Align2::LEFT_TOP,
                        "  print(\"hi\");",
                        egui::FontId::monospace(12.0),
                        string,
                    );
                    ui.painter().text(
                        text + egui::Vec2::new(0.0, 38.0),
                        egui::Align2::LEFT_TOP,
                        &theme.name,
                        egui::FontId::proportional(11.5),
                        foreground,
                    );
                    if response.clicked() {
                        self.theme = theme.name.clone();
                    }
                    if response.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                }
            });
            ui.add_space(8.0);
        }
    }

    fn editing_page(&mut self, ui: &mut egui::Ui, colors: &crate::Colors) {
        ui.label(RichText::new("Font size").size(12.5).color(colors.text));
        ui.add(egui::Slider::new(&mut self.font_size, 10..=28).suffix(" px"));
        ui.add_space(10.0);
        ui.label(RichText::new("Tab size").size(12.5).color(colors.text));
        ui.horizontal(|ui| {
            for size in [2i64, 4, 8] {
                if ui
                    .selectable_label(self.tab_size == size, format!("{size}"))
                    .clicked()
                {
                    self.tab_size = size;
                }
            }
        });
        ui.add_space(10.0);
        ui.checkbox(&mut self.word_wrap, "Wrap long lines");
        ui.add_space(12.0);
        let sample = egui::RichText::new("let total = add(1, 2); // the quick brown fox")
            .monospace()
            .size(self.font_size as f32)
            .color(colors.text);
        egui::Frame::NONE
            .fill(colors.panel)
            .inner_margin(10.0)
            .corner_radius(4.0)
            .show(ui, |ui| {
                ui.label(sample);
            });
    }

    fn tools_page(&self, ui: &mut egui::Ui, colors: &crate::Colors) {
        ui.label(
            RichText::new(
                "AsCode runs whatever tools the project already has. Missing ones are only needed \
                 for those languages.",
            )
            .size(12.5)
            .color(colors.muted),
        );
        ui.add_space(10.0);
        for (program, args, what) in [
            ("git", vec!["--version"], "Source control"),
            ("rust-analyzer", vec!["--version"], "Rust language server"),
            ("node", vec!["--version"], "JavaScript tooling"),
            ("python3", vec!["--version"], "Python tooling"),
        ] {
            let output = std::process::Command::new(program)
                .args(&args)
                .output()
                .ok()
                .filter(|output| output.status.success());
            let (mark, color) = match &output {
                Some(_) => (icons::Icon::Check, Color32::from_rgb(0x4E, 0xC9, 0x6F)),
                None => (icons::Icon::Warning, Color32::from_rgb(0xCC, 0xA7, 0x00)),
            };
            ui.horizontal(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(14.0), egui::Sense::hover());
                icons::paint(ui.painter(), rect, mark, color, 1.1);
                ui.add_space(4.0);
                ui.label(
                    RichText::new(program)
                        .size(12.5)
                        .color(colors.text)
                        .strong(),
                );
                let version = output
                    .as_ref()
                    .map(|output| {
                        String::from_utf8_lossy(&output.stdout)
                            .lines()
                            .next()
                            .unwrap_or("")
                            .trim()
                            .to_string()
                    })
                    .unwrap_or_else(|| "not found".into());
                ui.label(RichText::new(version).size(11.5).color(colors.muted));
                ui.label(RichText::new(what).size(11.0).color(colors.muted).italics());
            });
            ui.add_space(6.0);
        }
    }

    fn project_page(&mut self, ui: &mut egui::Ui, colors: &crate::Colors) {
        if self.projects.is_empty() {
            ui.label(
                RichText::new("No recent folders. You can open one from the welcome page.")
                    .size(12.5)
                    .color(colors.muted),
            );
        }
        for path in self.projects.clone() {
            let selected = self.chosen_project.as_deref() == Some(path.as_path());
            let label = path.display().to_string();
            if ui.selectable_label(selected, label).clicked() {
                self.chosen_project = Some(path);
            }
        }
        if let Some(chosen) = &self.chosen_project {
            ui.add_space(8.0);
            ui.label(
                RichText::new(format!("Will open {}", chosen.display()))
                    .size(11.5)
                    .color(colors.accent),
            );
        }
        ui.add_space(10.0);
        if ui
            .add_sized([190.0, 30.0], egui::Button::new("Skip opening a folder"))
            .clicked()
        {
            self.chosen_project = None;
        }
    }

    fn ready_page(&self, ui: &mut egui::Ui, colors: &crate::Colors) {
        ui.label(
            RichText::new(format!(
                "Theme: {}\nFont: {} px\nTab: {} spaces\nWrap: {}",
                self.theme,
                self.font_size,
                self.tab_size,
                if self.word_wrap { "on" } else { "off" }
            ))
            .size(13.0)
            .color(colors.text),
        );
        ui.add_space(10.0);
        ui.label(
            RichText::new(
                "Ctrl+Shift+P opens every command. Ctrl+Shift+G is source control, Ctrl+Shift+X \
                 extensions, and F1 does the same as the palette.",
            )
            .size(12.0)
            .color(colors.muted),
        );
    }
}
