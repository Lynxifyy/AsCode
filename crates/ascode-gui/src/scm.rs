//! The Source Control view: a working git client over `ascode-scm`.
//!
//! State lives here and the view returns actions instead of touching git, so
//! every mutation happens in one place in `EditorApp::apply_scm_action`.

use std::path::Path;

use ascode_scm::{Branch, ChangeKind, Commit, Diff, FileChange, Repo, Stash, Status};
use eframe::egui;

use crate::chrome::Colors;

#[derive(Debug, Clone)]
pub enum Action {
    Stage(Vec<String>),
    Unstage(Vec<String>),
    Discard {
        tracked: Vec<String>,
        untracked: Vec<String>,
    },
    Commit,
    Checkout(String),
    CreateBranch(String),
    Stash,
    StashPop(usize),
    ShowDiff {
        path: String,
        staged: bool,
    },
    ShowCommit(String),
    OpenFile(String),
    Push,
    Pull,
    Refresh,
    /// Create `.git` in the workspace root.
    Init,
}

/// A read-only diff shown in the editor area.
pub struct DiffTab {
    pub title: String,
    pub subtitle: String,
    pub diff: Diff,
}

/// A discard waiting for the user to confirm it.
pub struct PendingDiscard {
    pub tracked: Vec<String>,
    pub untracked: Vec<String>,
    pub label: String,
}

pub struct ScmState {
    pub repo: Option<Repo>,
    pub status: Status,
    pub branches: Vec<Branch>,
    pub log: Vec<Commit>,
    pub stashes: Vec<Stash>,
    pub message: String,
    pub amend: bool,
    pub error: Option<String>,
    pub new_branch: Option<String>,
    pub confirm_discard: Option<PendingDiscard>,
    /// True once a GitHub account is connected, which enables push and pull.
    pub signed_in: bool,
    last_refresh: Option<std::time::Instant>,
}

impl ScmState {
    pub fn new(root: &Path) -> Self {
        Self::from_repo(root, Repo::discover(root))
    }

    pub fn from_repo(_root: &Path, repo: Option<Repo>) -> Self {
        let mut state = ScmState {
            repo,
            status: Status::default(),
            branches: Vec::new(),
            log: Vec::new(),
            stashes: Vec::new(),
            message: String::new(),
            amend: false,
            error: None,
            new_branch: None,
            confirm_discard: None,
            signed_in: false,
            last_refresh: None,
        };
        state.refresh();
        state
    }

    /// Re-read status, branches, log and stashes. Cheap enough for a click and
    /// cheap enough to repeat after every mutation, which is when it matters.
    pub fn refresh(&mut self) {
        let Some(repo) = self.repo.as_ref() else {
            return;
        };
        let result = (|| -> Result<(), ascode_scm::GitError> {
            self.status = repo.status()?;
            self.branches = repo.branches()?;
            self.log = repo.log(25)?;
            self.stashes = repo.stash_list()?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.error = None;
                self.last_refresh = Some(std::time::Instant::now());
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    pub fn refresh_if_stale(&mut self, max_age: std::time::Duration) {
        let stale = match self.last_refresh {
            Some(when) => when.elapsed() > max_age,
            None => true,
        };
        if stale {
            self.refresh();
        }
    }

    pub fn current_branch(&self) -> String {
        self.status
            .branch
            .clone()
            .unwrap_or_else(|| "detached".to_string())
    }

    pub fn change_count(&self) -> usize {
        self.status.total()
    }
}

fn kind_color(kind: ChangeKind, colors: &Colors) -> egui::Color32 {
    match kind {
        ChangeKind::Added | ChangeKind::Untracked => egui::Color32::from_rgb(0x73, 0xC9, 0x91),
        ChangeKind::Modified => egui::Color32::from_rgb(0xE2, 0xC0, 0x8D),
        ChangeKind::Deleted => egui::Color32::from_rgb(0xF1, 0x4C, 0x4C),
        ChangeKind::Renamed | ChangeKind::Copied => egui::Color32::from_rgb(0x56, 0xB6, 0xC2),
        ChangeKind::Conflicted => egui::Color32::from_rgb(0xE5, 0x67, 0x6F),
        ChangeKind::TypeChanged => colors.link,
    }
}

fn section(ui: &mut egui::Ui, colors: &Colors, title: &str, count: usize) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(
            egui::RichText::new(format!("{title} ({count})"))
                .size(11.0)
                .color(colors.muted),
        );
    });
    ui.add_space(2.0);
}

/// One file row: status letter, name, and hover-revealed buttons.
fn change_row(
    ui: &mut egui::Ui,
    colors: &Colors,
    change: &FileChange,
    trailing: &[(&'static str, &'static str)],
) -> Option<&'static str> {
    let mut clicked = None;
    let height = 22.0;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, colors.hover);
    }
    let letter = change.kind.letter().to_string();
    ui.painter().text(
        egui::Pos2::new(rect.left() + 12.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        letter,
        egui::FontId::monospace(12.0),
        kind_color(change.kind, colors),
    );
    let (dir, name) = match change.path.rsplit_once('/') {
        Some((dir, name)) => (Some(dir), name),
        None => (None, change.path.as_str()),
    };
    let name_galley = ui.painter().layout_no_wrap(
        name.to_string(),
        egui::FontId::proportional(13.0),
        colors.text,
    );
    let name_width = name_galley.size().x;
    ui.painter().galley(
        egui::Pos2::new(
            rect.left() + 32.0,
            rect.center().y - name_galley.size().y / 2.0,
        ),
        name_galley,
        colors.text,
    );
    if let Some(dir) = dir {
        let dir_galley = ui.painter().layout_no_wrap(
            format!("  {dir}/"),
            egui::FontId::proportional(11.0),
            colors.muted,
        );
        let x = rect.left() + 36.0 + name_width;
        if x + dir_galley.size().x < rect.right() - 58.0 {
            ui.painter().galley(
                egui::Pos2::new(x, rect.center().y - dir_galley.size().y / 2.0),
                dir_galley,
                colors.muted,
            );
        }
    }
    let mut offset = 0.0;
    // Phones have no hover, so the row buttons are painted (and tappable) all
    // the time there; on desktop they stay out of the way until needed.
    let always_visible = cfg!(target_os = "android");
    for (id, glyph) in trailing {
        let button = egui::Rect::from_center_size(
            egui::Pos2::new(rect.right() - 14.0 - offset, rect.center().y),
            egui::Vec2::splat(if always_visible { 22.0 } else { 18.0 }),
        );
        let hit = ui.interact(
            button,
            egui::Id::new((id, &change.path)),
            egui::Sense::click(),
        );
        let show = always_visible || response.hovered() || hit.hovered();
        if show {
            ui.painter().rect_filled(button, 3.0, colors.active);
            ui.painter().text(
                button.center(),
                egui::Align2::CENTER_CENTER,
                *glyph,
                egui::FontId::proportional(13.0),
                colors.text,
            );
        }
        if hit.clicked() {
            clicked = Some(*id);
        }
        offset += if always_visible { 26.0 } else { 22.0 };
    }
    if clicked.is_none() && response.clicked() {
        clicked = Some("open");
    }
    clicked
}

/// Draw the whole view. Returns the action the user asked for, if any.
pub fn view(ui: &mut egui::Ui, state: &mut ScmState, colors: &Colors) -> Option<Action> {
    let mut action = None;
    if state.repo.is_none() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new("No git repository")
                    .size(13.0)
                    .color(colors.text),
            );
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "Sources, diffs and history work best inside a repository.",
                )
                .size(11.0)
                .color(colors.muted),
            );
            ui.add_space(10.0);
            if ui.button("Initialize Repository").clicked() {
                action = Some(Action::Init);
            }
        });
        return action;
    }

    // Branch bar.
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        let branch = state.current_branch();
        let label = if state.status.ahead > 0 || state.status.behind > 0 {
            format!("{branch}  ↑{} ↓{}", state.status.ahead, state.status.behind)
        } else {
            branch.clone()
        };
        egui::ComboBox::from_id_salt("scm-branch")
            .selected_text(egui::RichText::new(label).size(12.0))
            .width(190.0)
            .show_ui(ui, |ui| {
                let mut names: Vec<String> =
                    state.branches.iter().map(|b| b.name.clone()).collect();
                names.sort();
                for name in names {
                    if ui.selectable_label(name == branch, name.as_str()).clicked() {
                        action = Some(Action::Checkout(name.clone()));
                    }
                }
                ui.separator();
                if ui.button("New branch…").clicked() {
                    state.new_branch = Some(String::new());
                }
            });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(8.0);
            if ui
                .small_button("⟳")
                .on_hover_text("Refresh (Ctrl+R)")
                .clicked()
            {
                action = Some(Action::Refresh);
            }
        });
    });
    if let Some(name) = state.new_branch.as_mut() {
        let mut create = false;
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.add(
                egui::TextEdit::singleline(name)
                    .hint_text("branch name")
                    .desired_width(150.0),
            );
            create = ui.button("Create").clicked();
        });
        if create && !name.trim().is_empty() {
            action = Some(Action::CreateBranch(name.trim().to_string()));
        }
    }

    // Commit box.
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.allocate_ui(egui::vec2(ui.available_width() - 10.0, 58.0), |ui| {
            let response = ui.add_sized(
                egui::vec2(ui.available_width(), 52.0),
                egui::TextEdit::multiline(&mut state.message)
                    .hint_text("Commit message (Ctrl+Enter)")
                    .font(egui::FontId::proportional(12.0)),
            );
            let commit = response.has_focus()
                && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter));
            if commit {
                action = Some(Action::Commit);
            }
        });
    });
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        let enabled = !state.message.trim().is_empty() && !state.status.staged.is_empty();
        // Full-width on a phone: the commit button is the primary action here,
        // and a row of four labels does not fit at 400 px.
        let width = ui.available_width() - 10.0;
        if ui
            .add_enabled_ui(enabled, |ui| {
                ui.add_sized([width, 32.0], egui::Button::new("✓ Commit"))
                    .on_disabled_hover_text("Stage something and write a message first")
            })
            .inner
            .clicked()
        {
            action = Some(Action::Commit);
        }
    });
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut state.amend, "Amend");
            // Stashing and sync go through the git binary, which Android does
            // not ship; status, staging and commits work either way.
            let binary = ascode_scm::has_git_binary();
            if ui
                .add_enabled(binary, egui::Button::new("Stash").small())
                .on_hover_text(if binary {
                    "Stash all changes"
                } else {
                    "Stashing needs a git binary, which this platform does not have"
                })
                .clicked()
            {
                action = Some(Action::Stash);
            }
            let signed_in = state.signed_in;
            if ui
                .add_enabled(signed_in && binary, egui::Button::new("⬆ Push").small())
                .on_hover_text(if !signed_in {
                    "Sign in to GitHub from the Accounts menu to push"
                } else if binary {
                    "Push the current branch with your GitHub token"
                } else {
                    "Pushing needs a git binary, which this platform does not have"
                })
                .clicked()
            {
                action = Some(Action::Push);
            }
            if ui
                .add_enabled(signed_in && binary, egui::Button::new("⬇ Pull").small())
                .on_hover_text(if !signed_in {
                    "Sign in to GitHub from the Accounts menu to pull"
                } else if binary {
                    "Fast-forward from the upstream"
                } else {
                    "Pulling needs a git binary, which this platform does not have"
                })
                .clicked()
            {
                action = Some(Action::Pull);
            }
        });
    });

    if let Some(pending) = state.confirm_discard.as_ref() {
        let mut decide = None;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(format!("Discard changes in {}?", pending.label))
                    .size(12.0)
                    .color(colors.text),
            );
        });
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            if ui
                .button(egui::RichText::new("Discard").color(colors.text))
                .clicked()
            {
                decide = Some(true);
            }
            if ui.button("Cancel").clicked() {
                decide = Some(false);
            }
        });
        if let Some(true) = decide {
            action = Some(Action::Discard {
                tracked: pending.tracked.clone(),
                untracked: pending.untracked.clone(),
            });
        }
        if decide.is_some() {
            state.confirm_discard = None;
        }
    }

    if let Some(error) = &state.error {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(error)
                    .size(11.0)
                    .color(egui::Color32::from_rgb(0xF1, 0x4C, 0x4C)),
            );
        });
    }

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if state.status.is_clean() && state.stashes.is_empty() {
                ui.add_space(14.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new("No changes")
                            .size(12.0)
                            .color(colors.muted),
                    );
                    ui.label(
                        egui::RichText::new("The working tree is clean.")
                            .size(11.0)
                            .color(colors.muted),
                    );
                });
            }

            if !state.status.conflicted.is_empty() {
                section(ui, colors, "MERGE CHANGES", state.status.conflicted.len());
                for change in state.status.conflicted.clone() {
                    if change_row(ui, colors, &change, &[("open", "›")]).is_some() {
                        action = Some(Action::OpenFile(change.path.clone()));
                    }
                }
            }

            if !state.status.staged.is_empty() {
                section(ui, colors, "STAGED CHANGES", state.status.staged.len());
                for change in state.status.staged.clone() {
                    if let Some(id) =
                        change_row(ui, colors, &change, &[("unstage", "−"), ("open", "›")])
                    {
                        match id {
                            "unstage" => action = Some(Action::Unstage(vec![change.path.clone()])),
                            _ => {
                                action = Some(Action::ShowDiff {
                                    path: change.path.clone(),
                                    staged: true,
                                })
                            }
                        }
                    }
                }
            }

            if !state.status.unstaged.is_empty() {
                section(ui, colors, "CHANGES", state.status.unstaged.len());
                for change in state.status.unstaged.clone() {
                    if let Some(id) = change_row(
                        ui,
                        colors,
                        &change,
                        &[("stage", "+"), ("discard", "⟲"), ("open", "›")],
                    ) {
                        match id {
                            "stage" => action = Some(Action::Stage(vec![change.path.clone()])),
                            "discard" => {
                                state.confirm_discard = Some(PendingDiscard {
                                    tracked: vec![change.path.clone()],
                                    untracked: Vec::new(),
                                    label: change.path.clone(),
                                })
                            }
                            _ => {
                                action = Some(Action::ShowDiff {
                                    path: change.path.clone(),
                                    staged: false,
                                })
                            }
                        }
                    }
                }
            }

            if !state.status.untracked.is_empty() {
                section(ui, colors, "UNTRACKED", state.status.untracked.len());
                for change in state.status.untracked.clone() {
                    if let Some(id) =
                        change_row(ui, colors, &change, &[("stage", "+"), ("discard", "⟲")])
                    {
                        match id {
                            "stage" => action = Some(Action::Stage(vec![change.path.clone()])),
                            "discard" => {
                                state.confirm_discard = Some(PendingDiscard {
                                    tracked: Vec::new(),
                                    untracked: vec![change.path.clone()],
                                    label: change.path.clone(),
                                })
                            }
                            _ => action = Some(Action::OpenFile(change.path.clone())),
                        }
                    }
                }
            }

            if !state.stashes.is_empty() {
                section(ui, colors, "STASHES", state.stashes.len());
                for (index, stash) in state.stashes.clone().iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        let label = egui::RichText::new(stash.message.clone())
                            .size(12.0)
                            .color(colors.text);
                        if ui
                            .add(egui::Label::new(label).sense(egui::Sense::click()))
                            .clicked()
                        {
                            action = Some(Action::StashPop(index));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_space(8.0);
                            if ui.small_button("Pop").clicked() {
                                action = Some(Action::StashPop(index));
                            }
                        });
                    });
                }
            }

            if !state.log.is_empty() {
                section(ui, colors, "TIMELINE", state.log.len());
                for commit in state.log.clone() {
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        ui.label(
                            egui::RichText::new(&commit.hash)
                                .size(11.0)
                                .monospace()
                                .color(colors.muted),
                        );
                        let label = egui::RichText::new(commit.subject.clone())
                            .size(12.0)
                            .color(colors.text);
                        if ui
                            .add(
                                egui::Label::new(label)
                                    .truncate()
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_text(format!("{} — {}", commit.author, commit.hash))
                            .clicked()
                        {
                            action = Some(Action::ShowCommit(commit.hash.clone()));
                        }
                    });
                }
            }
            ui.add_space(12.0);
        });
    action
}

/// The diff view in the editor area.
pub fn diff_view(ui: &mut egui::Ui, tab: &DiffTab, colors: &Colors) {
    let add_bg = egui::Color32::from_rgba_unmultiplied(0x2E, 0xA0, 0x43, 38);
    let remove_bg = egui::Color32::from_rgba_unmultiplied(0xF1, 0x4C, 0x4C, 34);
    let add_fg = egui::Color32::from_rgb(0x9B, 0xD9, 0xA6);
    let remove_fg = egui::Color32::from_rgb(0xE6, 0x9C, 0x9C);
    ui.horizontal(|ui| {
        ui.add_space(14.0);
        ui.label(
            egui::RichText::new(&tab.title)
                .size(13.0)
                .color(colors.text),
        );
        ui.label(
            egui::RichText::new(&tab.subtitle)
                .size(11.0)
                .color(colors.muted),
        );
    });
    ui.add_space(4.0);
    ui.painter().hline(
        ui.max_rect().x_range(),
        ui.cursor().top(),
        egui::Stroke::new(1.0_f32, colors.border),
    );
    if tab.diff.is_empty() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new("No changes in this diff")
                    .size(12.0)
                    .color(colors.muted),
            );
        });
        return;
    }
    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for file in &tab.diff.files {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space(14.0);
                    ui.label(
                        egui::RichText::new(file.display_path())
                            .size(12.0)
                            .monospace()
                            .color(colors.text),
                    );
                    if file.binary {
                        ui.label(egui::RichText::new("binary").size(10.0).color(colors.muted));
                    } else {
                        ui.label(
                            egui::RichText::new(format!("+{}", file.added()))
                                .size(10.0)
                                .color(add_fg),
                        );
                        ui.label(
                            egui::RichText::new(format!("-{}", file.removed()))
                                .size(10.0)
                                .color(remove_fg),
                        );
                    }
                });
                for hunk in &file.hunks {
                    ui.horizontal(|ui| {
                        ui.add_space(14.0);
                        ui.label(
                            egui::RichText::new(hunk.summary())
                                .size(11.0)
                                .monospace()
                                .color(colors.link),
                        );
                    });
                    for line in &hunk.lines {
                        let (bg, fg, marker) = match line.kind {
                            ascode_scm::DiffLineKind::Add => (Some(add_bg), add_fg, '+'),
                            ascode_scm::DiffLineKind::Remove => (Some(remove_bg), remove_fg, '-'),
                            ascode_scm::DiffLineKind::Context => (None, colors.text, ' '),
                            ascode_scm::DiffLineKind::Marker => (None, colors.muted, '\\'),
                        };
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 18.0),
                            egui::Sense::hover(),
                        );
                        if let Some(bg) = bg {
                            ui.painter().rect_filled(rect, 0.0, bg);
                        }
                        let number = line
                            .new_line
                            .or(line.old_line)
                            .map(|n| n.to_string())
                            .unwrap_or_default();
                        ui.painter().text(
                            egui::Pos2::new(rect.left() + 20.0, rect.center().y),
                            egui::Align2::RIGHT_CENTER,
                            number,
                            egui::FontId::monospace(10.0),
                            colors.muted,
                        );
                        ui.painter().text(
                            egui::Pos2::new(rect.left() + 40.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            format!("{marker} {}", line.text),
                            egui::FontId::monospace(12.0),
                            fg,
                        );
                    }
                }
            }
            ui.add_space(16.0);
        });
}

/// Render the diff tab into the editor area, returning nothing.
pub fn open_diff(
    repo: Option<&Repo>,
    path: Option<&str>,
    staged: bool,
    rev: Option<&str>,
) -> Result<DiffTab, String> {
    let repo = repo.ok_or_else(|| "not a git repository".to_string())?;
    let (title, subtitle, diff) = match rev {
        Some(rev) => {
            let diff = repo.show(rev, path).map_err(|e| e.to_string())?;
            (
                format!("Commit {rev}"),
                path.unwrap_or("all files").to_string(),
                diff,
            )
        }
        None => {
            let diff = repo.diff(path, staged).map_err(|e| e.to_string())?;
            (
                path.unwrap_or("All changes").to_string(),
                if staged {
                    "staged".to_string()
                } else {
                    "working tree".to_string()
                },
                diff,
            )
        }
    };
    Ok(DiffTab {
        title,
        subtitle,
        diff,
    })
}
