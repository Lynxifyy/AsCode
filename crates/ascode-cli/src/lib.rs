//! `ascode` command-line front end: highlighting, search, tree, git status,
//! document inspection and a buffer benchmark. The GUI build reuses the same
//! crates; this binary keeps the core usable on servers and in CI.

use std::path::{Path, PathBuf};

use ascode_config::Settings;
use ascode_syntax::{Highlighter, Theme, TokenKind};
use ascode_text::{ops, Position, TextBuffer};
use ascode_workspace::{SearchOptions, TreeOptions};

pub fn run(args: impl Iterator<Item = String>) -> i32 {
    let args: Vec<String> = args.collect();
    if args.is_empty() {
        print_help();
        return 0;
    }
    match args[0].as_str() {
        "--version" | "-V" | "version" => {
            println!(
                "ascode {} ({} {})",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH
            );
            0
        }
        "--help" | "-h" | "help" => {
            print_help();
            0
        }
        "highlight" => match args.get(1) {
            Some(path) => highlight(Path::new(path)),
            None => usage("highlight <file>"),
        },
        "search" => match (args.get(1), args.get(2)) {
            (Some(query), root) => search(query, root.map(Path::new).unwrap_or(Path::new("."))),
            _ => usage("search <query> [path]"),
        },
        "tree" => tree(args.get(1).map(Path::new).unwrap_or(Path::new("."))),
        "status" => status(args.get(1).map(Path::new).unwrap_or(Path::new("."))),
        "ai" => match args.get(1) {
            Some(prompt) => ai(prompt, args.get(2).map(Path::new).unwrap_or(Path::new("."))),
            None => usage("ai <prompt> [path]"),
        },
        "info" => match args.get(1) {
            Some(path) => info(Path::new(path)),
            None => usage("info <file>"),
        },
        "ext" => match args.get(1).map(String::as_str) {
            Some("list") => ext_list(),
            Some("install") => match args.get(2) {
                Some(path) => ext_install(Path::new(path)),
                None => usage("ext install <file.vsix>"),
            },
            Some("run") => match args.get(2) {
                Some(command) => ext_run(command),
                None => usage("ext run <command>"),
            },
            _ => usage("ext <list|install|run>"),
        },
        "presence-bridge" => presence_bridge(args.get(1).map(String::as_str)),
        "presence" => match (args.get(1), args.get(2)) {
            (Some(command), file) if command == "describe" => {
                presence_describe(file.map(String::as_str))
            }
            _ => usage("presence <describe> [file]"),
        },
        "bench" => bench(),
        other => {
            eprintln!("unknown command `{other}`");
            print_help();
            2
        }
    }
}

fn extensions_dir() -> std::path::PathBuf {
    ascode_platform::PlatformPaths::resolve().extensions_dir()
}

fn ext_list() -> i32 {
    let dir = extensions_dir();
    let installed = ascode_ext::scan(&dir);
    if installed.is_empty() {
        println!("no extensions installed in {}", dir.display());
        return 0;
    }
    for extension in installed {
        println!(
            "{}  {}  {}",
            extension.manifest.id(),
            extension.manifest.version,
            extension.root.display()
        );
    }
    0
}

fn ext_run(command: &str) -> i32 {
    let dir = extensions_dir();
    let mut runtime = match ascode_ext::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("cannot start the extension host: {error}");
            return 1;
        }
    };
    for extension in ascode_ext::scan(&dir) {
        if let Err(error) = runtime.activate(&extension) {
            eprintln!("{} failed to activate: {error}", extension.manifest.id());
        }
    }
    let outcome = runtime.run(command);
    for line in runtime.take_log() {
        println!("{}", line.trim_end());
    }
    match outcome {
        ascode_ext::runtime::Outcome::Ran => 0,
        ascode_ext::runtime::Outcome::Unknown => {
            eprintln!("no installed extension registered `{command}`");
            1
        }
        ascode_ext::runtime::Outcome::Failed => 1,
    }
}

fn ext_install(vsix: &Path) -> i32 {
    let dir = extensions_dir();
    if let Err(error) = std::fs::create_dir_all(&dir) {
        eprintln!("cannot create {}: {error}", dir.display());
        return 1;
    }
    match ascode_ext::install_vsix(vsix, &dir) {
        Ok(installed) => {
            println!(
                "installed {} {} into {}",
                installed.manifest.id(),
                installed.manifest.version,
                installed.root.display()
            );
            let commands = installed.manifest.contributes.commands.len();
            if commands > 0 {
                println!("{commands} command(s) contributed");
            }
            0
        }
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

/// Run the LAN bridge so a phone running AsCode can show presence on this
/// machine's Discord client.
fn presence_bridge(address: Option<&str>) -> i32 {
    let settings = Settings::defaults();
    let config = ascode_presence::PresenceConfig::from_settings(&settings);
    let listen = address.unwrap_or("127.0.0.1:6466").to_string();
    if !config.application_id.trim().is_empty() {
        println!("application id: {}", config.application_id);
    }
    let server = match ascode_presence::bridge::BridgeServer::bind(&listen) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("cannot listen on {listen}: {error}");
            return 1;
        }
    };
    println!("presence bridge listening on {listen}; press Ctrl-C to stop");
    let transport = ascode_presence::ipc::DiscordIpc::new(config.application_id.clone());
    server.serve(Box::new(transport));
    0
}

/// Print what Discord would be told for a file, without sending anything.
fn presence_describe(file: Option<&str>) -> i32 {
    let settings = Settings::defaults();
    let config = ascode_presence::PresenceConfig::from_settings(&settings);
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut snapshot =
        ascode_presence::PresenceSnapshot::new(ascode_presence::ActivityState::Active, started);
    if let Some(file) = file {
        let path = Path::new(file);
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let language = ascode_syntax::language_id_for_path(file);
        snapshot.file_name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        snapshot.file_path_rel = Some(file.to_string());
        snapshot.language_id = Some(language.as_str().to_string());
        snapshot.line_count = Some(text.lines().count());
        snapshot.cursor_line = Some(1);
        snapshot.cursor_col = Some(1);
    }
    snapshot.workspace_name = std::env::current_dir()
        .ok()
        .and_then(|dir| dir.file_name().map(|n| n.to_string_lossy().into_owned()));
    match ascode_presence::describe(&snapshot, &config) {
        Some(activity) => {
            let payload = activity.to_payload();
            println!(
                "{}",
                serde_json::to_string_pretty(&payload).unwrap_or_default()
            );
            0
        }
        None => {
            eprintln!("presence is off (set discord.applicationId in settings.json)");
            1
        }
    }
}

fn usage(line: &str) -> i32 {
    eprintln!("usage: ascode {line}");
    2
}

fn print_help() {
    println!(
        "ascode {}\n\n\
         USAGE:\n  ascode <command> [args]\n\n\
         COMMANDS:\n  \
         highlight <file>     print a file with ANSI syntax colours\n  \
         presence describe [file]  print the Discord activity for a file\n  \
         presence-bridge [addr]    relay presence to this machine's Discord\n  \
         search <query> [dir] literal search across a tree\n  \
         tree [dir]           print the file tree\n  \
         status [dir]         git status summary\n  \
         ai <prompt> [dir]    run the AI agent on a workspace (needs a provider)\n  \
         info <file>          document statistics\n  \
         bench                run the buffer benchmark\n  \
         ext list             list installed extensions\n  \
         ext install <vsix>   install a VS Code extension package\n  \
         ext run <command>    run a command an extension registered\n  \
         version              print version",
        env!("CARGO_PKG_VERSION")
    );
}

/// Run one agent turn in the terminal. Deltas stream to stdout, tool activity
/// goes to stderr so `ascode ai ... > patch.md` stays clean, and a destructive
/// tool waits for `y`/`n` on stdin unless `a` was given.
fn ai(prompt: &str, root: &Path) -> i32 {
    use std::io::Write;
    let config = ascode_ai::ProviderConfig::from_env();
    if !config.configured() {
        eprintln!(
            "no provider configured: set ASCODE_AI_API_KEY (and optionally \
             ASCODE_AI_BASE_URL, ASCODE_AI_MODEL)"
        );
        return 2;
    }
    let mut agent = ascode_ai::Agent::new(ascode_ai::Client::new(config), root);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let mut approved_all = false;
    let result = agent.run_turn(
        prompt,
        &cancel,
        &mut |event| match event {
            ascode_ai::AgentEvent::Delta(text) => {
                print!("{text}");
                let _ = std::io::stdout().flush();
            }
            ascode_ai::AgentEvent::ToolDone { call, outcome } => {
                eprintln!(
                    "\n[{} {}]",
                    call.name,
                    if outcome.error { "failed" } else { "ok" }
                );
            }
            ascode_ai::AgentEvent::Error(message) => eprintln!("\n! {message}"),
            _ => {}
        },
        &mut |call| {
            if approved_all {
                return ascode_ai::Approval::Allow;
            }
            eprint!("\nallow `{}` with {}? [y/N/a] ", call.name, call.arguments);
            let _ = std::io::stderr().flush();
            let mut answer = String::new();
            if std::io::stdin().read_line(&mut answer).is_err() {
                return ascode_ai::Approval::Deny;
            }
            match answer.trim().to_ascii_lowercase().as_str() {
                "y" | "yes" => ascode_ai::Approval::Allow,
                "a" | "all" => {
                    approved_all = true;
                    ascode_ai::Approval::Allow
                }
                _ => ascode_ai::Approval::Deny,
            }
        },
    );
    match result {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

fn read_document(path: &Path) -> Result<String, String> {
    ascode_platform::read_text(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn highlight(path: &Path) -> i32 {
    let Ok(text) = read_document(path) else {
        eprintln!("cannot read {}", path.display());
        return 1;
    };
    let settings = Settings::defaults();
    let theme = Theme::by_name(&settings.theme_name());
    let mut highlighter = Highlighter::for_path(&path.to_string_lossy());
    let lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
    for (index, tokenized) in highlighter.tokenize_all(&lines, 0).iter().enumerate() {
        print!("\x1b[38;2;{}m", rgb(&theme.style(TokenKind::Plain).color));
        for token in &tokenized.tokens {
            let style = theme.style(token.kind);
            let (r, g, b) = parse_hex(&style.color).unwrap_or((212, 212, 212));
            print!(
                "\x1b[38;2;{r};{g};{b}m{}{}",
                if style.bold { "\x1b[1m" } else { "" },
                token.text
            );
            print!(
                "\x1b[0m\x1b[38;2;{}m",
                rgb(&theme.style(TokenKind::Plain).color)
            );
        }
        println!("\x1b[0m");
        let _ = index;
    }
    0
}

fn rgb(color: &str) -> String {
    match parse_hex(color) {
        Some((r, g, b)) => format!("{r};{g};{b}"),
        None => "212;212;212".to_string(),
    }
}

fn parse_hex(color: &str) -> Option<(u8, u8, u8)> {
    let hex = color.strip_prefix('#')?;
    if hex.len() < 6 {
        return None;
    }
    Some((
        u8::from_str_radix(&hex[0..2], 16).ok()?,
        u8::from_str_radix(&hex[2..4], 16).ok()?,
        u8::from_str_radix(&hex[4..6], 16).ok()?,
    ))
}

fn search(query: &str, root: &Path) -> i32 {
    let options = SearchOptions::default();
    match ascode_workspace::search(root, query, &options) {
        Ok(matches) => {
            for m in &matches {
                println!(
                    "{}:{}:{}: {}",
                    m.path.display(),
                    m.line + 1,
                    m.column + 1,
                    m.preview
                );
            }
            println!("\n{} match(es)", matches.len());
            0
        }
        Err(e) => {
            eprintln!("search failed: {e}");
            1
        }
    }
}

fn tree(root: &Path) -> i32 {
    let options = TreeOptions {
        excludes: Settings::defaults().file_excludes(),
        ..Default::default()
    };
    match ascode_workspace::file_tree(root, &options) {
        Ok(tree) => {
            print_tree(&tree, 0);
            0
        }
        Err(e) => {
            eprintln!("cannot read {}: {e}", root.display());
            1
        }
    }
}

fn print_tree(entry: &ascode_workspace::TreeEntry, depth: usize) {
    let indent = "  ".repeat(depth);
    if depth > 0 {
        println!(
            "{indent}{}{}",
            entry.name,
            if entry.is_dir { "/" } else { "" }
        );
    }
    for child in &entry.children {
        print_tree(child, depth + 1);
    }
}

fn status(root: &Path) -> i32 {
    match ascode_workspace::git_status(root) {
        Ok(entries) => {
            for entry in &entries {
                let mark = match entry.change {
                    ascode_workspace::GitChange::Modified => "M",
                    ascode_workspace::GitChange::Added => "A",
                    ascode_workspace::GitChange::Deleted => "D",
                    ascode_workspace::GitChange::Renamed => "R",
                    ascode_workspace::GitChange::Untracked => "?",
                    ascode_workspace::GitChange::Conflicted => "U",
                };
                println!(
                    "{mark} {} {}",
                    if entry.staged { "staged  " } else { "unstaged" },
                    entry.path
                );
            }
            0
        }
        Err(e) => {
            eprintln!("git status failed: {e}");
            1
        }
    }
}

fn info(path: &Path) -> i32 {
    let Ok(text) = read_document(path) else {
        eprintln!("cannot read {}", path.display());
        return 1;
    };
    let mut buffer = TextBuffer::new(&text);
    let highlighter = Highlighter::for_path(&path.to_string_lossy());
    let language = highlighter.language_id();
    let words: usize = text.split_whitespace().count();
    let longest = text.lines().map(|l| l.chars().count()).max().unwrap_or(0);
    buffer.set_cursors(ascode_text::CursorSet::single(
        ascode_text::Selection::cursor(Position::new(0, 0)),
    ));
    let cursors = buffer.cursors().clone();
    ops::toggle_comment(&mut buffer, &cursors, highlighter.line_comment());
    let commented = buffer.text() != text;
    buffer.undo();
    println!("path:      {}", path.display());
    println!("language:  {}", language.as_str());
    println!("bytes:     {}", text.len());
    println!("lines:     {}", text.lines().count());
    println!("words:     {words}");
    println!("longest:   {longest} chars");
    println!("comment:   {}", highlighter.line_comment());
    println!("commented: {commented}");
    0
}

fn bench() -> i32 {
    let text = "fn main() {\n    println!(\"hello\");\n}\n".repeat(4000);
    let start = std::time::Instant::now();
    let mut buffer = TextBuffer::new(&text);
    let open = start.elapsed();
    let start = std::time::Instant::now();
    for i in 0..2000 {
        let line = (i * 7) % 4000;
        buffer.insert(Position::new(line as u32, 0), "// edit\n");
    }
    let edits = start.elapsed();
    let start = std::time::Instant::now();
    for _ in 0..2000 {
        buffer.undo();
    }
    let undo = start.elapsed();
    let start = std::time::Instant::now();
    let lines: Vec<String> = buffer.text().lines().map(|l| l.to_string()).collect();
    let mut highlighter = Highlighter::for_path("bench.rs");
    let tokenized = highlighter.tokenize_all(&lines, 0);
    let highlight = start.elapsed();
    println!(
        "document:   {} bytes, {} lines",
        buffer.len_bytes(),
        buffer.line_count()
    );
    println!("open:       {:?}", open);
    println!("2000 edits: {:?} ({:?}/edit)", edits, edits / 2000);
    println!("2000 undos: {:?}", undo);
    println!(
        "highlight:  {:?} ({} tokens)",
        highlight,
        tokenized.iter().map(|t| t.tokens.len()).sum::<usize>()
    );
    0
}

/// Convenience for embedding: open a file into a buffer with settings applied.
pub fn load(path: &Path) -> Result<(TextBuffer, PathBuf), String> {
    let text = ascode_platform::read_text(path).map_err(|e| e.to_string())?;
    Ok((TextBuffer::new(&text), path.to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_command_succeeds() {
        assert_eq!(run(["version".to_string()].into_iter()), 0);
    }

    #[test]
    fn unknown_command_exits_two() {
        assert_eq!(run(["nope".to_string()].into_iter()), 2);
    }

    #[test]
    fn hex_colours_parse() {
        assert_eq!(parse_hex("#1e1e1e"), Some((30, 30, 30)));
        assert_eq!(parse_hex("bad"), None);
    }

    #[test]
    fn bench_runs_without_panicking() {
        assert_eq!(run(["bench".to_string()].into_iter()), 0);
    }
}
