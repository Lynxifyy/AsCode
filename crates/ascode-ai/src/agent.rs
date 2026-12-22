//! The agent loop: ask the model, run the tools it asks for, feed the results
//! back, and stop when it stops calling tools.
//!
//! Nothing here touches a UI. The caller passes a cancellation flag, a callback
//! for events (deltas, tool starts and results) and a callback that approves
//! sensitive tools, so the same loop drives the editor panel and the CLI.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::message::{Message, ToolCall};
use crate::prompt;
use crate::provider::Client;
use crate::tools::{self, ToolOutcome};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Approval {
    Allow,
    Deny,
}

#[derive(Clone, Debug)]
pub enum AgentEvent {
    /// A text fragment as it arrives.
    Delta(String),
    /// A complete assistant turn, tool calls included.
    Assistant {
        text: String,
        tool_calls: Vec<ToolCall>,
    },
    /// Raised before a sensitive tool runs; the UI answers through the
    /// approval callback.
    ApprovalRequested(ToolCall),
    ToolStarted(ToolCall),
    ToolDone {
        call: ToolCall,
        outcome: ToolOutcome,
    },
    Usage {
        prompt_tokens: u64,
        completion_tokens: u64,
    },
    Done,
    Error(String),
}

pub struct Agent {
    client: Client,
    root: PathBuf,
    system: String,
    transcript: Vec<Message>,
    max_steps: usize,
    context_tokens: usize,
}

impl Agent {
    pub fn new(client: Client, root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let system = prompt::system_prompt(&root, None, "");
        Self {
            client,
            root,
            system,
            transcript: Vec::new(),
            max_steps: 24,
            context_tokens: 32_000,
        }
    }

    pub fn with_system_extra(mut self, extra: &str) -> Self {
        self.system = prompt::system_prompt(&self.root, None, extra);
        self
    }

    pub fn with_max_steps(mut self, steps: usize) -> Self {
        self.max_steps = steps.max(1);
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn transcript(&self) -> &[Message] {
        &self.transcript
    }

    pub fn clear(&mut self) {
        self.transcript.clear();
    }

    /// Run one user turn to completion. Returns once the model stops asking for
    /// tools, the step limit is hit, or the caller cancels.
    pub fn run_turn(
        &mut self,
        input: &str,
        cancel: &AtomicBool,
        on_event: &mut dyn FnMut(AgentEvent),
        on_approve: &mut dyn FnMut(&ToolCall) -> Approval,
    ) -> Result<(), String> {
        self.transcript.push(Message::user(input));
        for _step in 0..self.max_steps {
            if cancel.load(Ordering::Relaxed) {
                on_event(AgentEvent::Done);
                return Ok(());
            }
            let messages = self.trimmed();
            let completion =
                self.client
                    .chat_stream(&self.system, &messages, cancel, &mut |delta| {
                        on_event(AgentEvent::Delta(delta.to_string()));
                    });
            if cancel.load(Ordering::Relaxed) {
                on_event(AgentEvent::Done);
                return Ok(());
            }
            let completion = match completion {
                Ok(completion) => completion,
                Err(error) => {
                    on_event(AgentEvent::Error(error.clone()));
                    return Err(error);
                }
            };
            on_event(AgentEvent::Usage {
                prompt_tokens: completion.prompt_tokens,
                completion_tokens: completion.completion_tokens,
            });
            let (text, calls) = if completion.tool_calls.is_empty() {
                tools::parse_text_tool_calls(&completion.text)
            } else {
                (completion.text.clone(), completion.tool_calls.clone())
            };
            self.transcript
                .push(Message::assistant(text.clone(), calls.clone()));
            on_event(AgentEvent::Assistant {
                text: text.clone(),
                tool_calls: calls.clone(),
            });
            if calls.is_empty() {
                on_event(AgentEvent::Done);
                return Ok(());
            }
            for call in calls {
                if cancel.load(Ordering::Relaxed) {
                    on_event(AgentEvent::Done);
                    return Ok(());
                }
                let outcome =
                    if tools::is_sensitive(&call.name) && on_approve(&call) == Approval::Deny {
                        ToolOutcome {
                            output: "the user denied this tool call".to_string(),
                            error: true,
                        }
                    } else {
                        on_event(AgentEvent::ToolStarted(call.clone()));
                        tools::execute(&self.root, &call)
                    };
                on_event(AgentEvent::ToolDone {
                    call: call.clone(),
                    outcome: ToolOutcome {
                        output: outcome.output.clone(),
                        error: outcome.error,
                    },
                });
                self.transcript
                    .push(Message::tool_result(&call, outcome.output));
            }
        }
        let message = format!("stopped after {} steps without finishing", self.max_steps);
        on_event(AgentEvent::Error(message.clone()));
        Err(message)
    }

    /// Drop the oldest messages until the conversation fits the window, keeping
    /// the turn boundaries intact.
    fn trimmed(&self) -> Vec<Message> {
        let mut messages = self.transcript.clone();
        let budget = self.context_tokens;
        let mut total: usize = messages.iter().map(Message::cost).sum();
        while total > budget && messages.len() > 2 {
            let removed = messages.remove(0);
            total = total.saturating_sub(removed.cost());
            while !messages.is_empty() && !matches!(messages[0].role, crate::message::Role::User) {
                let extra = messages.remove(0);
                total = total.saturating_sub(extra.cost());
            }
        }
        messages
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ProviderConfig;
    use crate::testserver::{Response, TestServer};
    use serde_json::json;

    fn workspace(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ascode-ai-agent-{name}-{}",
            crate::message::next_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sse(chunks: &[&str]) -> Response {
        Response::Sse(chunks.iter().map(|chunk| chunk.to_string()).collect())
    }

    #[test]
    fn the_loop_runs_a_tool_and_reports_the_answer() {
        let root = workspace("loop");
        std::fs::write(root.join("hello.txt"), "hi there\n").unwrap();
        let (server, requests) = TestServer::start(vec![
            sse(&[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"read","arguments":"{\"file_path\":\"hello.txt\"}"}}]}}]}"#,
            ]),
            sse(&[r#"{"choices":[{"delta":{"content":"The file says hi."}}]}"#]),
        ]);
        let client = Client::new(ProviderConfig {
            base_url: server.url(),
            api_key: "test".into(),
            ..ProviderConfig::default()
        });
        let mut agent = Agent::new(client, &root);
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let mut approved = Vec::new();
        agent
            .run_turn(
                "what is in hello.txt?",
                &cancel,
                &mut |event| events.push(format!("{event:?}")),
                &mut |call| {
                    approved.push(call.name.clone());
                    Approval::Allow
                },
            )
            .unwrap();

        assert!(approved.is_empty(), "read is not sensitive");
        assert!(events.iter().any(|event| event.contains("ToolStarted")));
        assert!(
            events.iter().any(|event| event.contains("hi there")),
            "{events:?}"
        );
        let last = agent.transcript().last().unwrap();
        assert_eq!(last.content, "The file says hi.");
        // The second request must carry the tool result back to the model.
        let first: serde_json::Value = serde_json::from_str(&requests.recv().unwrap()).unwrap();
        assert!(first["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "user"));
        let second: serde_json::Value = serde_json::from_str(&requests.recv().unwrap()).unwrap();
        let messages = second["messages"].as_array().unwrap();
        assert!(messages.iter().any(|m| m["role"] == "tool"
            && m["content"]
                .as_str()
                .unwrap_or_default()
                .contains("hi there")));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_denied_tool_is_reported_and_the_turn_continues() {
        let root = workspace("deny");
        let (server, _requests) = TestServer::start(vec![
            sse(&[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c9","function":{"name":"bash","arguments":"{\"command\":\"printf dangerous\"}"}}]}}]}"#,
            ]),
            sse(&[r#"{"choices":[{"delta":{"content":"Understood."}}]}"#]),
        ]);
        let client = Client::new(ProviderConfig {
            base_url: server.url(),
            ..ProviderConfig::default()
        });
        let mut agent = Agent::new(client, &root);
        let cancel = AtomicBool::new(false);
        let mut saw_done = false;
        agent
            .run_turn(
                "run something",
                &cancel,
                &mut |event| {
                    if let AgentEvent::ToolDone { outcome, .. } = &event {
                        assert!(outcome.error);
                        assert!(outcome.output.contains("denied"));
                        saw_done = true;
                    }
                },
                &mut |_| Approval::Deny,
            )
            .unwrap();
        assert!(saw_done);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn the_step_limit_is_a_hard_stop() {
        let root = workspace("steps");
        let call = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"ls","arguments":"{}"}}]}}]}"#;
        let (server, _requests) = TestServer::start(vec![sse(&[call]), sse(&[call])]);
        let client = Client::new(ProviderConfig {
            base_url: server.url(),
            ..ProviderConfig::default()
        });
        let mut agent = Agent::new(client, &root).with_max_steps(2);
        let cancel = AtomicBool::new(false);
        let error = agent
            .run_turn("go", &cancel, &mut |_| {}, &mut |_| Approval::Allow)
            .unwrap_err();
        assert!(error.contains("2 steps"), "{error}");
        assert!(!serde_json::to_string(&json!({})).unwrap().is_empty());
        std::fs::remove_dir_all(root).ok();
    }
}
