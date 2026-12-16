//! The Projects view: the folders in this workspace and the ones opened before.
//!
//! A "project" is a folder plus what can be learned about it without running
//! anything: how many files it has, which language dominates, and the branch in
//! `.git/HEAD`. Several folders at once make a workspace, saved to
//! `ascode.code-workspace`.

use std::path::PathBuf;

use ascode_workspace::projects::{describe, Folder, ProjectInfo, RecentProjects};
use eframe::egui::{self, RichText};

use crate::chrome;
use crate::icons;

pub enum Action {
    None,
    Open(PathBuf),
    AddFolder,
    Remove(usize),
    SaveWorkspace,
    Forget(PathBuf),
    Refresh,
}

pub struct State {
    pub infos: Vec<ProjectInfo>,
    pub recent: RecentProjects,
    loaded_for: Vec<PathBuf>,
}

impl State {
    pub fn new(recent: RecentProjects) -> Self {
        State {
            infos: Vec::new(),
            recent,
            loaded_for: Vec::new(),
        }
    }

    /// Re-measure the folders when the set of them changed.
    pub fn ensure(&mut self, folders: &[Folder]) {
        let paths: Vec<PathBuf> = folders.iter().map(|folder| folder.path.clone()).collect();
        if self.loaded_for == paths && !self.infos.is_empty() {
            return;
        }
        self.refresh(folders);
    }

    pub fn refresh(&mut self, folders: &[Folder]) {
        self.infos = folders
            .iter()
            .map(|folder| describe(&folder.path, 2000))
            .collect();
        self.loaded_for = folders.iter().map(|folder| folder.path.clone()).collect();
    }
}

pub fn view(
    ui: &mut egui::Ui,
    state: &mut State,
    folders: &[Folder],
    colors: &crate::Colors,
) -> Action {
    let mut action = Action::None;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        let primary = egui::Button::new(
            RichText::new("Add Folder")
                .size(12.0)
                .color(eframe::egui::Color32::WHITE),
        )
        .fill(colors.accent);
        if ui.add_sized([94.0, 26.0], primary).clicked() {
            action = Action::AddFolder;
        }
        if ui
            .add_sized([110.0, 26.0], egui::Button::new("Save Workspace"))
            .on_hover_text("Write ascode.code-workspace beside the first folder")
            .clicked()
        {
            action = Action::SaveWorkspace;
        }
        if chrome::icon_button(ui, icons::Icon::Refresh, 20.0, colors.muted, colors.hover).clicked()
        {
            action = Action::Refresh;
        }
    });
    ui.add_space(6.0);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.label(
                    RichText::new(format!("WORKSPACE ({} FOLDERS)", folders.len()))
                        .size(11.0)
                        .color(colors.muted),
                );
            });
            ui.add_space(4.0);
            for (index, folder) in folders.iter().enumerate() {
                let info = state.infos.get(index);
                let mut remove = false;
                let mut open = false;
                egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (rect, _) = ui
                                .allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
                            icons::paint(
                                ui.painter(),
                                rect,
                                icons::Icon::Folder,
                                colors.muted,
                                1.1,
                            );
                            ui.add_space(4.0);
                            let label = ui.add(
                                egui::Label::new(
                                    RichText::new(&folder.name)
                                        .size(13.0)
                                        .color(colors.text)
                                        .strong(),
                                )
                                .sense(egui::Sense::click()),
                            );
                            if label.clicked() {
                                open = true;
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if folders.len() > 1
                                        && chrome::icon_button(
                                            ui,
                                            icons::Icon::Close,
                                            16.0,
                                            colors.muted,
                                            colors.hover,
                                        )
                                        .clicked()
                                    {
                                        remove = true;
                                    }
                                },
                            );
                        });
                        if let Some(info) = info {
                            let mut facts = format!("{} files", info.files);
                            if let Some(language) = &info.language {
                                facts.push_str(&format!(" · mostly {language}"));
                            }
                            if let Some(branch) = &info.branch {
                                facts.push_str(&format!(" · {branch}"));
                            }
                            if !info.has_git {
                                facts.push_str(" · no git");
                            }
                            ui.label(RichText::new(facts).size(11.0).color(colors.muted));
                            ui.label(
                                RichText::new(folder.path.display().to_string())
                                    .size(10.5)
                                    .color(colors.muted),
                            );
                        }
                    });
                if open {
                    action = Action::Open(folder.path.clone());
                }
                if remove {
                    action = Action::Remove(index);
                }
                ui.add_space(2.0);
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.label(RichText::new("RECENT").size(11.0).color(colors.muted));
            });
            ui.add_space(4.0);
            let recent = state.recent.list();
            if recent.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("No projects opened yet.")
                            .size(12.0)
                            .color(colors.muted),
                    );
                });
            }
            for path in recent {
                let mut forget = false;
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string());
                    let label = ui.add(
                        egui::Label::new(RichText::new(name).size(12.5).color(colors.text))
                            .sense(egui::Sense::click()),
                    );
                    if label.clicked() {
                        action = Action::Open(path.clone());
                    }
                    ui.label(
                        RichText::new(path.display().to_string())
                            .size(10.5)
                            .color(colors.muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(4.0);
                        if chrome::icon_button(
                            ui,
                            icons::Icon::Close,
                            16.0,
                            colors.muted,
                            colors.hover,
                        )
                        .clicked()
                        {
                            forget = true;
                        }
                    });
                });
                if forget {
                    action = Action::Forget(path.clone());
                }
            }
            ui.add_space(16.0);
        });
    action
}
