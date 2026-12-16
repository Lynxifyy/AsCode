//! Walkthroughs: a guided page per topic, with steps that tick themselves off
//! when the user actually does the thing.
//!
//! The old welcome page linked three titles straight back at the README. A
//! walkthrough is its own page in the editor area, and each step either runs a
//! real command or watches for the state that command produces.

use std::collections::BTreeSet;

use eframe::egui::{self, Color32, RichText};

use crate::chrome;
use crate::icons;

/// Something the workbench can observe, used to auto-complete a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auto {
    PaletteOpened,
    TerminalOpened,
    SourceControlOpened,
    TestsOpened,
    ProjectOpened,
    SettingsOpened,
    LanguageChanged,
    GithubConnected,
}

/// What the workbench has seen so far this session.
#[derive(Debug, Default, Clone)]
pub struct Facts {
    pub palette_opened: bool,
    pub terminal_opened: bool,
    pub source_control_opened: bool,
    pub tests_opened: bool,
    pub project_opened: bool,
    pub settings_opened: bool,
    pub language_changed: bool,
    pub commit_made: bool,
    pub theme_changed: bool,
    pub github_connected: bool,
}

impl Facts {
    pub fn satisfies(&self, auto: Auto) -> bool {
        match auto {
            Auto::PaletteOpened => self.palette_opened,
            Auto::TerminalOpened => self.terminal_opened,
            Auto::SourceControlOpened => self.source_control_opened,
            Auto::TestsOpened => self.tests_opened,
            Auto::ProjectOpened => self.project_opened,
            Auto::SettingsOpened => self.settings_opened,
            Auto::LanguageChanged => self.language_changed,
            Auto::GithubConnected => self.github_connected,
        }
    }
}

pub struct Step {
    pub title: &'static str,
    pub body: &'static str,
    /// Button label and command id; the caller runs the command.
    pub command: Option<(&'static str, &'static str)>,
    pub auto: Option<Auto>,
}

pub struct Walkthrough {
    pub id: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub steps: Vec<Step>,
}

/// The three tours the welcome page offers.
pub fn catalog() -> Vec<Walkthrough> {
    vec![
        Walkthrough {
            id: "get-started",
            title: "Get Started with AsCode",
            subtitle: "Your first ten minutes in the workbench",
            steps: vec![
                Step {
                    title: "Open a project",
                    body: "A project is a folder. The Explorer lists it, Source Control reads its \
                           .git directory, and Testing scans it for tests.",
                    command: Some(("Open a folder…", "file.openFolder")),
                    auto: Some(Auto::ProjectOpened),
                },
                Step {
                    title: "Find any command",
                    body: "Ctrl+Shift+P opens the command palette. Every menu item is a command, so \
                           anything the mouse can do, the palette can do without leaving the keyboard.",
                    command: Some(("Open the palette", "workbench.action.showCommands")),
                    auto: Some(Auto::PaletteOpened),
                },
                Step {
                    title: "Save without hunting",
                    body: "Ctrl+S saves the active file. A dot on the tab means unsaved changes; the \
                           square in the title bar goes hollow when the buffer is clean.",
                    command: Some(("New untitled file", "file.new")),
                    auto: None,
                },
            ],
        },
        Walkthrough {
            id: "fundamentals",
            title: "Learn the Fundamentals",
            subtitle: "Editing, search, terminal and language servers",
            steps: vec![
                Step {
                    title: "Search the whole workspace",
                    body: "Ctrl+Shift+F searches every file for text or a regular expression, with \
                           case and whole-word toggles. Results jump straight to the matching line.",
                    command: Some(("Open Search", "workbench.view.search")),
                    auto: None,
                },
                Step {
                    title: "Use the built-in terminal",
                    body: "Ctrl+` opens a real shell in the panel, started in the project folder. It \
                           is a pty, not a simulation, so interactive tools behave.",
                    command: Some(("Open the terminal", "workbench.action.terminal.toggleTerminal")),
                    auto: Some(Auto::TerminalOpened),
                },
                Step {
                    title: "Let the language server work",
                    body: "Rust, TypeScript and Python servers are started on demand. Hover for \
                           types, Ctrl+Space to complete, F2 to rename, Shift+Alt+F to format.",
                    command: Some(("Show problems", "workbench.actions.view.problems")),
                    auto: None,
                },
                Step {
                    title: "Switch language mode by hand",
                    body: "The language in the status bar is a button. Automatic detection is the \
                           default, but a click pins the mode and a second click can hand it back.",
                    command: Some(("Change Language Mode", "workbench.action.editor.changeLanguageMode")),
                    auto: Some(Auto::LanguageChanged),
                },
            ],
        },
        Walkthrough {
            id: "productivity",
            title: "Boost your Productivity",
            subtitle: "Source control, tests, settings and accounts",
            steps: vec![
                Step {
                    title: "Commit from the panel",
                    body: "Hover a changed file for stage and discard, write a message, press Ctrl+Enter. \
                           Branch, stash and pop are all in the same view.",
                    command: Some(("Open Source Control", "workbench.view.scm")),
                    auto: Some(Auto::SourceControlOpened),
                },
                Step {
                    title: "Run the tests you already have",
                    body: "Testing finds #[test], def test_, it() and func TestXxx without configuration, \
                           then runs the project's own runner.",
                    command: Some(("Open Testing", "workbench.view.testing")),
                    auto: Some(Auto::TestsOpened),
                },
                Step {
                    title: "Make it yours",
                    body: "Settings, themes and every keybinding are editable in the settings tab; the \
                           file on disk stays plain JSON, so it can be committed with the project.",
                    command: Some(("Open Settings", "workbench.action.openSettings")),
                    auto: Some(Auto::SettingsOpened),
                },
                Step {
                    title: "Connect GitHub",
                    body: "Signing in stores a token in the config directory and lets Source Control \
                           push and pull over HTTPS without a credential prompt.",
                    command: Some(("Manage Accounts", "workbench.action.accounts")),
                    auto: Some(Auto::GithubConnected),
                },
            ],
        },
    ]
}

/// Which steps are done: `walkthrough-id/step-index`.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    done: BTreeSet<String>,
}

impl Progress {
    pub fn from_json(value: Option<&serde_json::Value>) -> Self {
        let mut progress = Progress::default();
        if let Some(items) = value.and_then(|value| value.as_array()) {
            for item in items {
                if let Some(key) = item.as_str() {
                    progress.done.insert(key.to_string());
                }
            }
        }
        progress
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::Value::Array(
            self.done
                .iter()
                .map(|key| serde_json::Value::String(key.clone()))
                .collect(),
        )
    }

    fn key(walkthrough: &Walkthrough, index: usize) -> String {
        format!("{}/{index}", walkthrough.id)
    }

    pub fn is_done(&self, walkthrough: &Walkthrough, index: usize) -> bool {
        self.done.contains(&Self::key(walkthrough, index))
    }

    pub fn mark(&mut self, walkthrough: &Walkthrough, index: usize) -> bool {
        self.done.insert(Self::key(walkthrough, index))
    }

    pub fn done_count(&self, walkthrough: &Walkthrough) -> usize {
        (0..walkthrough.steps.len())
            .filter(|index| self.is_done(walkthrough, *index))
            .count()
    }
}

pub enum Action {
    None,
    Run(&'static str),
    Close,
}

/// Draw the walkthrough page. `facts` lets finished steps tick themselves.
pub fn view(
    ui: &mut egui::Ui,
    walkthrough: &Walkthrough,
    progress: &mut Progress,
    facts: &Facts,
    colors: &crate::Colors,
) -> Action {
    let mut action = Action::None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let width = ui.available_width().min(760.0);
            ui.horizontal(|ui| {
                ui.add_space(((ui.available_width() - width) * 0.5).max(16.0));
                ui.vertical(|ui| {
                    ui.set_max_width(width);
                    ui.add_space(24.0);
                    ui.horizontal(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(26.0), egui::Sense::hover());
                        icons::paint(ui.painter(), rect, icons::Icon::Sparkle, colors.accent, 1.2);
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("WALKTHROUGH")
                                .size(11.0)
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
                                action = Action::Close;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(walkthrough.title)
                            .size(26.0)
                            .color(colors.text)
                            .strong(),
                    );
                    ui.label(
                        RichText::new(walkthrough.subtitle)
                            .size(13.5)
                            .color(colors.muted),
                    );
                    ui.add_space(12.0);

                    let total = walkthrough.steps.len();
                    let mut done = progress.done_count(walkthrough);
                    // A satisfied fact counts as done even if the checkbox was
                    // never ticked by hand.
                    for (index, step) in walkthrough.steps.iter().enumerate() {
                        if let Some(auto) = step.auto {
                            if facts.satisfies(auto) && progress.mark(walkthrough, index) {
                                done += 1;
                            }
                        }
                    }
                    let fraction = done as f32 / total.max(1) as f32;
                    let (bar, _) = ui.allocate_exact_size(
                        egui::Vec2::new(ui.available_width(), 3.0),
                        egui::Sense::hover(),
                    );
                    ui.painter().rect_filled(bar, 1.5, colors.border);
                    ui.painter().rect_filled(
                        egui::Rect::from_min_size(
                            bar.min,
                            egui::Vec2::new(bar.width() * fraction, bar.height()),
                        ),
                        1.5,
                        colors.accent,
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("{done} of {total} done"))
                            .size(11.5)
                            .color(colors.muted),
                    );
                    ui.add_space(14.0);

                    for (index, step) in walkthrough.steps.iter().enumerate() {
                        let is_done = progress.is_done(walkthrough, index);
                        let fill = if is_done { colors.panel } else { colors.active };
                        egui::Frame::NONE
                            .fill(fill)
                            .stroke(egui::Stroke::new(1.0_f32, colors.border))
                            .corner_radius(6.0)
                            .inner_margin(12.0)
                            .show(ui, |ui| {
                                ui.horizontal_top(|ui| {
                                    let (box_rect, box_response) = ui.allocate_exact_size(
                                        egui::Vec2::splat(18.0),
                                        egui::Sense::click(),
                                    );
                                    ui.painter().rect_stroke(
                                        box_rect,
                                        4.0,
                                        egui::Stroke::new(
                                            1.4_f32,
                                            if is_done { colors.accent } else { colors.border },
                                        ),
                                        egui::StrokeKind::Inside,
                                    );
                                    if is_done {
                                        let tick = egui::Rect::from_center_size(
                                            box_rect.center(),
                                            egui::Vec2::splat(11.0),
                                        );
                                        icons::paint(
                                            ui.painter(),
                                            tick,
                                            icons::Icon::Check,
                                            colors.accent,
                                            1.4,
                                        );
                                    }
                                    if box_response.clicked() {
                                        progress.mark(walkthrough, index);
                                    }
                                    if box_response.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    ui.add_space(8.0);
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(step.title)
                                                .size(14.0)
                                                .color(colors.text)
                                                .strong(),
                                        );
                                        ui.add_space(2.0);
                                        ui.label(
                                            RichText::new(step.body).size(12.5).color(colors.muted),
                                        );
                                        if let Some((label, command)) = step.command {
                                            ui.add_space(6.0);
                                            let button = egui::Button::new(
                                                RichText::new(label).size(12.0).color(Color32::WHITE),
                                            )
                                            .fill(colors.accent);
                                            if ui.add_sized([190.0, 26.0], button).clicked() {
                                                action = Action::Run(command);
                                            }
                                        }
                                    });
                                });
                            });
                        ui.add_space(10.0);
                    }
                    if done == total {
                        egui::Frame::NONE
                            .fill(colors.panel)
                            .corner_radius(6.0)
                            .inner_margin(14.0)
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("Walkthrough complete")
                                        .size(15.0)
                                        .color(colors.text)
                                        .strong(),
                                );
                                ui.label(
                                    RichText::new(
                                        "Pick another tour from the welcome page, or close this tab.",
                                    )
                                    .size(12.5)
                                    .color(colors.muted),
                                );
                            });
                    }
                    ui.add_space(24.0);
                });
            });
        });
    if let Action::Close = action {
        // Nothing else to do here; the caller closes the tab.
    }
    action
}
