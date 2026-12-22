//! The AI backend: an OpenAI-compatible client, a workspace-confined tool set
//! and the loop that runs them.
//!
//! There is no UI here and no global state. A caller supplies the provider
//! configuration, the workspace root, a cancellation flag and two callbacks
//! (events, tool approvals), which is what lets the editor panel and the CLI
//! share one implementation.

pub mod agent;
pub mod message;
pub mod prompt;
pub mod provider;
pub mod tools;

#[cfg(test)]
mod testserver;

pub use agent::{Agent, AgentEvent, Approval};
pub use message::{Message, Role, ToolCall};
pub use prompt::system_prompt;
pub use provider::{Client, Completion, ProviderConfig};
pub use tools::{is_sensitive, ToolOutcome, ToolSpec};
