//! Repository tasks: the 96.2% Rust gate, parity reporting and release help.
//!
//! Run with `cargo xtask <task>`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The share of first-party code that must be Rust.
const RUST_SHARE_TARGET: f64 = 96.2;

fn main() {
    let mut args = std::env::args().skip(1);
    let task = args.next().unwrap_or_else(|| "help".to_string());
    let code = match task.as_str() {
        "loc" => loc(),
        "parity" => parity(&args.collect::<Vec<_>>()),
        "android" => android(),
        "help" | "--help" | "-h" => {
            println!("cargo xtask <task>\n\n  loc      enforce the {RUST_SHARE_TARGET}% Rust share gate\n  parity [--markdown]  compare Rust crates against the vendored vscode reference\n  android  print the Android build commands");
            0
        }
        other => {
            eprintln!("unknown task `{other}` (try `cargo xtask help`)");
            2
        }
    };
    std::process::exit(code);
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn skip_dir(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    matches!(
        name,
        "target"
            | "reference"
            | ".git"
            | "node_modules"
            | "build"
            | ".gradle"
            | "jniLibs"
            | ".openhands"
            | ".agents"
    )
}

/// (language, extensions) counted as first-party source.
const LANGUAGES: &[(&str, &[&str])] = &[
    ("Rust", &["rs"]),
    ("Kotlin", &["kt", "kts"]),
    ("Java", &["java"]),
    ("Gradle", &["gradle"]),
    ("XML", &["xml"]),
    ("Shell", &["sh", "bash"]),
    ("JavaScript", &["js", "mjs"]),
    ("TypeScript", &["ts", "tsx"]),
    ("Python", &["py"]),
];

fn loc() -> i32 {
    let root = root();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut files: BTreeMap<&str, usize> = BTreeMap::new();
    visit(&root, &mut |path| {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        for (language, extensions) in LANGUAGES {
            if extensions.contains(&ext) {
                if let Ok(text) = std::fs::read_to_string(path) {
                    *counts.entry(language).or_default() += text.lines().count();
                    *files.entry(language).or_default() += 1;
                }
            }
        }
    });

    let total: usize = counts.values().sum();
    if total == 0 {
        eprintln!("no source files found");
        return 1;
    }
    println!(
        "{:<12} {:>10} {:>8} {:>8}",
        "language", "lines", "files", "share"
    );
    for (language, lines) in &counts {
        println!(
            "{:<12} {:>10} {:>8} {:>7.2}%",
            language,
            lines,
            files.get(language).copied().unwrap_or(0),
            *lines as f64 * 100.0 / total as f64
        );
    }
    let rust = counts.get("Rust").copied().unwrap_or(0);
    let share = rust as f64 * 100.0 / total as f64;
    println!("\n{:<12} {:>10} {:>8}", "total", total, "");
    println!("Rust share: {share:.2}% (target {RUST_SHARE_TARGET:.2}%)");
    if share + 1e-9 < RUST_SHARE_TARGET {
        eprintln!("gate failed: Rust share is below {RUST_SHARE_TARGET:.2}%");
        return 1;
    }
    println!("gate passed");
    0
}

fn visit(dir: &Path, f: &mut impl FnMut(&Path)) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if skip_dir(&path) {
                continue;
            }
            visit(&path, f);
        } else {
            f(&path);
        }
    }
}

/// Areas of VS Code (upstream LOC) mapped to the AsCode crates that cover them.
///
/// Ownership is exclusive: every crate appears in exactly one area, so no line
/// is counted twice and none is silently dropped. `ascode-gui` carries both the
/// editor rendering and the workbench, and is attributed to the workbench.
const AREAS: &[(&str, &str, &[&str])] = &[
    ("base", "src/vs/base", &["ascode-text", "ascode-platform"]),
    ("editor", "src/vs/editor", &["ascode-ui", "ascode-syntax"]),
    (
        "platform",
        "src/vs/platform",
        &[
            "ascode-config",
            "ascode-lsp",
            "ascode-terminal",
            "ascode-auth",
            "ascode-android",
            "ascode-presence",
        ],
    ),
    (
        "workbench",
        "src/vs/workbench",
        &[
            "ascode-gui",
            "ascode-scm",
            "ascode-commands",
            "ascode-keymap",
            "ascode-workspace",
            "ascode-ext",
            "ascode-ai",
        ],
    ),
];

/// Crates that are tooling rather than a VS Code surface. Reported apart so the
/// mapped ratio stays comparable with upstream and nothing is hidden.
const TOOLING: &[&str] = &["ascode-cli", "ascode-testing"];

fn parity(args: &[String]) -> i32 {
    let markdown = args.iter().any(|a| a == "--markdown");
    let root = root();
    let reference = root.join("reference/vscode");
    if !reference.is_dir() {
        eprintln!("reference/vscode is missing; clone it with:\n  git clone --depth 1 https://github.com/microsoft/vscode reference/vscode");
        return 1;
    }
    let mut by_crate: BTreeMap<String, usize> = BTreeMap::new();
    visit(&root.join("crates"), &mut |path| {
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            return;
        }
        let Some(crate_name) = path
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .find(|c| c.starts_with("ascode-"))
        else {
            return;
        };
        if let Ok(text) = std::fs::read_to_string(path) {
            *by_crate.entry(crate_name).or_default() += text.lines().count();
        }
    });

    let mut unclassified: Vec<&str> = by_crate
        .keys()
        .map(String::as_str)
        .filter(|name| {
            !TOOLING.contains(name) && !AREAS.iter().any(|(_, _, crates)| crates.contains(name))
        })
        .collect();
    unclassified.sort_unstable();
    if !unclassified.is_empty() {
        eprintln!(
            "parity: these crates are in neither AREAS nor TOOLING, so their lines are not \
             counted anywhere: {unclassified:?}"
        );
        return 1;
    }

    let area_loc = |area: &str| -> usize {
        AREAS
            .iter()
            .find(|(name, _, _)| *name == area)
            .map(|(_, _, crates)| {
                crates
                    .iter()
                    .map(|c| by_crate.get(*c).copied().unwrap_or(0))
                    .sum()
            })
            .unwrap_or(0)
    };

    let mut upstream_total = 0usize;
    let mut ours_total = 0usize;
    let mut rows: Vec<(String, usize, usize)> = Vec::new();
    for (name, dir, _) in AREAS {
        let mut upstream = 0usize;
        visit(&reference.join(dir), &mut |path| {
            if matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("ts") | Some("js") | Some("css")
            ) {
                if let Ok(text) = std::fs::read_to_string(path) {
                    upstream += text.lines().count();
                }
            }
        });
        let ours = area_loc(name);
        upstream_total += upstream;
        ours_total += ours;
        rows.push((name.to_string(), upstream, ours));
    }

    let ratio = |upstream: usize, ours: usize| -> f64 {
        if upstream == 0 {
            0.0
        } else {
            (ours as f64 * 100.0 / upstream as f64).min(999.0)
        }
    };

    if markdown {
        println!("| Area | Upstream LOC | AsCode Rust LOC | Ratio |");
        println!("|---|---:|---:|---:|");
        for (name, upstream, ours) in &rows {
            println!(
                "| `src/vs/{name}` | {upstream} | {ours} | {:.2}% |",
                ratio(*upstream, *ours)
            );
        }
        println!(
            "| **total** | **{upstream_total}** | **{ours_total}** | **{:.2}%** |",
            ratio(upstream_total, ours_total)
        );
        return 0;
    }

    println!(
        "{:<12} {:>12} {:>10} {:>9}",
        "area", "vscode LOC", "rust LOC", "ratio"
    );
    for (name, upstream, ours) in &rows {
        println!(
            "{:<12} {:>12} {:>10} {:>8.2}%",
            name,
            upstream,
            ours,
            ratio(*upstream, *ours)
        );
    }
    let tooling: usize = TOOLING
        .iter()
        .map(|c| by_crate.get(*c).copied().unwrap_or(0))
        .sum();
    let all: usize = by_crate.values().sum();
    println!(
        "\n{:<12} {:>12} {:>10} {:>8.2}%",
        "mapped",
        upstream_total,
        ours_total,
        ratio(upstream_total, ours_total)
    );
    println!("{:<12} {:>12} {:>10}", "tooling", "-", tooling);
    println!("{:<12} {:>12} {:>10}", "all crates", "-", all);
    println!(
        "\nLOC ratio against upstream: {:.2}% ({} of {} upstream lines replaced by Rust)",
        ratio(upstream_total, ours_total),
        ours_total,
        upstream_total
    );
    println!("This is a code-volume indicator, not a feature-parity claim. See docs/parity.md.");
    0
}

fn android() -> i32 {
    println!(
        "Android build:\n  \
         export ANDROID_NDK_HOME=$ANDROID_HOME/ndk/27.2.12479018\n  \
         cargo xtask android-libs   # builds aarch64 + x86_64 cdylibs into android/app/src/main/jniLibs\n  \
         cd android && ./gradlew assembleDebug\n\n\
         CI runs the same steps in .github/workflows/android.yml and uploads the APK."
    );
    0
}
