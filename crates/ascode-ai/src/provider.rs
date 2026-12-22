//! An OpenAI-compatible client: streaming chat with tool calls, plus the
//! fill-in-the-middle endpoint used for inline suggestions.
//!
//! The same request shapes work against OpenAI, OpenRouter, a local llama.cpp
//! server or anything else that speaks `/v1/chat/completions`, which is why the
//! base URL is configuration rather than a baked-in vendor list.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{json, Value};

use crate::message::{next_id, Message, Role, ToolCall};
use crate::tools::tool_schema;

/// Where the model lives and how much of it to ask for.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub timeout_secs: u64,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
            model: "gpt-4o-mini".to_string(),
            temperature: 0.2,
            max_tokens: 4096,
            timeout_secs: 180,
        }
    }
}

impl ProviderConfig {
    /// Configuration from the environment, which is how the desktop app and the
    /// CLI both get credentials without a settings file.
    ///
    /// * `ASCODE_AI_BASE_URL` or `OPENAI_BASE_URL`
    /// * `ASCODE_AI_API_KEY` or `OPENAI_API_KEY`
    /// * `ASCODE_AI_MODEL` or `OPENAI_MODEL`
    pub fn from_env() -> Self {
        let mut config = Self::default();
        let env = |keys: &[&str]| -> Option<String> {
            keys.iter()
                .find_map(|key| std::env::var(key).ok())
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        if let Some(url) = env(&["ASCODE_AI_BASE_URL", "OPENAI_BASE_URL"]) {
            config.base_url = url;
        }
        if let Some(key) = env(&["ASCODE_AI_API_KEY", "OPENAI_API_KEY"]) {
            config.api_key = key;
        }
        if let Some(model) = env(&["ASCODE_AI_MODEL", "OPENAI_MODEL"]) {
            config.model = model;
        }
        config
    }

    /// A local server needs no key; a hosted one does.
    pub fn configured(&self) -> bool {
        !self.api_key.is_empty()
            || self.base_url.contains("localhost")
            || self.base_url.contains("127.0.0.1")
    }

    fn endpoint(&self, suffix: &str) -> String {
        let base = self.base_url.trim().trim_end_matches('/');
        if base.ends_with(suffix) {
            return base.to_string();
        }
        if base.ends_with("/v1") {
            format!("{base}{suffix}")
        } else {
            format!("{base}/v1{suffix}")
        }
    }

    pub fn chat_endpoint(&self) -> String {
        self.endpoint("/chat/completions")
    }

    pub fn completions_endpoint(&self) -> String {
        self.endpoint("/completions")
    }
}

#[derive(Clone, Debug, Default)]
pub struct Completion {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
}

pub struct Client {
    config: ProviderConfig,
    agent: ureq::Agent,
}

impl Client {
    pub fn new(config: ProviderConfig) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(config.timeout_secs.max(10)))
            .user_agent("AsCode/0.3 (+https://github.com/Lynxifyy/AsCode)")
            .build();
        Self { config, agent }
    }

    pub fn config(&self) -> &ProviderConfig {
        &self.config
    }

    fn post(&self, url: &str, body: Value) -> Result<ureq::Response, String> {
        let mut request = self
            .agent
            .post(url)
            .set("Content-Type", "application/json")
            .set("Accept", "text/event-stream");
        if !self.config.api_key.trim().is_empty() {
            request = request.set(
                "Authorization",
                &format!("Bearer {}", self.config.api_key.trim()),
            );
        }
        request.send_json(body).map_err(|error| match error {
            ureq::Error::Status(code, response) => {
                let body = response.into_string().unwrap_or_default();
                format!(
                    "provider HTTP {code}: {}",
                    body.chars().take(400).collect::<String>()
                )
            }
            other => format!("provider request failed: {other}"),
        })
    }

    fn body(&self, system: &str, messages: &[Message]) -> Value {
        let mut wire = vec![json!({"role": "system", "content": system})];
        for message in messages {
            match message.role {
                Role::System => wire.push(json!({"role": "system", "content": message.content})),
                Role::User => wire.push(json!({"role": "user", "content": message.content})),
                Role::Assistant => {
                    if message.tool_calls.is_empty() {
                        wire.push(json!({"role": "assistant", "content": message.content}));
                    } else {
                        let calls: Vec<Value> = message
                            .tool_calls
                            .iter()
                            .map(|call| {
                                json!({
                                    "id": call.id,
                                    "type": "function",
                                    "function": {
                                        "name": call.name,
                                        "arguments": call.arguments.to_string(),
                                    }
                                })
                            })
                            .collect();
                        wire.push(json!({
                            "role": "assistant",
                            "content": if message.content.is_empty() { Value::Null } else { json!(message.content) },
                            "tool_calls": calls,
                        }));
                    }
                }
                Role::Tool => wire.push(json!({
                    "role": "tool",
                    "tool_call_id": message.tool_call_id.clone().unwrap_or_default(),
                    "content": message.content,
                })),
            }
        }
        json!({
            "model": self.config.model,
            "messages": wire,
            "stream": true,
            "stream_options": {"include_usage": true},
            "temperature": self.config.temperature,
            "max_tokens": self.config.max_tokens,
            "tools": tool_schema(),
            "tool_choice": "auto",
        })
    }

    /// Stream a chat completion, calling `on_delta` for each text fragment.
    /// Tool calls arrive in pieces and are assembled by `index`.
    pub fn chat_stream(
        &self,
        system: &str,
        messages: &[Message],
        cancel: &AtomicBool,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<Completion, String> {
        let response = self.post(&self.config.chat_endpoint(), self.body(system, messages))?;
        let mut completion = Completion::default();
        let mut calls: BTreeMap<i64, (String, String, String)> = BTreeMap::new();
        for line in BufReader::new(response.into_reader()).lines() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let Ok(line) = line else { break };
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let Ok(chunk) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            if let Some(error) = chunk.get("error") {
                return Err(format!("provider error: {error}"));
            }
            if let Some(usage) = chunk.get("usage") {
                completion.prompt_tokens = usage
                    .get("prompt_tokens")
                    .and_then(|value| value.as_u64())
                    .unwrap_or(completion.prompt_tokens);
                completion.completion_tokens = usage
                    .get("completion_tokens")
                    .and_then(|value| value.as_u64())
                    .unwrap_or(completion.completion_tokens);
            }
            let Some(delta) = chunk.pointer("/choices/0/delta") else {
                continue;
            };
            if let Some(text) = delta.get("content").and_then(|value| value.as_str()) {
                if !text.is_empty() {
                    completion.text.push_str(text);
                    on_delta(text);
                }
            }
            if let Some(fragments) = delta.get("tool_calls").and_then(|value| value.as_array()) {
                for fragment in fragments {
                    let index = fragment
                        .get("index")
                        .and_then(|value| value.as_i64())
                        .unwrap_or(0);
                    let entry = calls
                        .entry(index)
                        .or_insert_with(|| (String::new(), String::new(), String::new()));
                    if let Some(id) = fragment.get("id").and_then(|value| value.as_str()) {
                        if !id.is_empty() {
                            entry.0 = id.to_string();
                        }
                    }
                    if let Some(name) = fragment
                        .pointer("/function/name")
                        .and_then(|value| value.as_str())
                    {
                        if !name.is_empty() {
                            entry.1 = name.to_string();
                        }
                    }
                    if let Some(arguments) = fragment
                        .pointer("/function/arguments")
                        .and_then(|value| value.as_str())
                    {
                        entry.2.push_str(arguments);
                    }
                }
            }
        }
        completion.tool_calls = calls
            .into_values()
            .filter(|(_, name, _)| !name.is_empty())
            .map(|(id, name, arguments)| ToolCall {
                id: if id.is_empty() {
                    format!("call_{}", next_id())
                } else {
                    id
                },
                name,
                arguments: serde_json::from_str(&arguments)
                    .unwrap_or_else(|_| Value::Object(Default::default())),
            })
            .collect();
        if completion.completion_tokens == 0 {
            completion.completion_tokens = estimate_tokens(&completion.text);
        }
        if completion.prompt_tokens == 0 {
            completion.prompt_tokens = messages.iter().map(|m| m.cost() as u64).sum();
        }
        Ok(completion)
    }

    /// Fill-in-the-middle completion for inline suggestions: the text before the
    /// caret is the prompt and the text after it is the suffix.
    pub fn complete(
        &self,
        prompt: &str,
        suffix: &str,
        cancel: &AtomicBool,
    ) -> Result<String, String> {
        let body = json!({
            "model": self.config.model,
            "prompt": prompt,
            "suffix": suffix,
            "max_tokens": 160,
            "temperature": 0.1,
            "stream": false,
        });
        let mut request = self
            .agent
            .post(&self.config.completions_endpoint())
            .set("Content-Type", "application/json");
        if !self.config.api_key.trim().is_empty() {
            request = request.set(
                "Authorization",
                &format!("Bearer {}", self.config.api_key.trim()),
            );
        }
        let response = request.send_json(body).map_err(|error| match error {
            ureq::Error::Status(code, response) => {
                let body = response.into_string().unwrap_or_default();
                format!(
                    "provider HTTP {code}: {}",
                    body.chars().take(400).collect::<String>()
                )
            }
            other => format!("provider request failed: {other}"),
        })?;
        if cancel.load(Ordering::Relaxed) {
            return Ok(String::new());
        }
        let value = response
            .into_json::<Value>()
            .map_err(|error| format!("provider reply was not JSON: {error}"))?;
        Ok(value
            .pointer("/choices/0/text")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string())
    }
}

pub fn estimate_tokens(text: &str) -> u64 {
    (text.chars().count() as u64 / 4).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testserver::{Response, TestServer};

    #[test]
    fn endpoints_follow_the_base_url() {
        let mut config = ProviderConfig {
            base_url: "https://api.example.com/v1".into(),
            ..ProviderConfig::default()
        };
        assert_eq!(
            config.chat_endpoint(),
            "https://api.example.com/v1/chat/completions"
        );
        assert_eq!(
            config.completions_endpoint(),
            "https://api.example.com/v1/completions"
        );
        config.base_url = "http://127.0.0.1:8080".into();
        assert_eq!(
            config.chat_endpoint(),
            "http://127.0.0.1:8080/v1/chat/completions"
        );
        assert!(config.configured());
        config.api_key.clear();
        config.base_url = "https://api.example.com/v1".into();
        assert!(!config.configured());
    }

    #[test]
    fn streaming_assembles_text_and_tool_calls() {
        let chunks = vec![
            r#"{"choices":[{"delta":{"content":"Let me "}}]}"#.to_string(),
            r#"{"choices":[{"delta":{"content":"look."}}]}"#.to_string(),
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"read","arguments":"{\"file_"}}]}}]}"#.to_string(),
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"path\":\"a.rs\"}"}}]}}]}"#.to_string(),
            r#"{"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":7}}"#.to_string(),
        ];
        let (server, requests) = TestServer::start(vec![Response::Sse(chunks)]);
        let client = Client::new(ProviderConfig {
            base_url: server.url(),
            api_key: "test".into(),
            ..ProviderConfig::default()
        });
        let cancel = AtomicBool::new(false);
        let mut streamed = String::new();
        let completion = client
            .chat_stream("system", &[Message::user("hi")], &cancel, &mut |delta| {
                streamed.push_str(delta)
            })
            .unwrap();
        assert_eq!(completion.text, "Let me look.");
        assert_eq!(streamed, "Let me look.");
        assert_eq!(completion.tool_calls.len(), 1);
        assert_eq!(completion.tool_calls[0].name, "read");
        assert_eq!(completion.tool_calls[0].id, "call_1");
        assert_eq!(completion.tool_calls[0].arguments["file_path"], "a.rs");
        assert_eq!(completion.prompt_tokens, 11);
        assert_eq!(completion.completion_tokens, 7);
        let body: Value = serde_json::from_str(&requests.recv().unwrap()).unwrap();
        assert_eq!(body["stream"], json!(true));
        assert!(body["tools"].as_array().unwrap().len() >= 5);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"], "hi");
    }

    #[test]
    fn provider_errors_surface_with_the_status() {
        let (server, _requests) =
            TestServer::start(vec![Response::Status(401, r#"{"error":"bad key"}"#.into())]);
        let client = Client::new(ProviderConfig {
            base_url: server.url(),
            ..ProviderConfig::default()
        });
        let cancel = AtomicBool::new(false);
        let error = client
            .chat_stream("s", &[], &cancel, &mut |_| {})
            .unwrap_err();
        assert!(error.contains("401"), "{error}");
        assert!(error.contains("bad key"), "{error}");
    }

    #[test]
    fn fill_in_the_middle_returns_the_text() {
        let reply = r#"{"choices":[{"text":"number_of_items();"}]}"#.to_string();
        let (server, requests) = TestServer::start(vec![Response::Json(reply)]);
        let client = Client::new(ProviderConfig {
            base_url: server.url(),
            ..ProviderConfig::default()
        });
        let cancel = AtomicBool::new(false);
        let text = client.complete("let n = ", "\n", &cancel).unwrap();
        assert_eq!(text, "number_of_items();");
        let body: Value = serde_json::from_str(&requests.recv().unwrap()).unwrap();
        assert_eq!(body["prompt"], "let n = ");
        assert_eq!(body["suffix"], "\n");
    }
}
