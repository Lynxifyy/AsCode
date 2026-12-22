//! The AI agent panel: conversation state, the approval queue, and the view.
//!
//! The agent itself runs on a worker thread in `ascode-ai`; this module owns
//! what the user sees and sends decisions back over a channel, so a slow model
//! never blocks a frame.

use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

use ascode_ai::{AgentEvent, ToolCall};
use eframe::egui;

use crate::chrome::Colors;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TurnRole {
    User,
    Assistant,
}

pub struct ToolRow {
    pub name: String,
    pub input: String,
    pub output: Option<String>,
    pub error: bool,
}

pub struct Turn {
    pub role: TurnRole,
    pub text: String,
    pub tools: Vec<ToolRow>,
}

/// Ghost text painted after the caret; `at` is the source offset it was asked
/// for, so a caret move makes it stale.
pub struct Ghost {
    pub text: String,
    pub at: usize,
}

/// A tool waiting for the user to allow it.
pub struct PendingTool {
    pub call: ToolCall,
}

pub struct AiState {
    pub open: bool,
    pub input: String,
    pub turns: Vec<Turn>,
    pub busy: bool,
    /// What the agent is doing right now, shown in the header.
    pub phase: String,
    pub error: Option<String>,
    pub pending: Option<PendingTool>,
    pub model: String,
    pub provider: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub events: Option<Receiver<AgentEvent>>,
    pub decision: Option<Sender<bool>>,
    pub cancel: Arc<std::sync::atomic::AtomicBool>,
    /// Refuse every tool without asking; the panel offers a toggle like
    /// VS Code's "agent mode".
    pub auto_approve: bool,
}

pub enum Action {
    None,
    Close,
    Send,
    Decide(bool),
    Stop,
}

impl AiState {
    pub fn new(model: String, provider: String) -> Self {
        Self {
            open: false,
            input: String::new(),
            turns: Vec::new(),
            busy: false,
            phase: String::new(),
            error: None,
            pending: None,
            model,
            provider,
            prompt_tokens: 0,
            completion_tokens: 0,
            events: None,
            decision: None,
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            auto_approve: false,
        }
    }

    pub fn push_user(&mut self, text: &str) {
        self.turns.push(Turn {
            role: TurnRole::User,
            text: text.to_string(),
            tools: Vec::new(),
        });
    }

    /// Fold one agent event into the visible conversation.
    pub fn apply(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::Delta(text) => {
                self.phase = "writing".into();
                if let Some(turn) = self
                    .turns
                    .iter_mut()
                    .rev()
                    .find(|turn| turn.role == TurnRole::Assistant)
                    .filter(|turn| turn.tools.is_empty())
                {
                    turn.text.push_str(&text);
                } else {
                    self.turns.push(Turn {
                        role: TurnRole::Assistant,
                        text,
                        tools: Vec::new(),
                    });
                }
            }
            AgentEvent::Assistant { text, tool_calls } => {
                if let Some(turn) = self.turns.last_mut() {
                    if turn.role == TurnRole::Assistant && turn.tools.is_empty() {
                        if turn.text.is_empty() {
                            turn.text = text;
                        }
                        for call in tool_calls {
                            turn.tools.push(ToolRow {
                                name: call.name.clone(),
                                input: call.arguments.to_string(),
                                output: None,
                                error: false,
                            });
                        }
                        return;
                    }
                }
                let mut turn = Turn {
                    role: TurnRole::Assistant,
                    text,
                    tools: Vec::new(),
                };
                for call in tool_calls {
                    turn.tools.push(ToolRow {
                        name: call.name.clone(),
                        input: call.arguments.to_string(),
                        output: None,
                        error: false,
                    });
                }
                self.turns.push(turn);
            }
            AgentEvent::ApprovalRequested(call) => {
                self.phase = format!("waiting to run {}", call.name);
                self.pending = Some(PendingTool { call });
            }
            AgentEvent::ToolStarted(call) => {
                self.phase = format!("running {}", call.name);
            }
            AgentEvent::ToolDone { call, outcome } => {
                if let Some(row) = self.row_for(&call) {
                    row.output = Some(outcome.output.clone());
                    row.error = outcome.error;
                }
                if self
                    .pending
                    .as_ref()
                    .map(|pending| pending.call.id == call.id)
                    .unwrap_or(false)
                {
                    self.pending = None;
                }
                self.phase = "thinking".into();
            }
            AgentEvent::Usage {
                prompt_tokens,
                completion_tokens,
            } => {
                self.prompt_tokens += prompt_tokens;
                self.completion_tokens += completion_tokens;
            }
            AgentEvent::Done => {
                self.busy = false;
                self.pending = None;
                self.phase.clear();
            }
            AgentEvent::Error(message) => {
                self.busy = false;
                self.pending = None;
                self.phase.clear();
                self.error = Some(message);
            }
        }
    }

    fn row_for(&mut self, call: &ToolCall) -> Option<&mut ToolRow> {
        let turn = self.turns.iter_mut().rev().find(|turn| {
            turn.tools
                .iter()
                .any(|row| row.name == call.name && row.output.is_none())
        })?;
        turn.tools
            .iter_mut()
            .find(|row| row.name == call.name && row.output.is_none())
    }

    /// Answer the pending approval request, if a worker is waiting on it.
    pub fn decide(&mut self, allow: bool) {
        if let Some(sender) = self.decision.take() {
            let _ = sender.send(allow);
        }
        self.pending = None;
        self.phase = "thinking".into();
    }

    pub fn stop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(sender) = self.decision.take() {
            let _ = sender.send(false);
        }
        self.busy = false;
        self.pending = None;
        self.phase.clear();
    }
}

pub fn view(ui: &mut egui::Ui, ai: &mut AiState, colors: &Colors, configured: bool) -> Action {
    let mut action = Action::None;
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(
            egui::RichText::new("AI Agent")
                .size(13.0)
                .color(colors.text)
                .strong(),
        );
        ui.label(
            egui::RichText::new(format!("{} · {}", ai.model, ai.provider))
                .size(10.0)
                .color(colors.muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(8.0);
            if ui
                .add(egui::Button::new(egui::RichText::new("✕").size(12.0)))
                .clicked()
            {
                action = Action::Close;
            }
            if ai.busy
                && ui
                    .add(egui::Button::new(egui::RichText::new("Stop").size(11.0)))
                    .clicked()
            {
                action = Action::Stop;
            }
        });
    });
    ui.add_space(2.0);
    ui.painter().hline(
        ui.max_rect().x_range(),
        ui.cursor().top(),
        egui::Stroke::new(1.0_f32, colors.border),
    );
    if !configured {
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(
                    "No provider configured. Set ASCODE_AI_API_KEY (and optionally \
                     ASCODE_AI_BASE_URL and ASCODE_AI_MODEL), then reopen this panel. \
                     A local server on 127.0.0.1 needs no key.",
                )
                .size(11.0)
                .color(colors.muted),
            );
        });
    }
    let status = if ai.busy {
        if ai.phase.is_empty() {
            "working…".to_string()
        } else {
            ai.phase.clone()
        }
    } else if let Some(error) = &ai.error {
        format!("error: {error}")
    } else {
        String::new()
    };
    if !status.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(10.0);
            ui.label(egui::RichText::new(status).size(11.0).color(
                if ai.error.is_some() && !ai.busy {
                    egui::Color32::from_rgb(0xF1, 0x4C, 0x4C)
                } else {
                    colors.muted
                },
            ));
        });
    }
    let footer = 104.0;
    let available = (ui.available_height() - footer).max(60.0);
    egui::ScrollArea::vertical()
        .id_salt("ai-transcript")
        .stick_to_bottom(true)
        .max_height(available)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if ai.turns.is_empty() {
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(10.0);
                    ui.label(
                        egui::RichText::new(
                            "Ask about the code, request a change, or say “fix the tests”. \
                             File tools ask before they run.",
                        )
                        .size(11.0)
                        .color(colors.muted),
                    );
                });
            }
            for turn in &ai.turns {
                ui.add_space(6.0);
                let (label, color) = match turn.role {
                    TurnRole::User => ("You", colors.accent),
                    TurnRole::Assistant => ("Agent", colors.muted),
                };
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new(label).size(10.0).color(color).strong());
                });
                if !turn.text.trim().is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(12.0);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(turn.text.trim())
                                    .size(12.0)
                                    .color(colors.text),
                            )
                            .selectable(true),
                        );
                    });
                }
                for tool in &turn.tools {
                    ui.add_space(2.0);
                    let head = format!("{} {}", tool.name, tool.input);
                    let head: String = head.chars().take(160).collect();
                    let tint = if tool.error {
                        egui::Color32::from_rgb(0xF1, 0x4C, 0x4C)
                    } else {
                        colors.muted
                    };
                    egui::CollapsingHeader::new(
                        egui::RichText::new(head).size(11.0).monospace().color(tint),
                    )
                    .id_salt(format!("tool-{}-{}", turn.text.len(), tool.name))
                    .show(ui, |ui| {
                        let body = match &tool.output {
                            Some(output) => {
                                let clipped: String = output.chars().take(4000).collect();
                                clipped
                            }
                            None => "(waiting)".to_string(),
                        };
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(body)
                                    .size(11.0)
                                    .monospace()
                                    .color(colors.text),
                            )
                            .selectable(true),
                        );
                    });
                }
            }
            if let Some(pending) = &ai.pending {
                ui.add_space(8.0);
                egui::Frame::NONE
                    .fill(colors.panel)
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(format!("Allow `{}` to run?", pending.call.name))
                                .size(11.0)
                                .color(colors.text)
                                .strong(),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(pending.call.arguments.to_string())
                                    .size(11.0)
                                    .monospace()
                                    .color(colors.muted),
                            )
                            .selectable(true),
                        );
                        ui.horizontal(|ui| {
                            if ui
                                .add(egui::Button::new(egui::RichText::new("Allow").size(11.0)))
                                .clicked()
                            {
                                action = Action::Decide(true);
                            }
                            if ui
                                .add(egui::Button::new(egui::RichText::new("Deny").size(11.0)))
                                .clicked()
                            {
                                action = Action::Decide(false);
                            }
                        });
                    });
            }
        });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.checkbox(
            &mut ai.auto_approve,
            egui::RichText::new("auto-approve tools")
                .size(10.0)
                .color(colors.muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(8.0);
            let enabled = !ai.input.trim().is_empty() && !ai.busy;
            if ui
                .add_enabled(
                    enabled,
                    egui::Button::new(egui::RichText::new("Send").size(11.0).strong()),
                )
                .clicked()
            {
                action = Action::Send;
            }
        });
    });
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.add(
            egui::TextEdit::multiline(&mut ai.input)
                .id_salt("ai-input")
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .hint_text("Ask the agent…"),
        );
        ui.add_space(10.0);
    });
    if ai.prompt_tokens + ai.completion_tokens > 0 {
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(format!(
                    "{} in · {} out",
                    ai.prompt_tokens, ai.completion_tokens
                ))
                .size(9.0)
                .color(colors.muted),
            );
        });
    }
    action
}

/// Whether a ghost suggestion must be thrown away.
pub fn ghost_stale(ghost: &Option<Ghost>, caret: usize) -> bool {
    ghost.as_ref().map(|g| g.at != caret).unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ascode_ai::ToolOutcome;
    use serde_json::json;

    #[test]
    fn the_panel_draws_in_a_headless_context() {
        let ctx = egui::Context::default();
        let colors = Colors::dark();
        let mut ai = AiState::new("model".into(), "host".into());
        ai.push_user("hi");
        ai.apply(AgentEvent::Assistant {
            text: "Looking.".into(),
            tool_calls: vec![ToolCall::new("read", json!({"file_path": "a.rs"}))],
        });
        ai.apply(AgentEvent::ToolDone {
            call: ToolCall::new("read", json!({"file_path": "a.rs"})),
            outcome: ToolOutcome::ok("fn main() {}"),
        });
        ai.pending = Some(PendingTool {
            call: ToolCall::new("bash", json!({"command": "ls"})),
        });
        ai.prompt_tokens = 12;
        ai.completion_tokens = 3;
        for configured in [false, true] {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::SidePanel::right("ai-test").show(ctx, |ui| {
                    let action = view(ui, &mut ai, &colors, configured);
                    assert!(matches!(action, Action::None));
                });
            });
        }
    }

    #[test]
    fn ghost_text_is_only_current_for_its_caret() {
        let mut ghost = Some(Ghost {
            text: "print(x)".into(),
            at: 4,
        });
        assert!(!ghost_stale(&ghost, 4));
        assert!(ghost_stale(&ghost, 5));
        ghost = None;
        assert!(ghost_stale(&ghost, 4));
    }

    #[test]
    fn events_build_the_transcript() {
        let mut ai = AiState::new("m".into(), "p".into());
        ai.push_user("hi");
        ai.busy = true;
        ai.apply(AgentEvent::Delta("Hello".into()));
        ai.apply(AgentEvent::Delta(", there".into()));
        let call = ToolCall::new("read", json!({"file_path": "a.rs"}));
        ai.apply(AgentEvent::Assistant {
            text: "Hello, there".into(),
            tool_calls: vec![call.clone()],
        });
        assert_eq!(ai.turns.len(), 2);
        assert_eq!(ai.turns[1].text, "Hello, there");
        assert_eq!(ai.turns[1].tools.len(), 1);
        ai.apply(AgentEvent::ApprovalRequested(call.clone()));
        assert!(ai.pending.is_some());
        ai.apply(AgentEvent::ToolDone {
            call: call.clone(),
            outcome: ToolOutcome::ok("contents"),
        });
        assert!(ai.pending.is_none());
        assert_eq!(ai.turns[1].tools[0].output.as_deref(), Some("contents"));
        ai.apply(AgentEvent::Usage {
            prompt_tokens: 10,
            completion_tokens: 5,
        });
        ai.apply(AgentEvent::Done);
        assert!(!ai.busy);
        assert_eq!(ai.prompt_tokens, 10);
        assert_eq!(ai.completion_tokens, 5);
    }

    #[test]
    fn errors_stop_the_run_and_show() {
        let mut ai = AiState::new("m".into(), "p".into());
        ai.busy = true;
        ai.apply(AgentEvent::Error("provider HTTP 401".into()));
        assert!(!ai.busy);
        assert_eq!(ai.error.as_deref(), Some("provider HTTP 401"));
    }

    #[test]
    fn decisions_reach_the_worker() {
        let mut ai = AiState::new("m".into(), "p".into());
        let (tx, rx) = std::sync::mpsc::channel();
        ai.decision = Some(tx);
        ai.pending = Some(PendingTool {
            call: ToolCall::new("bash", json!({"command": "ls"})),
        });
        ai.decide(true);
        assert!(rx.recv().unwrap());
        assert!(ai.pending.is_none());
        assert!(ai.decision.is_none());
    }

    #[test]
    fn a_tool_result_marks_the_right_row() {
        let mut ai = AiState::new("m".into(), "p".into());
        let read = ToolCall::new("read", json!({"file_path": "a"}));
        ai.apply(AgentEvent::Assistant {
            text: String::new(),
            tool_calls: vec![read.clone()],
        });
        ai.apply(AgentEvent::ToolDone {
            call: read.clone(),
            outcome: ToolOutcome::failed("boom"),
        });
        assert!(ai.turns[0].tools[0].error);
        assert_eq!(ai.turns[0].tools[0].output.as_deref(), Some("boom"));
    }
}
