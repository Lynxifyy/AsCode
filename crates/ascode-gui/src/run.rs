//! Run and Debug: launch what the workspace itself declares.
//!
//! There is no debug adapter protocol here. What a workspace can be run with is
//! already written down in its own files — `Cargo.toml`, `package.json`,
//! `go.mod`, `pyproject.toml` — so the view reads those and offers the
//! commands, then streams the process output into the panel.

use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::Instant;

use eframe::egui::{self, RichText};

use crate::chrome;
use crate::icons;

pub enum Action {
    None,
    Start(usize),
    Stop,
    Refresh,
}

/// Where a configuration came from, so the row can explain itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Cargo,
    Npm,
    Go,
    Python,
    Settings,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Cargo => "Cargo.toml",
            Source::Npm => "package.json",
            Source::Go => "go.mod",
            Source::Python => "Python module",
            Source::Settings => "run.configurations",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Configuration {
    pub label: String,
    pub command: String,
    pub args: Vec<String>,
    pub source: Source,
}

impl Configuration {
    fn new(label: impl Into<String>, command: &str, args: &[&str], source: Source) -> Self {
        Configuration {
            label: label.into(),
            command: command.to_string(),
            args: args.iter().map(|arg| (*arg).to_string()).collect(),
            source,
        }
    }

    pub fn command_line(&self) -> String {
        let mut line = self.command.clone();
        for arg in &self.args {
            line.push(' ');
            line.push_str(arg);
        }
        line
    }
}

pub struct Running {
    pub label: String,
    child: Child,
    lines: Receiver<String>,
    pub started: Instant,
    pub exit: Option<Option<i32>>,
}

#[derive(Default)]
pub struct State {
    pub configs: Vec<Configuration>,
    pub running: Option<Running>,
    pub selected: usize,
    loaded: bool,
}

impl State {
    pub fn ensure_loaded(&mut self, root: &Path, settings: &ascode_config::Settings) {
        if !self.loaded {
            self.refresh(root, settings);
        }
    }

    pub fn refresh(&mut self, root: &Path, settings: &ascode_config::Settings) {
        self.configs = detect(root);
        self.configs.extend(settings_configs(settings));
        self.loaded = true;
        if self.selected >= self.configs.len() {
            self.selected = 0;
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// Start a configuration, replacing whatever is already running.
    pub fn start(&mut self, root: &Path, index: usize) -> Result<(), String> {
        let Some(config) = self.configs.get(index).cloned() else {
            return Err("No configuration selected".to_string());
        };
        self.stop();
        let mut child = Command::new(&config.command)
            .args(&config.args)
            .current_dir(root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("{} failed to start: {error}", config.command))?;
        let (sender, lines) = channel();
        for stream in [
            child
                .stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
            child
                .stderr
                .take()
                .map(|s| Box::new(s) as Box<dyn Read + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let sender = sender.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    if sender.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        self.running = Some(Running {
            label: config.label.clone(),
            child,
            lines,
            started: Instant::now(),
            exit: None,
        });
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(mut running) = self.running.take() {
            let _ = running.child.kill();
            let _ = running.child.wait();
        }
    }

    /// Append whatever the process wrote since the last frame.
    pub fn poll(&mut self, output: &mut Vec<String>) {
        let Some(running) = self.running.as_mut() else {
            return;
        };
        loop {
            match running.lines.try_recv() {
                Ok(line) => output.push(line),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        if output.len() > 500 {
            output.drain(0..output.len() - 500);
        }
        if running.exit.is_none() {
            if let Ok(Some(status)) = running.child.try_wait() {
                running.exit = Some(status.code());
                output.push(format!(
                    "{} exited with {}",
                    running.label,
                    match status.code() {
                        Some(code) => format!("code {code}"),
                        None => "a signal".to_string(),
                    }
                ));
            }
        }
    }
}

/// Configurations declared by the workspace, in the order they are offered.
pub fn detect(root: &Path) -> Vec<Configuration> {
    let mut configs = Vec::new();
    configs.extend(cargo_configs(root));
    configs.extend(npm_configs(root));
    configs.extend(go_configs(root));
    configs.extend(python_configs(root));
    configs
}

fn cargo_configs(root: &Path) -> Vec<Configuration> {
    let manifest = root.join("Cargo.toml");
    let Ok(text) = std::fs::read_to_string(&manifest) else {
        return Vec::new();
    };
    let mut configs = vec![Configuration::new(
        "cargo run",
        "cargo",
        &["run"],
        Source::Cargo,
    )];
    for name in toml_array_values(&text, "bin", "name") {
        configs.push(Configuration::new(
            format!("cargo run --bin {name}"),
            "cargo",
            &["run", "--bin", &name],
            Source::Cargo,
        ));
    }
    configs
}

fn npm_configs(root: &Path) -> Vec<Configuration> {
    let manifest = root.join("package.json");
    let Ok(text) = std::fs::read_to_string(&manifest) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let Some(scripts) = value.get("scripts").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut names: Vec<&String> = scripts.keys().collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            Configuration::new(
                format!("npm run {name}"),
                "npm",
                &["run", name],
                Source::Npm,
            )
        })
        .collect()
}

fn go_configs(root: &Path) -> Vec<Configuration> {
    if root.join("go.mod").is_file() {
        vec![Configuration::new(
            "go run .",
            "go",
            &["run", "."],
            Source::Go,
        )]
    } else {
        Vec::new()
    }
}

fn python_configs(root: &Path) -> Vec<Configuration> {
    let mut configs = Vec::new();
    if root.join("__main__.py").is_file() {
        configs.push(Configuration::new(
            "python -m .",
            "python3",
            &["-m", "."],
            Source::Python,
        ));
    }
    if root.join("manage.py").is_file() {
        configs.push(Configuration::new(
            "python manage.py runserver",
            "python3",
            &["manage.py", "runserver"],
            Source::Python,
        ));
    }
    configs
}

/// Entries from `run.configurations`, so a workspace can add its own commands.
fn settings_configs(settings: &ascode_config::Settings) -> Vec<Configuration> {
    let Some(list) = settings.get("run.configurations") else {
        return Vec::new();
    };
    let Some(entries) = list.as_array() else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let command = entry.get("command")?.as_str()?.trim().to_string();
            if command.is_empty() {
                return None;
            }
            let args: Vec<String> = entry
                .get("args")
                .and_then(|args| args.as_array())
                .map(|args| {
                    args.iter()
                        .filter_map(|arg| arg.as_str())
                        .map(|arg| arg.to_string())
                        .collect()
                })
                .unwrap_or_default();
            let label = entry
                .get("label")
                .and_then(|label| label.as_str())
                .map(|label| label.to_string())
                .unwrap_or_else(|| {
                    let mut line = command.clone();
                    for arg in &args {
                        line.push(' ');
                        line.push_str(arg);
                    }
                    line
                });
            Some(Configuration {
                label,
                command,
                args,
                source: Source::Settings,
            })
        })
        .collect()
}

/// `[[bin]]` blocks with a `name = "..."` line, in file order.
fn toml_array_values(text: &str, table: &str, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("[[") {
            inside = trimmed.trim_start_matches("[[").starts_with(table);
            continue;
        }
        if trimmed.starts_with('[') {
            inside = false;
            continue;
        }
        if !inside {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix(key) {
            if let Some(value) = rest.trim_start().strip_prefix('=') {
                let value = value.trim().trim_matches('"').trim_matches('\'');
                if !value.is_empty() {
                    out.push(value.to_string());
                }
            }
        }
    }
    out
}

pub fn view(ui: &mut egui::Ui, state: &mut State, root: &Path, colors: &chrome::Colors) -> Action {
    let mut action = Action::None;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(
            RichText::new("RUN AND DEBUG")
                .size(10.5)
                .color(colors.muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(6.0);
            if chrome::icon_button(ui, icons::Icon::Refresh, 18.0, colors.muted, colors.hover)
                .clicked()
            {
                action = Action::Refresh;
            }
        });
    });
    ui.add_space(4.0);

    if state.configs.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Nothing to run yet")
                        .size(12.0)
                        .color(colors.text),
                );
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!(
                        "Add a Cargo.toml, package.json, go.mod or manage.py to {}.",
                        root.display()
                    ))
                    .size(11.0)
                    .color(colors.muted),
                );
            });
        });
        return action;
    }

    let running_index = state.running.as_ref().and_then(|running| {
        state
            .configs
            .iter()
            .position(|config| config.label == running.label)
    });

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (index, config) in state.configs.iter().enumerate() {
                let running = running_index == Some(index);
                let response = ui
                    .horizontal(|ui| {
                        ui.add_space(8.0);
                        let (rect, response) = ui.allocate_exact_size(
                            egui::Vec2::new(ui.available_width() - 8.0, 42.0),
                            egui::Sense::click(),
                        );
                        if response.hovered() {
                            ui.painter().rect_filled(rect, 4.0, colors.hover);
                        }
                        if index == state.selected {
                            ui.painter().rect_filled(
                                egui::Rect::from_min_size(
                                    egui::Pos2::new(rect.left(), rect.top() + 6.0),
                                    egui::Vec2::new(2.0, rect.height() - 12.0),
                                ),
                                0.0,
                                colors.accent,
                            );
                        }
                        icons::paint(
                            ui.painter(),
                            egui::Rect::from_min_size(
                                rect.min + egui::Vec2::new(8.0, 13.0),
                                egui::Vec2::splat(14.0),
                            ),
                            if running {
                                icons::Icon::Stop
                            } else {
                                icons::Icon::Play
                            },
                            if running { colors.accent } else { colors.text },
                            1.2,
                        );
                        ui.painter().text(
                            rect.min + egui::Vec2::new(30.0, 10.0),
                            egui::Align2::LEFT_TOP,
                            &config.label,
                            egui::FontId::proportional(12.5),
                            colors.text,
                        );
                        ui.painter().text(
                            rect.min + egui::Vec2::new(30.0, 25.0),
                            egui::Align2::LEFT_TOP,
                            format!("{} · {}", config.command_line(), config.source.label()),
                            egui::FontId::proportional(10.5),
                            colors.muted,
                        );
                        response
                    })
                    .inner;
                if response.clicked() {
                    state.selected = index;
                    action = if running {
                        Action::Stop
                    } else {
                        Action::Start(index)
                    };
                }
            }

            if let Some(running) = state.running.as_ref() {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    let elapsed = running.started.elapsed().as_secs();
                    let status = match running.exit {
                        Some(Some(code)) => format!("exited with code {code}"),
                        Some(None) => "stopped by a signal".to_string(),
                        None => format!("running for {elapsed}s"),
                    };
                    ui.label(
                        RichText::new(format!("{}: {status}", running.label))
                            .size(11.5)
                            .color(if running.exit.is_some() {
                                colors.muted
                            } else {
                                colors.accent
                            }),
                    );
                });
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    if ui.button("Show output").clicked() {
                        action = Action::Refresh;
                    }
                    if ui.button("Stop").clicked() {
                        action = Action::Stop;
                    }
                });
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Extra configurations can be added under run.configurations.")
                        .size(10.5)
                        .color(colors.muted),
                );
            });
        });
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ascode-run-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn cargo_bins_become_configurations() {
        let dir = temp_dir("cargo");
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"demo\"\n\n[[bin]]\nname = \"server\"\npath = \"src/main.rs\"\n\n[[bin]]\nname = \"tool\"\n",
        )
        .expect("manifest");
        let configs = detect(&dir);
        let labels: Vec<&str> = configs.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "cargo run",
                "cargo run --bin server",
                "cargo run --bin tool"
            ]
        );
        assert!(configs.iter().all(|c| c.source == Source::Cargo));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn npm_scripts_are_listed_in_order() {
        let dir = temp_dir("npm");
        std::fs::write(
            dir.join("package.json"),
            r#"{"scripts": {"test": "jest", "dev": "vite"}}"#,
        )
        .expect("manifest");
        let configs = detect(&dir);
        let labels: Vec<&str> = configs.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["npm run dev", "npm run test"]);
        assert_eq!(configs[0].command_line(), "npm run dev");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn python_entry_points_are_detected() {
        let dir = temp_dir("python");
        std::fs::write(dir.join("manage.py"), "").expect("manage.py");
        let configs = detect(&dir);
        assert_eq!(configs.len(), 1);
        assert_eq!(configs[0].args, ["manage.py", "runserver"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_configurations_are_appended() {
        let dir = temp_dir("settings");
        let mut settings = ascode_config::Settings::default();
        settings.set(
            "run.configurations",
            serde_json::json!([
                {"label": "Serve", "command": "python3", "args": ["-m", "http.server"]},
                {"command": "   "},
                {"command": "node", "args": ["index.js"]}
            ]),
        );
        let mut state = State::default();
        state.refresh(&dir, &settings);
        assert_eq!(state.configs.len(), 2);
        assert_eq!(state.configs[0].label, "Serve");
        assert_eq!(state.configs[0].source, Source::Settings);
        assert_eq!(state.configs[1].label, "node index.js");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_folder_offers_nothing() {
        let dir = temp_dir("empty");
        assert!(detect(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
