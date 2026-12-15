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
        "parity" => parity(),
        "android" => android(),
        "help" | "--help" | "-h" => {
            println!("cargo xtask <task>\n\n  loc      enforce the {RUST_SHARE_TARGET}% Rust share gate\n  parity   compare Rust crates against the vendored vscode reference\n  android  print the Android build commands");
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
const AREAS: &[(&str, &str, &[&str])] = &[
    ("base", "src/vs/base", &["ascode-text", "ascode-platform"]),
    (
        "editor",
        "src/vs/editor",
        &["ascode-ui", "ascode-text", "ascode-syntax"],
    ),
    (
        "platform",
        "src/vs/platform",
        &[
            "ascode-config",
            "ascode-lsp",
            "ascode-terminal",
            "ascode-ext",
            "ascode-platform",
        ],
    ),
    (
        "workbench",
        "src/vs/workbench",
        &[
            "ascode-ui",
            "ascode-commands",
            "ascode-keymap",
            "ascode-workspace",
            "ascode-ext",
        ],
    ),
];

fn parity() -> i32 {
    let root = root();
    let reference = root.join("reference/vscode");
    if !reference.is_dir() {
        eprintln!("reference/vscode is missing; clone it with:\n  git clone --depth 1 https://github.com/microsoft/vscode reference/vscode");
        return 1;
    }
    let mut our: BTreeMap<&str, usize> = BTreeMap::new();
    visit(&root.join("crates"), &mut |path| {
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            return;
        }
        let crate_name = path
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .find(|c| c.starts_with("ascode-"))
            .unwrap_or_default();
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Some(key) = AREAS
                .iter()
                .find(|(_, _, crates)| crates.contains(&crate_name.as_str()))
                .map(|(name, _, _)| *name)
            {
                *our.entry(key).or_default() += text.lines().count();
            }
        }
    });

    println!(
        "{:<10} {:>12} {:>10} {:>9}",
        "area", "vscode LOC", "rust LOC", "ratio"
    );
    let mut upstream_total = 0usize;
    let mut ours_total = 0usize;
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
        let ours = our.get(name).copied().unwrap_or(0);
        upstream_total += upstream;
        ours_total += ours;
        let ratio = if upstream == 0 {
            0.0
        } else {
            ours as f64 * 100.0 / upstream as f64
        };
        println!(
            "{:<10} {:>12} {:>10} {:>8.2}%",
            name,
            upstream,
            ours,
            ratio.min(999.0)
        );
    }
    println!(
        "\nLOC ratio against upstream: {:.2}% ({} of {} upstream lines replaced by Rust)",
        ours_total as f64 * 100.0 / upstream_total.max(1) as f64,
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
