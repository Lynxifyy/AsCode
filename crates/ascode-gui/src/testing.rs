//! The Testing view: discovered tests, and running them for real.
//!
//! Discovery comes from `ascode-testing`. Running spawns the project's own
//! runner with piped output, drains it on a background thread, and parses the
//! per-test lines into pass/fail marks.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError};

use ascode_testing::{CommandSpec, Framework, Outcome, Suite};
use eframe::egui::{self, RichText};

use crate::chrome;
use crate::icons;

pub enum Action {
    None,
    Open { path: PathBuf, line: u32 },
    Refreshed,
    RunAll,
    RunOne(usize),
    Stop,
}

struct Run {
    child: Option<Child>,
    lines: Receiver<String>,
    framework: Framework,
    label: String,
    collected: Vec<String>,
}

impl Run {
    fn spawn(spec: &CommandSpec) -> std::io::Result<Run> {
        let mut child = Command::new(&spec.program)
            .args(&spec.args)
            .current_dir(&spec.cwd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("CLICOLOR_FORCE", "0")
            .env("NO_COLOR", "1")
            .spawn()?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (sender, lines) = std::sync::mpsc::channel();
        let streams: Vec<Box<dyn std::io::Read + Send>> = [
            stdout.map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
            stderr.map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
        ]
        .into_iter()
        .flatten()
        .collect();
        for stream in streams {
            let sender = sender.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    if sender.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        Ok(Run {
            child: Some(child),
            lines,
            framework: spec.framework,
            label: spec.label.clone(),
            collected: Vec::new(),
        })
    }
}

#[derive(Default)]
pub struct State {
    pub suites: Vec<Suite>,
    pub results: Vec<(String, Outcome)>,
    /// Suite indices whose last run failed, for the red badge in the tree.
    pub failed: std::collections::HashSet<String>,
    pub passed: std::collections::HashSet<String>,
    loaded: bool,
    run: Option<Run>,
    queue: std::collections::VecDeque<CommandSpec>,
    pub filter: String,
    pub last_label: Option<String>,
    pub exit_ok: Option<bool>,
    /// The suite file whose output is being parsed, so its badge updates.
    current_suite: Option<String>,
}

impl State {
    pub fn is_running(&self) -> bool {
        self.run.is_some()
    }

    pub fn running_label(&self) -> Option<&str> {
        self.run.as_ref().map(|run| run.label.as_str())
    }

    /// Rescan the workspace. Cheap enough to call on view open.
    pub fn refresh(&mut self, root: &std::path::Path) {
        self.suites = ascode_testing::discover(root, 4000);
        self.loaded = true;
    }

    pub fn ensure_loaded(&mut self, root: &std::path::Path) {
        if !self.loaded {
            self.refresh(root);
        }
    }

    pub fn start_suite(&mut self, root: &std::path::Path, index: usize) {
        let Some(suite) = self.suites.get(index) else {
            return;
        };
        if let Some(spec) = ascode_testing::command_for(root, Some(suite)) {
            self.current_suite = Some(suite.relative.clone());
            self.begin(vec![spec]);
        }
    }

    pub fn start_all(&mut self, root: &std::path::Path) {
        let commands = ascode_testing::workspace_commands(root);
        if commands.is_empty() {
            self.last_label = Some("No build system found to run".into());
            return;
        }
        self.current_suite = None;
        self.begin(commands);
    }

    fn begin(&mut self, commands: Vec<CommandSpec>) {
        self.queue = commands.into();
        self.results.clear();
        self.exit_ok = None;
        self.next_in_queue();
    }

    fn next_in_queue(&mut self) {
        while let Some(spec) = self.queue.pop_front() {
            match Run::spawn(&spec) {
                Ok(run) => {
                    self.last_label = Some(spec.label.clone());
                    self.run = Some(run);
                    return;
                }
                Err(error) => {
                    self.results.push((
                        format!("{} (could not start: {error})", spec.label),
                        Outcome::Failed,
                    ));
                }
            }
        }
        self.run = None;
    }

    pub fn stop(&mut self) {
        self.queue.clear();
        if let Some(run) = &mut self.run {
            if let Some(child) = &mut run.child {
                let _ = child.kill();
            }
        }
        self.run = None;
    }

    /// Drain output. Every line goes to the Output panel; the finished run's
    /// lines are parsed into results.
    pub fn poll(&mut self, output: &mut Vec<String>) {
        let Some(run) = &mut self.run else {
            return;
        };
        let mut closed = false;
        loop {
            match run.lines.try_recv() {
                Ok(line) => {
                    output.push(line.clone());
                    run.collected.push(line);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    closed = true;
                    break;
                }
            }
        }
        if !closed {
            return;
        }
        let status = run
            .child
            .as_mut()
            .and_then(|child| child.wait().ok())
            .map(|status| status.success());
        let parsed = ascode_testing::parse_output(run.framework, &run.collected.join("\n"));
        let any_failed = parsed
            .iter()
            .any(|result| result.outcome == Outcome::Failed);
        if let Some(suite) = self.current_suite.clone() {
            if any_failed || (parsed.is_empty() && status == Some(false)) {
                self.failed.insert(suite.clone());
                self.passed.remove(&suite);
            } else {
                self.passed.insert(suite.clone());
                self.failed.remove(&suite);
            }
        }
        if parsed.is_empty() && status == Some(false) {
            self.exit_ok = Some(false);
        } else {
            self.results.extend(
                parsed
                    .into_iter()
                    .map(|result| (result.name, result.outcome)),
            );
            self.exit_ok = status;
        }
        self.run = None;
        self.next_in_queue();
    }

    /// Counts for the summary line under the header.
    pub fn counts(&self) -> (usize, usize, usize) {
        let passed = self
            .results
            .iter()
            .filter(|(_, outcome)| *outcome == Outcome::Passed)
            .count();
        let failed = self
            .results
            .iter()
            .filter(|(_, outcome)| *outcome == Outcome::Failed)
            .count();
        let ignored = self
            .results
            .iter()
            .filter(|(_, outcome)| *outcome == Outcome::Ignored)
            .count();
        (passed, failed, ignored)
    }
}

/// Draw the Testing side bar view.
pub fn view(ui: &mut egui::Ui, state: &mut State, colors: &crate::Colors) -> Action {
    let mut action = Action::None;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        let running = state.is_running();
        let primary = egui::Button::new(
            RichText::new(if running { "Stop" } else { "Run All" })
                .size(12.0)
                .color(eframe::egui::Color32::WHITE),
        )
        .fill(colors.accent);
        if ui.add_sized([88.0, 26.0], primary).clicked() {
            action = if running {
                Action::Stop
            } else {
                Action::RunAll
            };
        }
        if chrome::icon_button(ui, icons::Icon::Refresh, 20.0, colors.muted, colors.hover).clicked()
        {
            action = Action::Refreshed;
        }
        if let Some(label) = state.running_label() {
            ui.label(RichText::new(label).size(11.0).color(colors.muted));
        }
    });
    ui.add_space(4.0);
    let (passed, failed, ignored) = state.counts();
    if !state.results.is_empty() || state.exit_ok.is_some() {
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            let mark = |ui: &mut egui::Ui, text: String, color: eframe::egui::Color32| {
                ui.label(RichText::new(text).size(11.5).color(color));
            };
            if failed > 0 {
                mark(
                    ui,
                    format!("✕ {failed} failed"),
                    eframe::egui::Color32::from_rgb(0xF1, 0x4C, 0x4C),
                );
            }
            if passed > 0 {
                mark(
                    ui,
                    format!("✓ {passed} passed"),
                    eframe::egui::Color32::from_rgb(0x4E, 0xC9, 0x6F),
                );
            }
            if ignored > 0 {
                mark(ui, format!("{ignored} ignored"), colors.muted);
            }
            if state.results.is_empty() && state.exit_ok == Some(false) {
                mark(
                    ui,
                    "runner exited with an error".into(),
                    eframe::egui::Color32::from_rgb(0xF1, 0x4C, 0x4C),
                );
            }
        });
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.add_sized(
            [ui.available_width() - 12.0, 24.0],
            egui::TextEdit::singleline(&mut state.filter).hint_text("Filter tests"),
        );
    });
    ui.add_space(6.0);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if state.suites.is_empty() {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new(
                            "No tests found. Testing looks for #[test], def test_*, it() and \
                             func TestXxx in the workspace.",
                        )
                        .size(12.0)
                        .color(colors.muted),
                    );
                });
                return;
            }
            let filter = state.filter.to_lowercase();
            for (index, suite) in state.suites.iter().enumerate() {
                if !filter.is_empty() && !suite.relative.to_lowercase().contains(&filter) {
                    continue;
                }
                let mut run = None;
                let mut open = None;
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    let status_color = if state.failed.contains(&suite.relative) {
                        Some(eframe::egui::Color32::from_rgb(0xF1, 0x4C, 0x4C))
                    } else if state.passed.contains(&suite.relative) {
                        Some(eframe::egui::Color32::from_rgb(0x4E, 0xC9, 0x6F))
                    } else {
                        None
                    };
                    let (dot, _) =
                        ui.allocate_exact_size(egui::Vec2::splat(12.0), egui::Sense::hover());
                    if let Some(color) = status_color {
                        ui.painter().circle_filled(dot.center(), 4.0, color);
                    } else {
                        ui.painter().circle_stroke(
                            dot.center(),
                            4.0,
                            egui::Stroke::new(1.0_f32, colors.muted),
                        );
                    }
                    let label = ui.add(
                        egui::Label::new(
                            RichText::new(&suite.relative).size(12.5).color(colors.text),
                        )
                        .sense(egui::Sense::click()),
                    );
                    if label.clicked() {
                        open = suite
                            .items
                            .first()
                            .map(|item| (suite.file.clone(), item.line));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(4.0);
                        if chrome::icon_button(
                            ui,
                            icons::Icon::Play,
                            18.0,
                            colors.muted,
                            colors.hover,
                        )
                        .clicked()
                        {
                            run = Some(index);
                        }
                        ui.label(
                            RichText::new(format!(
                                "{} {}",
                                suite.framework.label(),
                                suite.items.len()
                            ))
                            .size(10.5)
                            .color(colors.muted),
                        );
                    });
                });
                if let Some(index) = run {
                    action = Action::RunOne(index);
                }
                if let Some((path, line)) = open {
                    action = Action::Open { path, line };
                }
                // Test names under the file, with their last outcome.
                for item in &suite.items {
                    if !filter.is_empty()
                        && !item.name.to_lowercase().contains(&filter)
                        && !suite.relative.to_lowercase().contains(&filter)
                    {
                        continue;
                    }
                    ui.horizontal(|ui| {
                        ui.add_space(30.0);
                        let outcome = state
                            .results
                            .iter()
                            .find(|(name, _)| name == &item.name)
                            .map(|(_, outcome)| outcome.clone());
                        let (color, text) = match outcome {
                            Some(Outcome::Passed) => (
                                eframe::egui::Color32::from_rgb(0x4E, 0xC9, 0x6F),
                                item.name.clone(),
                            ),
                            Some(Outcome::Failed) => (
                                eframe::egui::Color32::from_rgb(0xF1, 0x4C, 0x4C),
                                item.name.clone(),
                            ),
                            Some(Outcome::Ignored) => (colors.muted, item.name.clone()),
                            None => (colors.muted, item.name.clone()),
                        };
                        if ui
                            .add(
                                egui::Label::new(RichText::new(text).size(12.0).color(color))
                                    .sense(egui::Sense::click()),
                            )
                            .clicked()
                        {
                            action = Action::Open {
                                path: suite.file.clone(),
                                line: item.line,
                            };
                        }
                    });
                }
                ui.add_space(4.0);
            }
        });
    action
}
