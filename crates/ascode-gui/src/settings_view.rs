//! The settings tab: common options as controls, everything else as JSON.
//!
//! The JSON pane is the source of truth: `Apply` re-parses it, writes the file
//! and hands the result back so the workbench reloads themes and fonts live.

use ascode_config::Settings;
use ascode_keymap::Keymap;
use eframe::egui::{self, Color32, RichText};

use crate::chrome;
use crate::icons;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Common,
    Json,
    Shortcuts,
}

pub struct State {
    pub page: Page,
    pub json: String,
    pub error: Option<String>,
    pub dirty: bool,
    /// The text as it was last applied, to detect unsaved edits.
    baseline: String,
}

impl State {
    pub fn new(settings: &Settings) -> Self {
        let json = settings.to_pretty_string();
        State {
            page: Page::Common,
            json: json.clone(),
            error: None,
            dirty: false,
            baseline: json,
        }
    }

    pub fn reset_to(&mut self, settings: &Settings) {
        self.json = settings.to_pretty_string();
        self.baseline = self.json.clone();
        self.dirty = false;
        self.error = None;
    }
}

pub enum Action {
    None,
    /// Save these settings and reload the workbench.
    Applied(Settings),
    Close,
}

pub fn view(
    ui: &mut egui::Ui,
    state: &mut State,
    current: &Settings,
    keymap: &Keymap,
    colors: &crate::Colors,
) -> Action {
    let mut action = Action::None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let width = ui.available_width().min(820.0);
            ui.horizontal(|ui| {
                ui.add_space(((ui.available_width() - width) * 0.5).max(14.0));
                ui.vertical(|ui| {
                    ui.set_max_width(width);
                    ui.add_space(18.0);
                    ui.horizontal(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(22.0), egui::Sense::hover());
                        icons::paint(
                            ui.painter(),
                            rect,
                            icons::Icon::Settings,
                            colors.accent,
                            1.2,
                        );
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("Settings")
                                .size(24.0)
                                .color(colors.text)
                                .strong(),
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
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        for (page, label) in [
                            (Page::Common, "Common"),
                            (Page::Json, "settings.json"),
                            (Page::Shortcuts, "Keybindings"),
                        ] {
                            if ui.selectable_label(state.page == page, label).clicked() {
                                state.page = page;
                            }
                        }
                    });
                    ui.separator();
                    ui.add_space(8.0);
                    match state.page {
                        Page::Common => common_page(ui, state, current, colors, &mut action),
                        Page::Json => json_page(ui, state, colors, &mut action),
                        Page::Shortcuts => shortcuts_page(ui, keymap, colors),
                    }
                    ui.add_space(24.0);
                });
            });
        });
    action
}

/// Write one dotted key and apply immediately, so a theme click is visible
/// without hunting for a save button.
fn set_and_apply(
    state: &mut State,
    current: &Settings,
    action: &mut Action,
    key: &str,
    value: serde_json::Value,
) {
    let mut next = current.clone();
    next.set(key, value);
    state.json = next.to_pretty_string();
    *action = Action::Applied(next);
}

fn common_page(
    ui: &mut egui::Ui,
    state: &mut State,
    current: &Settings,
    colors: &crate::Colors,
    action: &mut Action,
) {
    ui.label(
        RichText::new("Appearance")
            .size(13.0)
            .color(colors.text)
            .strong(),
    );
    ui.add_space(6.0);
    ui.label(RichText::new("Theme").size(12.0).color(colors.muted));
    let mut theme_row = Vec::new();
    for theme in ascode_syntax::Theme::all() {
        let selected = theme.name == current.theme_name();
        if ui.selectable_label(selected, &theme.name).clicked() {
            theme_row.push(theme.name.clone());
        }
    }
    if let Some(name) = theme_row.into_iter().next() {
        set_and_apply(state, current, action, "workbench.colorTheme", name.into());
    }
    ui.add_space(10.0);
    ui.label(
        RichText::new("Editor")
            .size(13.0)
            .color(colors.text)
            .strong(),
    );
    ui.add_space(6.0);
    let mut font_size = current.get_i64("editor.fontSize").unwrap_or(14);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Font size").size(12.0).color(colors.muted));
        if ui
            .add(egui::Slider::new(&mut font_size, 10..=26).suffix(" px"))
            .changed()
        {
            set_and_apply(state, current, action, "editor.fontSize", font_size.into());
        }
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("Tab size").size(12.0).color(colors.muted));
        for size in [2i64, 4, 8] {
            if ui
                .selectable_label(current.tab_size() as i64 == size, size.to_string())
                .clicked()
            {
                set_and_apply(state, current, action, "editor.tabSize", size.into());
            }
        }
    });
    let mut wrap = current.get_bool("editor.wordWrap").unwrap_or(false);
    if ui.checkbox(&mut wrap, "Wrap long lines").changed() {
        set_and_apply(state, current, action, "editor.wordWrap", wrap.into());
    }
    let mut insert_spaces = current.insert_spaces();
    if ui
        .checkbox(&mut insert_spaces, "Insert spaces instead of tabs")
        .changed()
    {
        set_and_apply(
            state,
            current,
            action,
            "editor.insertSpaces",
            insert_spaces.into(),
        );
    }
    ui.add_space(10.0);
    ui.label(
        RichText::new("Startup")
            .size(13.0)
            .color(colors.text)
            .strong(),
    );
    ui.add_space(6.0);
    let mut welcome = current.get_bool("workbench.startupEditor").unwrap_or(true);
    if ui
        .checkbox(&mut welcome, "Show the welcome page on startup")
        .changed()
    {
        set_and_apply(
            state,
            current,
            action,
            "workbench.startupEditor",
            welcome.into(),
        );
    }
    ui.add_space(10.0);
    ui.label(
        RichText::new("Source control")
            .size(13.0)
            .color(colors.text)
            .strong(),
    );
    ui.add_space(6.0);
    let configured = current.get_str("github.clientId").filter(|v| !v.is_empty());
    ui.label(
        RichText::new(format!(
            "GitHub OAuth client id: {}",
            match (configured, ascode_auth::client_id(None)) {
                (Some(id), _) => id.to_string(),
                (None, Some(id)) => format!(
                    "{} (built in; set github.clientId to override)",
                    short_client_id(&id)
                ),
                (None, None) => "not set".to_string(),
            }
        ))
        .size(12.0)
        .color(colors.muted),
    );
    let mut client_id = current.get_str("github.clientId").unwrap_or("").to_string();
    ui.horizontal(|ui| {
        let response = ui.add_sized(
            [ui.available_width() - 60.0, 24.0],
            egui::TextEdit::singleline(&mut client_id).hint_text("Iv1.…"),
        );
        if response.lost_focus() && client_id != current.get_str("github.clientId").unwrap_or("") {
            set_and_apply(
                state,
                current,
                action,
                "github.clientId",
                serde_json::Value::String(client_id.clone()),
            );
        }
    });
    ui.label(
        RichText::new(format!(
            "Callback URL for that app: {}",
            ascode_auth::redirect_url()
        ))
        .size(11.5)
        .color(colors.muted),
    );
    ui.add_space(10.0);
    ui.label(
        RichText::new("Discord presence")
            .size(13.0)
            .color(colors.text)
            .strong(),
    );
    ui.add_space(6.0);
    let mut enabled = current.get_bool("discord.enabled").unwrap_or(true);
    if ui
        .checkbox(&mut enabled, "Share the active file on Discord")
        .changed()
    {
        set_and_apply(state, current, action, "discord.enabled", enabled.into());
    }
    let mut snippet = current.get_bool("discord.showCodeSnippet").unwrap_or(false);
    if ui
        .checkbox(&mut snippet, "Include the current line of code")
        .changed()
    {
        set_and_apply(
            state,
            current,
            action,
            "discord.showCodeSnippet",
            snippet.into(),
        );
    }
    ui.label(
        RichText::new(
            "Off by default: the file name, line count and cursor are shared, the code is not.",
        )
        .size(11.5)
        .color(colors.muted),
    );
    let mut app_id = current
        .get_str("discord.applicationId")
        .unwrap_or("")
        .to_string();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Application id")
                .size(12.0)
                .color(colors.muted),
        );
        let response = ui.add_sized(
            [ui.available_width() - 8.0, 24.0],
            egui::TextEdit::singleline(&mut app_id).hint_text("123456789012345678"),
        );
        if response.lost_focus() && app_id != current.get_str("discord.applicationId").unwrap_or("")
        {
            set_and_apply(
                state,
                current,
                action,
                "discord.applicationId",
                serde_json::Value::String(app_id.clone()),
            );
        }
    });
    ui.label(
        RichText::new(
            "Create an application in the Discord Developer Portal and upload the art from crates/ascode-presence/assets. The status bar shows the connection; click it to pause.",
        )
        .size(11.5)
        .color(colors.muted),
    );
    ui.add_space(10.0);
    ui.label(
        RichText::new("The file on disk is plain JSONC and can be committed with a project.")
            .size(11.5)
            .color(colors.muted),
    );
}

fn json_page(ui: &mut egui::Ui, state: &mut State, colors: &crate::Colors, action: &mut Action) {
    ui.horizontal(|ui| {
        let apply =
            egui::Button::new(RichText::new("Apply").color(Color32::WHITE)).fill(colors.accent);
        if ui.add_sized([80.0, 26.0], apply).clicked() {
            match Settings::from_str(&state.json) {
                Ok(settings) => {
                    state.baseline = state.json.clone();
                    state.dirty = false;
                    state.error = None;
                    *action = Action::Applied(settings);
                }
                Err(error) => state.error = Some(error.to_string()),
            }
        }
        if ui
            .add_sized([110.0, 26.0], egui::Button::new("Revert"))
            .clicked()
        {
            state.json = state.baseline.clone();
            state.dirty = false;
            state.error = None;
        }
        if state.dirty {
            ui.label(RichText::new("unsaved").size(11.0).color(colors.muted));
        }
    });
    if let Some(error) = &state.error {
        ui.add_space(6.0);
        ui.label(
            RichText::new(error)
                .size(12.0)
                .color(Color32::from_rgb(0xF1, 0x4C, 0x4C)),
        );
    }
    ui.add_space(6.0);
    let response = ui.add(
        egui::TextEdit::multiline(&mut state.json)
            .font(egui::FontId::monospace(12.5))
            .desired_width(f32::INFINITY)
            .desired_rows(24)
            .code_editor(),
    );
    if response.changed() {
        state.dirty = state.json != state.baseline;
    }
}

fn shortcuts_page(ui: &mut egui::Ui, keymap: &Keymap, colors: &crate::Colors) {
    ui.label(
        RichText::new(format!(
            "{} bindings, defaults plus anything in keybindings.json.",
            keymap.bindings().len()
        ))
        .size(12.0)
        .color(colors.muted),
    );
    ui.add_space(6.0);
    egui::Grid::new("shortcut-grid")
        .num_columns(2)
        .spacing([18.0, 6.0])
        .striped(true)
        .show(ui, |ui| {
            for binding in keymap.bindings() {
                let chords = binding
                    .chords
                    .iter()
                    .map(|chord| chord.display())
                    .collect::<Vec<_>>()
                    .join(" ");
                ui.label(
                    RichText::new(chords)
                        .monospace()
                        .size(12.0)
                        .color(colors.text),
                );
                ui.label(
                    RichText::new(&binding.command)
                        .size(12.0)
                        .color(colors.muted),
                );
                ui.end_row();
            }
        });
}

/// `Iv1abc…xyz`: enough to tell two client ids apart on one line.
fn short_client_id(id: &str) -> String {
    if id.len() <= 14 {
        return id.to_string();
    }
    format!("{}…{}", &id[..10], &id[id.len() - 4..])
}
