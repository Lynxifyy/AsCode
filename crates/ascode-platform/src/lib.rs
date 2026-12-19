//! Platform abstraction: directories, atomic file writes, clipboard.
//!
//! Desktop uses the XDG/macOS/Windows conventions; Android maps both storage
//! modes onto the app sandbox because scoped storage forbids arbitrary paths.

pub mod events;
pub mod fs;

pub use events::{EventBus, WorkspaceEvent};
pub use fs::{FileMeta, FileSystem, FsEntry, LocalFs};

use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformKind {
    Linux,
    MacOs,
    Windows,
    Android,
}

impl PlatformKind {
    pub fn current() -> Self {
        if cfg!(target_os = "android") {
            PlatformKind::Android
        } else if cfg!(target_os = "macos") {
            PlatformKind::MacOs
        } else if cfg!(target_os = "windows") {
            PlatformKind::Windows
        } else {
            PlatformKind::Linux
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformPaths {
    pub kind: PlatformKind,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl PlatformPaths {
    /// Resolve paths from the environment, honouring `ASCODE_CONFIG_DIR` and
    /// `ASCODE_DATA_DIR` overrides (used by tests and portable installs).
    pub fn resolve() -> Self {
        let kind = PlatformKind::current();
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        let (config_dir, data_dir, cache_dir) = match kind {
            PlatformKind::MacOs => (
                home.join("Library/Application Support/AsCode"),
                home.join("Library/Application Support/AsCode"),
                home.join("Library/Caches/AsCode"),
            ),
            PlatformKind::Windows => {
                let appdata = std::env::var_os("APPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join("AppData/Roaming"));
                let local = std::env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join("AppData/Local"));
                (
                    appdata.join("AsCode"),
                    appdata.join("AsCode"),
                    local.join("AsCode/Cache"),
                )
            }
            PlatformKind::Android => {
                let data = std::env::var_os("ASCODE_DATA_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("/data/data/dev.ascode/files"));
                (data.join("config"), data.clone(), data.join("cache"))
            }
            PlatformKind::Linux => (
                std::env::var_os("XDG_CONFIG_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(".config"))
                    .join("ascode"),
                std::env::var_os("XDG_DATA_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(".local/share"))
                    .join("ascode"),
                std::env::var_os("XDG_CACHE_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(".cache"))
                    .join("ascode"),
            ),
        };
        let config_dir = std::env::var_os("ASCODE_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or(config_dir);
        let data_dir = std::env::var_os("ASCODE_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or(data_dir);
        PlatformPaths {
            kind,
            config_dir,
            data_dir,
            cache_dir,
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    pub fn keybindings_file(&self) -> PathBuf {
        self.config_dir.join("keybindings.json")
    }

    pub fn extensions_dir(&self) -> PathBuf {
        self.data_dir.join("extensions")
    }

    pub fn state_file(&self) -> PathBuf {
        self.data_dir.join("state.json")
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for dir in [&self.config_dir, &self.data_dir, &self.cache_dir] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

/// Where the Android build keeps the user's workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AndroidStorage {
    /// Inside the app sandbox (default, no permissions needed).
    App,
    /// A user-picked tree through the Storage Access Framework.
    Shared,
}

impl AndroidStorage {
    pub fn parse(value: &str) -> Self {
        match value {
            "shared" | "saf" => AndroidStorage::Shared,
            _ => AndroidStorage::App,
        }
    }

    /// The root directory used for a workspace. `Shared` roots are resolved by
    /// the Android layer (SAF document ids); this returns the sandbox path.
    pub fn workspace_root(self, paths: &PlatformPaths) -> PathBuf {
        match self {
            AndroidStorage::App => paths.data_dir.join("workspace"),
            AndroidStorage::Shared => paths.data_dir.join("shared-workspace"),
        }
    }
}

/// Write a file atomically: temp file in the same directory, then rename.
pub fn write_atomic(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!(
        ".{}.tmp{}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(contents)?;
        file.sync_all()?;
    }
    std::fs::rename(&temp, path)?;
    Ok(())
}

/// Read a text file, refusing files that look binary.
pub fn read_text(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    if bytes.iter().take(1024).any(|b| *b == 0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "binary file",
        ));
    }
    String::from_utf8(bytes).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// Convert a filesystem path to a `file://` URI, percent-encoding reserved
/// characters so the same URI works in the LSP client and in the browser.
pub fn path_to_uri(path: &Path) -> String {
    let mut out = String::from("file://");
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|c| c.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    for component in absolute.to_string_lossy().replace('\\', "/").split('/') {
        if component.is_empty() {
            continue;
        }
        out.push('/');
        for byte in component.bytes() {
            let ch = byte as char;
            if ch.is_ascii_alphanumeric() || "-._~".contains(ch) {
                out.push(ch);
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    if out.len() == 7 {
        out.push('/');
    }
    out
}

pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut decoded = Vec::with_capacity(rest.len());
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    Some(PathBuf::from(String::from_utf8(decoded).ok()?))
}

/// Clipboard abstraction; the UI supplies a real implementation.
pub trait Clipboard {
    fn get_text(&mut self) -> Option<String>;
    fn set_text(&mut self, text: &str);
}

#[derive(Debug, Default)]
pub struct MemoryClipboard {
    text: Option<String>,
}

impl MemoryClipboard {
    pub fn new() -> Self {
        MemoryClipboard::default()
    }
}

impl Clipboard for MemoryClipboard {
    fn get_text(&mut self) -> Option<String> {
        self.text.clone()
    }

    fn set_text(&mut self, text: &str) {
        self.text = Some(text.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_contents() {
        let dir = std::env::temp_dir().join(format!("ascode-platform-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("nested/settings.json");
        write_atomic(&file, b"{\"a\":1}").unwrap();
        write_atomic(&file, b"{\"a\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"a\":2}");
        assert_eq!(std::fs::read_dir(dir.join("nested")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uri_roundtrip_encodes_spaces() {
        let path = Path::new("/tmp/my project/a.rs");
        let uri = path_to_uri(path);
        assert_eq!(uri, "file:///tmp/my%20project/a.rs");
        assert_eq!(uri_to_path(&uri).unwrap(), path);
    }

    #[test]
    fn android_storage_modes_pick_different_roots() {
        let paths = PlatformPaths {
            kind: PlatformKind::Android,
            config_dir: PathBuf::from("/data/config"),
            data_dir: PathBuf::from("/data/files"),
            cache_dir: PathBuf::from("/data/cache"),
        };
        assert_eq!(
            AndroidStorage::App.workspace_root(&paths),
            PathBuf::from("/data/files/workspace")
        );
        assert_eq!(
            AndroidStorage::parse("saf").workspace_root(&paths),
            PathBuf::from("/data/files/shared-workspace")
        );
    }

    #[test]
    fn clipboard_memory_impl_roundtrips() {
        let mut clipboard = MemoryClipboard::new();
        assert!(clipboard.get_text().is_none());
        clipboard.set_text("hi");
        assert_eq!(clipboard.get_text().as_deref(), Some("hi"));
    }

    #[test]
    fn settings_file_lives_in_config_dir() {
        let paths = PlatformPaths {
            kind: PlatformKind::Linux,
            config_dir: PathBuf::from("/home/u/.config/ascode"),
            data_dir: PathBuf::from("/home/u/.local/share/ascode"),
            cache_dir: PathBuf::from("/home/u/.cache/ascode"),
        };
        assert_eq!(
            paths.settings_file(),
            PathBuf::from("/home/u/.config/ascode/settings.json")
        );
        assert_eq!(
            paths.extensions_dir(),
            PathBuf::from("/home/u/.local/share/ascode/extensions")
        );
    }
}
