//! The merge editor: every conflict with both sides visible and the result
//! they add up to.
//!
//! State lives here, like the SCM view, and the view only reports what the app
//! has to do (close, or write the resolved text back).

use std::path::PathBuf;

use ascode_scm::{Choice, Conflict};
use eframe::egui;

use crate::chrome::Colors;

pub struct MergeTab {
    pub title: String,
    /// The document the result is written back into, looked up by path so a
    /// tab close in between cannot point at the wrong file.
    pub path: PathBuf,
    /// The conflicted text the choices apply to.
    pub text: String,
    pub conflicts: Vec<Conflict>,
    pub choices: Vec<Choice>,
    pub selected: usize,
}

impl MergeTab {
    pub fn new(title: String, path: PathBuf, text: String) -> Self {
        let conflicts = ascode_scm::conflicts(&text);
        let choices = vec![Choice::Unresolved; conflicts.len()];
        Self {
            title,
            path,
            text,
            conflicts,
            choices,
            selected: 0,
        }
    }

    pub fn resolved(&self) -> usize {
        self.choices
            .iter()
            .filter(|choice| **choice != Choice::Unresolved)
            .count()
    }

    /// The merged text and the number of conflicts still carrying markers.
    pub fn result(&self) -> (String, usize) {
        ascode_scm::render(&self.text, &self.choices)
    }

    fn set_all(&mut self, choice: Choice) {
        self.choices = vec![choice; self.conflicts.len()];
    }
}

pub enum Action {
    None,
    Close,
    /// The resolved text, ready to replace the document.
    Apply(String),
}

fn side_pane(ui: &mut egui::Ui, title: &str, lines: &[String], colors: &Colors) {
    ui.label(
        egui::RichText::new(title)
            .size(11.0)
            .color(colors.muted)
            .strong(),
    );
    let body = if lines.is_empty() {
        "(no lines)".to_string()
    } else {
        lines.concat()
    };
    egui::ScrollArea::both()
        .id_salt(title)
        .max_height(160.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(body)
                        .monospace()
                        .size(12.0)
                        .color(colors.text),
                )
                .selectable(true),
            );
        });
}

pub fn view(ui: &mut egui::Ui, tab: &mut MergeTab, colors: &Colors) -> Action {
    let mut action = Action::None;
    let resolved = tab.resolved();
    let total = tab.conflicts.len();
    ui.horizontal(|ui| {
        ui.add_space(14.0);
        ui.label(
            egui::RichText::new(&tab.title)
                .size(13.0)
                .color(colors.text),
        );
        ui.label(
            egui::RichText::new(format!("Merge editor · {resolved} of {total} resolved"))
                .size(11.0)
                .color(colors.muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(14.0);
            if ui
                .add(egui::Button::new(egui::RichText::new("Close").size(11.0)))
                .clicked()
            {
                action = Action::Close;
            }
            let ready = resolved == total;
            let apply = ui.add_enabled(
                ready,
                egui::Button::new(egui::RichText::new("Apply result").size(11.0).strong()),
            );
            if apply.clicked() {
                action = Action::Apply(tab.result().0);
            }
            if !ready {
                apply.on_hover_text("Resolve every conflict before applying");
            }
            if ui
                .add(egui::Button::new(
                    egui::RichText::new("All incoming").size(11.0),
                ))
                .clicked()
            {
                tab.set_all(Choice::Incoming);
            }
            if ui
                .add(egui::Button::new(
                    egui::RichText::new("All current").size(11.0),
                ))
                .clicked()
            {
                tab.set_all(Choice::Current);
            }
        });
    });
    ui.add_space(4.0);
    ui.painter().hline(
        ui.max_rect().x_range(),
        ui.cursor().top(),
        egui::Stroke::new(1.0_f32, colors.border),
    );
    if tab.conflicts.is_empty() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new("No conflict markers left in this file")
                    .size(12.0)
                    .color(colors.muted),
            );
        });
        return action;
    }
    let mut clicked: Option<usize> = None;
    ui.horizontal_top(|ui| {
        ui.add_space(14.0);
        egui::Frame::NONE.show(ui, |ui| {
            ui.set_width(230.0);
            egui::ScrollArea::vertical()
                .id_salt("merge-conflicts")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (index, conflict) in tab.conflicts.iter().enumerate() {
                        let mark = match tab.choices[index] {
                            Choice::Unresolved => "•",
                            _ => "✓",
                        };
                        let label = format!(
                            "{mark} Conflict {} · {} / {} lines",
                            index + 1,
                            conflict.current.len(),
                            conflict.incoming.len()
                        );
                        let text = egui::RichText::new(label).size(11.0).color(
                            if tab.choices[index] == Choice::Unresolved {
                                colors.text
                            } else {
                                colors.muted
                            },
                        );
                        if ui.selectable_label(tab.selected == index, text).clicked() {
                            clicked = Some(index);
                        }
                    }
                });
        });
        ui.separator();
        ui.vertical(|ui| {
            ui.add_space(2.0);
            let index = tab.selected.min(total - 1);
            let conflict = &tab.conflicts[index];
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(format!("Conflict {} of {total}", index + 1))
                        .size(12.0)
                        .color(colors.text)
                        .strong(),
                );
                ui.label(
                    egui::RichText::new(match tab.choices[index] {
                        Choice::Unresolved => "unresolved",
                        Choice::Current => "keeping current",
                        Choice::Incoming => "keeping incoming",
                        Choice::Both => "keeping both",
                    })
                    .size(11.0)
                    .color(colors.muted),
                );
            });
            ui.add_space(4.0);
            ui.columns(2, |columns| {
                side_pane(&mut columns[0], "Current (ours)", &conflict.current, colors);
                side_pane(
                    &mut columns[1],
                    "Incoming (theirs)",
                    &conflict.incoming,
                    colors,
                );
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                for (label, choice) in [
                    ("Keep current", Choice::Current),
                    ("Keep incoming", Choice::Incoming),
                    ("Keep both", Choice::Both),
                    ("Reset", Choice::Unresolved),
                ] {
                    if ui
                        .selectable_label(tab.choices[index] == choice, label)
                        .clicked()
                    {
                        tab.choices[index] = choice;
                    }
                }
            });
            ui.add_space(8.0);
            let (result, unresolved) = tab.result();
            ui.label(
                egui::RichText::new(format!("Result · {resolved} resolved, {unresolved} open"))
                    .size(11.0)
                    .color(colors.muted)
                    .strong(),
            );
            egui::ScrollArea::both()
                .id_salt("merge-result")
                .max_height(220.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    // A plain preview keeps the editor widget out of the way of
                    // the merge state; Apply writes it into the document.
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(result)
                                .monospace()
                                .size(12.0)
                                .color(colors.text),
                        )
                        .selectable(true),
                    );
                });
        });
    });
    if let Some(index) = clicked {
        tab.selected = index;
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab() -> MergeTab {
        MergeTab::new(
            "conflicted.rs".into(),
            PathBuf::from("/tmp/conflicted.rs"),
            "a\n<<<<<<< ours\n1\n=======\n2\n>>>>>>> theirs\nb\n<<<<<<< ours\n3\n=======\n4\n>>>>>>> theirs\n".into(),
        )
    }

    #[test]
    fn choices_drive_the_result() {
        let mut tab = tab();
        assert_eq!(tab.conflicts.len(), 2);
        assert_eq!(tab.resolved(), 0);
        assert_eq!(tab.result().1, 2);
        tab.set_all(Choice::Current);
        assert_eq!(tab.resolved(), 2);
        let (text, open) = tab.result();
        assert_eq!(text, "a\n1\nb\n3\n");
        assert_eq!(open, 0);
        tab.choices[1] = Choice::Both;
        assert_eq!(tab.result().0, "a\n1\nb\n3\n4\n");
        tab.choices[1] = Choice::Unresolved;
        assert_eq!(tab.resolved(), 1);
        assert_eq!(tab.result().1, 1);
    }

    #[test]
    fn a_clean_file_has_nothing_to_resolve() {
        let tab = MergeTab::new(
            "clean.rs".into(),
            PathBuf::from("/tmp/clean.rs"),
            "a\nb\n".into(),
        );
        assert!(tab.conflicts.is_empty());
        assert_eq!(tab.resolved(), 0);
        assert_eq!(tab.result(), ("a\nb\n".to_string(), 0));
    }
}
