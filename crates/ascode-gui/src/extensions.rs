//! Extensions: what this build can do, and which language servers are installed.
//!
//! AsCode ships its features in the binary instead of loading JavaScript. The
//! one thing that does come from outside is a language server, so this view
//! reports every language, the server it expects, whether that binary is on
//! `PATH`, and lets the command be overridden per language.

use std::collections::BTreeMap;

use eframe::egui::{self, RichText};
use serde_json::{json, Value};

use crate::chrome;
use crate::icons;

pub enum Action {
    None,
    /// Write `lsp.servers` back to settings.
    Save(BTreeMap<String, String>),
    Refresh,
}

pub struct Row {
    pub language: String,
    pub command: String,
    pub args: Vec<String>,
    /// Where the binary was found, if it was.
    pub resolved: Option<std::path::PathBuf>,
    /// Editable command, so a server outside `PATH` can be pointed at.
    pub edit: String,
}

impl Row {
    pub fn installed(&self) -> bool {
        self.resolved.is_some()
    }
}

pub struct InstalledRow {
    pub id: String,
    pub label: String,
    pub version: String,
}

#[derive(Default)]
pub struct State {
    pub rows: Vec<Row>,
    pub installed: Vec<InstalledRow>,
    loaded: bool,
}

impl State {
    pub fn ensure_loaded(&mut self, settings: &ascode_config::Settings) {
        if !self.loaded {
            self.refresh(settings);
        }
    }

    pub fn refresh(&mut self, settings: &ascode_config::Settings) {
        self.rows = crate::lsp::server_specs(settings)
            .into_iter()
            .map(|spec| Row {
                resolved: crate::lsp::resolve_command(&spec.command),
                edit: spec.command.clone(),
                language: spec.language,
                command: spec.command,
                args: spec.args,
            })
            .collect();
        self.installed =
            installed_rows(&ascode_platform::PlatformPaths::resolve().extensions_dir());
        self.loaded = true;
    }

    pub fn edited(&self) -> BTreeMap<String, String> {
        self.rows
            .iter()
            .filter(|row| row.edit.trim() != row.command)
            .map(|row| (row.language.clone(), row.edit.trim().to_string()))
            .collect()
    }
}

/// Turn the edited commands into the `lsp.servers` object, keeping arguments.
pub fn settings_value(
    edited: &BTreeMap<String, String>,
    args: &BTreeMap<String, Vec<String>>,
) -> Value {
    let mut map = serde_json::Map::new();
    for (language, command) in edited {
        let args = args.get(language).cloned().unwrap_or_default();
        map.insert(language.clone(), single_server(command, &args));
    }
    Value::Object(map)
}

pub fn installed_rows(dir: &std::path::Path) -> Vec<InstalledRow> {
    ascode_ext::scan(dir)
        .into_iter()
        .map(|extension| InstalledRow {
            id: extension.manifest.id(),
            label: extension.manifest.label(),
            version: extension.manifest.version,
        })
        .collect()
}

pub fn view(ui: &mut egui::Ui, state: &mut State, colors: &chrome::Colors) -> Action {
    let mut action = Action::None;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(
            RichText::new("LANGUAGE SERVERS")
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
    if !state.installed.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(
                RichText::new("INSTALLED EXTENSIONS")
                    .size(10.5)
                    .color(colors.muted),
            );
        });
        ui.add_space(4.0);
        for row in &state.installed {
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.label(RichText::new(&row.label).size(12.5).color(colors.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!("v{}", row.version))
                            .size(11.0)
                            .color(colors.muted),
                    );
                });
            });
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.label(RichText::new(&row.id).size(10.5).color(colors.muted));
            });
            ui.add_space(4.0);
        }
        ui.add_space(6.0);
    }
    ui.add_space(4.0);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for row in state.rows.iter_mut() {
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    icons::paint(
                        ui.painter(),
                        egui::Rect::from_min_size(
                            ui.cursor().min + egui::Vec2::new(0.0, 4.0),
                            egui::Vec2::splat(13.0),
                        ),
                        icons::Icon::Flask,
                        if row.installed() {
                            colors.accent
                        } else {
                            colors.muted
                        },
                        1.1,
                    );
                    ui.add_space(18.0);
                    ui.label(RichText::new(&row.language).size(12.5).color(colors.text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(if row.installed() {
                                "installed"
                            } else {
                                "not found"
                            })
                            .size(10.5)
                            .color(if row.installed() {
                                colors.accent
                            } else {
                                colors.muted
                            }),
                        );
                    });
                });
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.add_sized(
                        [ui.available_width() - 18.0, 26.0],
                        egui::TextEdit::singleline(&mut row.edit)
                            .hint_text(row.command.clone())
                            .font(egui::FontId::monospace(11.5)),
                    );
                });
                if let Some(path) = &row.resolved {
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(path.display().to_string())
                                .size(10.0)
                                .color(colors.muted),
                        );
                    });
                }
                ui.add_space(4.0);
            }

            let edited = state.edited();
            if !edited.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    if ui.button("Save server commands").clicked() {
                        action = Action::Save(edited.clone());
                    }
                });
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Where servers are looked for")
                            .size(11.5)
                            .color(colors.text),
                    );
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(crate::lsp::searched_places())
                            .size(10.5)
                            .color(colors.muted),
                    );
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(
                            "Drop a server binary in one of those folders, or type its full \
                             path above and save.",
                        )
                        .size(10.5)
                        .color(colors.muted),
                    );
                });
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Built in, no extension needed")
                            .size(11.5)
                            .color(colors.text),
                    );
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(
                            "Syntax highlighting, completion, problems, terminal, git, tests, \
                             projects and the command palette are compiled into the binary.",
                        )
                        .size(10.5)
                        .color(colors.muted),
                    );
                });
            });
        });
    action
}

/// `lsp.servers` value for one language, used by [`Action::Save`] handling.
pub fn single_server(command: &str, args: &[String]) -> Value {
    json!({
        "command": command,
        "args": args,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edited_commands_ignore_unchanged_rows() {
        let state = State {
            rows: vec![
                Row {
                    language: "rust".into(),
                    command: "rust-analyzer".into(),
                    args: Vec::new(),
                    resolved: None,
                    edit: "rust-analyzer".into(),
                },
                Row {
                    language: "python".into(),
                    command: "pylsp".into(),
                    args: Vec::new(),
                    resolved: None,
                    edit: "/opt/py/pylsp".into(),
                },
            ],
            ..State::default()
        };
        let edited = state.edited();
        assert_eq!(edited.len(), 1);
        assert_eq!(
            edited.get("python").map(String::as_str),
            Some("/opt/py/pylsp")
        );
    }

    #[test]
    fn settings_value_keeps_arguments() {
        let mut edited = BTreeMap::new();
        edited.insert("typescript".to_string(), "ts-ls".to_string());
        let mut args = BTreeMap::new();
        args.insert("typescript".to_string(), vec!["--stdio".to_string()]);
        let value = settings_value(&edited, &args);
        assert_eq!(value["typescript"]["command"], "ts-ls");
        assert_eq!(value["typescript"]["args"][0], "--stdio");
    }

    #[test]
    fn single_server_builds_the_entry() {
        let value = single_server("gopls", &[]);
        assert_eq!(value["command"], "gopls");
        assert_eq!(value["args"].as_array().map(Vec::len), Some(0));
    }

    #[test]
    fn installed_rows_read_the_extension_folder() {
        let base = std::env::temp_dir().join(format!("ascode-ext-rows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("acme.demo-1.2.3")).unwrap();
        std::fs::write(
            base.join("acme.demo-1.2.3/package.json"),
            r#"{"name":"demo","publisher":"acme","version":"1.2.3","displayName":"Demo"}"#,
        )
        .unwrap();
        let rows = installed_rows(&base);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "acme.demo");
        assert_eq!(rows[0].label, "Demo");
        assert_eq!(rows[0].version, "1.2.3");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn installed_rows_is_empty_without_a_folder() {
        let missing = std::env::temp_dir().join("ascode-ext-missing-dir");
        assert!(installed_rows(&missing).is_empty());
    }
}
