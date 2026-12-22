# The AI backend

AsCode ships its own agent. There is no extension to install and no daemon: the
editor, the `ascode ai` command and (if you want) a local model server all speak
the same OpenAI-compatible HTTP API through `ascode-ai`.

## What is in the box

| Piece | Where | What it does |
|---|---|---|
| Provider client | `ascode-ai/src/provider.rs` | Streaming `chat/completions` with tool calls, plus the `completions` fill-in-the-middle endpoint for inline suggestions |
| Tools | `ascode-ai/src/tools.rs` | `read`, `write`, `edit`, `ls`, `glob`, `grep`, `bash`, confined to the workspace |
| Agent loop | `ascode-ai/src/agent.rs` | Ask, run the tools that come back, feed the results in, stop when the model stops calling tools |
| System prompt | `ascode-ai/src/prompt.rs` | Role, tool protocol, workspace language mix, and the repository's `AGENTS.md` |
| Chat panel | `ascode-gui/src/ai.rs` | Transcript, streaming text, tool cards, Allow/Deny, auto-approve, token counts |
| Headless use | `ascode-cli` | `ascode ai "prompt" [dir]` with `y`/`n`/`a` on stdin for sensitive tools |

## Configuration

Environment (checked first) or `settings.json`:

| Environment | `settings.json` | Default |
|---|---|---|
| `ASCODE_AI_BASE_URL`, `OPENAI_BASE_URL` | `ai.baseUrl` | `https://api.openai.com/v1` |
| `ASCODE_AI_API_KEY`, `OPENAI_API_KEY` | `ai.apiKey` | empty |
| `ASCODE_AI_MODEL`, `OPENAI_MODEL` | `ai.model` | `gpt-4o-mini` |

Any server that speaks `/v1/chat/completions` works, so `ai.baseUrl` can point at
OpenRouter, vLLM, llama.cpp's server or an in-house gateway. A `127.0.0.1` or
`localhost` base URL is treated as configured without a key.

Inline suggestions ask on idle when `ai.inlineSuggestions` is `true`; the
palette command `AI: Suggest Inline Completion` asks once.

## How a turn runs

1. The editor thread spawns a worker (`ascode-ai-turn`) and returns to drawing
   frames. Nothing blocks the UI.
2. The worker streams the completion; text deltas, tool starts and tool results
   travel to the panel over an `mpsc` channel and are folded into the transcript
   as they arrive.
3. When the model asks for a tool that writes or runs something (`write`,
   `edit`, `bash`), the worker raises `ApprovalRequested` and blocks until the
   panel answers or ten minutes pass. `read`, `ls`, `glob` and `grep` run
   without asking; they cannot change anything.
4. The result is truncated to 30,000 characters, appended to the transcript and
   the model is asked again. The loop stops on a turn with no tool calls, at 24
   steps, or when the user presses Stop.

The CLI runs the same loop with stdout for the answer and stderr for tool
activity, so `ascode ai "explain the diff" > notes.md` stays clean.

## Safety

- **Path confinement.** Every path argument is normalized and must stay inside
  the workspace root; `../` and absolute paths outside it are refused before a
  file or a command is touched.
- **Approvals.** The three destructive tools ask first, in the panel or on
  stdin. Auto-approve is an explicit toggle, per session.
- **Output caps.** Tool output and the prompt window are bounded, so one large
  file cannot crowd out the conversation.
- **No secrets in the prompt.** The system prompt contains the workspace path,
  language counts and `AGENTS.md`; it never reads credential files on its own.
  The API key is only used in the `Authorization` header.

## Tests

`crates/ascode-ai` runs against a real socket. `testserver.rs` is a scripted
HTTP/1.1 server (SSE, JSON and error statuses) that captures the request bodies,
so the streaming parser, tool-call assembly, provider errors, the agent loop,
the approval path and the stop conditions are all covered without mocking
`ureq`:

```sh
cargo test -p ascode-ai
```

The GUI and CLI tests cover the panel state machine (event folding, decisions,
errors) and ghost-text staleness; they never open a socket.
