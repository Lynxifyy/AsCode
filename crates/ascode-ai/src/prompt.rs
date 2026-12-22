//! The system prompt: who the agent is, what it may do, and enough context
//! about the workspace to start without a round of `ls`.

use std::path::Path;

use crate::tools;

pub fn system_prompt(workspace: &Path, repo: Option<&str>, extra: &str) -> String {
    let extra = if extra.trim().is_empty() {
        String::new()
    } else {
        format!("\n# User instructions\n{}\n", extra.trim())
    };
    let repo_line = match repo.map(str::trim).filter(|repo| !repo.is_empty()) {
        Some(repo) => format!("- Git repository: {repo}\n"),
        None => String::new(),
    };
    format!(
        r#"You are the AsCode coding agent, working inside the user's editor. You help them understand, change and ship the code they have open.

# How you work
- Explore before editing: `ls`, `glob` and `grep` first, then `read` the files that matter.
- Prefer `edit` for small precise changes and `write` only for new files or full rewrites.
- Never invent file contents, command output or API results. If a tool fails, say so and try another approach.
- Stay inside the workspace. Do not run destructive commands.
- Match the project's existing style. Do not add comments that restate the code.
- After changes, verify with a build, a test or at least a syntax check when one is available.
- If a request is ambiguous, make the smallest reasonable assumption and state it.

# Tool protocol
Call tools through the native tool-calling interface when it is available. If it is not, emit one JSON object per fenced `tool` block:

```tool
{{"name": "read", "arguments": {{"file_path": "src/main.rs"}}}}
```

One call per block, valid JSON, no prose inside the block. Wait for the result before assuming success.

# Tools
{tools}
{extra}
# Workspace
- Root: {root}
- Files by language: {hints}
{repo_line}{agents}
"#,
        tools = tools::prompt_catalog(),
        extra = extra,
        root = workspace.display(),
        hints = tools::language_hints(workspace),
        repo_line = repo_line,
        agents = project_instructions(workspace),
    )
}

/// `AGENTS.md` is the repository's own instruction sheet; the agent reads it
/// like any other contributor would.
fn project_instructions(workspace: &Path) -> String {
    for name in ["AGENTS.md", "CLAUDE.md", ".cursorrules"] {
        let path = workspace.join(name);
        if let Ok(text) = std::fs::read_to_string(&path) {
            let excerpt: String = text.chars().take(2_000).collect();
            return format!("\n# Project instructions ({name})\n{excerpt}\n");
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_names_the_workspace_and_the_tools() {
        let dir =
            std::env::temp_dir().join(format!("ascode-ai-prompt-{}", crate::message::next_id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.join("AGENTS.md"), "Run cargo test before committing.\n").unwrap();
        let prompt = system_prompt(&dir, Some("Lynxifyy/AsCode"), "Be brief.");
        assert!(prompt.contains(&dir.display().to_string()));
        assert!(prompt.contains("`read`"));
        assert!(prompt.contains("Rust (1 files)"));
        assert!(prompt.contains("Lynxifyy/AsCode"));
        assert!(prompt.contains("Run cargo test before committing."));
        assert!(prompt.contains("Be brief."));
        std::fs::remove_dir_all(dir).ok();
    }
}
