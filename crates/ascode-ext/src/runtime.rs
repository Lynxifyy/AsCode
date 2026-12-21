//! Runs extension code.
//!
//! Extensions are CommonJS modules that call into a `vscode` object. The host
//! evaluates a prelude that defines that object, a `require` that resolves
//! relative paths, and a command registry; Rust only answers a handful of
//! questions (read this file, does it exist, log this line). Keeping the API in
//! JavaScript means the boundary does not have to be rebuilt every time the
//! surface grows.
//!
//! State lives in a thread-local keyed by a runtime id, because the host
//! callback is a plain function pointer with no captures.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use boa_engine::{js_string, Context, JsString, JsValue, NativeFunction, Source};

use crate::{ExtError, InstalledExtension};

/// A change an extension asked for, in line/column coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub start_line: u32,
    pub start_character: u32,
    pub end_line: u32,
    pub end_character: u32,
    pub text: String,
}

#[derive(Default)]
struct Shared {
    root: PathBuf,
    log: Vec<String>,
    registered: Vec<String>,
    edits: Vec<Edit>,
}

thread_local! {
    static HOSTS: RefCell<BTreeMap<u64, Shared>> = const { RefCell::new(BTreeMap::new()) };
    static NEXT_ID: RefCell<u64> = const { RefCell::new(0) };
}

/// What happened when a command ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Ran,
    Unknown,
    Failed,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Ran => "ok",
            Outcome::Unknown => "missing",
            Outcome::Failed => "error",
        }
    }
}

pub struct Runtime {
    id: u64,
    context: Context,
}

impl Runtime {
    pub fn new() -> Result<Self, ExtError> {
        let id = NEXT_ID.with(|next| {
            let mut next = next.borrow_mut();
            *next += 1;
            *next
        });
        HOSTS.with(|hosts| hosts.borrow_mut().insert(id, Shared::default()));

        let mut context = Context::default();
        context
            .register_global_builtin_callable(
                js_string!("__ascodeHost"),
                3,
                NativeFunction::from_fn_ptr(host_call),
            )
            .map_err(|e| ExtError::Parse(e.to_string()))?;
        Self { id, context }.eval(&prelude(id))
    }

    fn eval(mut self, code: &str) -> Result<Self, ExtError> {
        self.context
            .eval(Source::from_bytes(code))
            .map_err(|e| ExtError::Parse(format!("{e}")))?;
        Ok(self)
    }

    fn with_shared<T>(&self, f: impl FnOnce(&mut Shared) -> T) -> T {
        HOSTS.with(|hosts| {
            let mut hosts = hosts.borrow_mut();
            let state = hosts.entry(self.id).or_default();
            f(state)
        })
    }

    /// Point `require` at an extension's folder before loading it.
    pub fn set_root(&mut self, root: &Path) {
        let root = root.to_path_buf();
        self.with_shared(|state| state.root = root);
    }

    /// Load an extension's `main` and call its `activate`, if it has one.
    pub fn activate(&mut self, extension: &InstalledExtension) -> Result<String, ExtError> {
        self.set_root(&extension.root);
        let Some(main) = extension.main_path() else {
            return Ok("declarative-only".into());
        };
        if !main.is_file() {
            return Err(ExtError::Parse(format!("{} is missing", main.display())));
        }
        let code = format!(
            "__ascodeActivate({})",
            serde_json::to_string(&main.to_string_lossy()).unwrap_or_else(|_| "\"\"".into())
        );
        let value = self
            .context
            .eval(Source::from_bytes(&code))
            .map_err(|e| ExtError::Parse(format!("{e}")))?;
        Ok(value
            .to_string(&mut self.context)
            .map(|s| s.to_std_string_escaped())
            .unwrap_or_else(|_| "activated".into()))
    }

    /// Call a command an extension registered with `commands.registerCommand`.
    pub fn run(&mut self, command: &str) -> Outcome {
        let code = format!(
            "__ascodeRun({})",
            serde_json::to_string(command).unwrap_or_else(|_| "\"\"".into())
        );
        match self.context.eval(Source::from_bytes(&code)) {
            Ok(value) => {
                let text = value
                    .to_string(&mut self.context)
                    .map(|s| s.to_std_string_escaped())
                    .unwrap_or_default();
                match text.as_str() {
                    "ok" => Outcome::Ran,
                    "missing" => Outcome::Unknown,
                    _ => Outcome::Failed,
                }
            }
            Err(_) => Outcome::Failed,
        }
    }

    /// Show an extension what the editor is holding, as `window.activeTextEditor`.
    pub fn set_active_document(
        &mut self,
        path: &str,
        language: &str,
        text: &str,
    ) -> Result<(), ExtError> {
        let document = serde_json::json!({ "path": path, "language": language, "text": text });
        let code = format!("__ascodeSetDocument({document})");
        self.context
            .eval(Source::from_bytes(&code))
            .map(|_| ())
            .map_err(|e| ExtError::Parse(format!("{e}")))
    }

    /// Changes the extension made through `editor.edit`, oldest first.
    pub fn take_edits(&mut self) -> Vec<Edit> {
        self.with_shared(|state| std::mem::take(&mut state.edits))
    }

    /// Everything the extension logged or reported, oldest first.
    pub fn take_log(&mut self) -> Vec<String> {
        self.with_shared(|state| std::mem::take(&mut state.log))
    }

    pub fn log(&self) -> Vec<String> {
        self.with_shared(|state| state.log.clone())
    }

    /// Commands registered at runtime, which may exceed the manifest.
    pub fn registered(&self) -> Vec<String> {
        self.with_shared(|state| state.registered.clone())
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let id = self.id;
        HOSTS.with(|hosts| hosts.borrow_mut().remove(&id));
    }
}

fn host_call(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> boa_engine::JsResult<JsValue> {
    let id = args
        .first()
        .map(|value| value.to_number(context))
        .transpose()?
        .unwrap_or(0.0) as u64;
    let text = |index: usize, context: &mut Context| -> boa_engine::JsResult<String> {
        match args.get(index) {
            Some(value) => Ok(value.to_string(context)?.to_std_string_escaped()),
            None => Ok(String::new()),
        }
    };
    let op = text(1, context)?;
    let payload = text(2, context)?;

    let reply = HOSTS.with(|hosts| {
        let mut hosts = hosts.borrow_mut();
        let Some(state) = hosts.get_mut(&id) else {
            return String::new();
        };
        match op.as_str() {
            "read" => match resolve_inside(&state.root, &payload) {
                Some(path) => std::fs::read_to_string(path).unwrap_or_default(),
                None => String::new(),
            },
            "exists" => match resolve_inside(&state.root, &payload) {
                Some(path) if path.is_file() => "1".into(),
                _ => String::new(),
            },
            "register" => {
                state.registered.push(payload);
                String::new()
            }
            "edit" => {
                if let Ok(serde_json::Value::Array(ops)) =
                    serde_json::from_str::<serde_json::Value>(&payload)
                {
                    for op in ops {
                        let number =
                            |key: &str| op.get(key).and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                        state.edits.push(Edit {
                            start_line: number("sl"),
                            start_character: number("sc"),
                            end_line: number("el"),
                            end_character: number("ec"),
                            text: op
                                .get("text")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string(),
                        });
                    }
                }
                String::new()
            }
            "message" | "output" | "error" => {
                state.log.push(payload);
                String::new()
            }
            _ => String::new(),
        }
    });
    Ok(JsValue::from(JsString::from(reply)))
}

/// Absolute paths only, and only inside the extension folder.
fn resolve_inside(root: &Path, path: &str) -> Option<PathBuf> {
    let path = PathBuf::from(path);
    let path = if path.is_absolute() {
        path
    } else {
        root.join(path)
    };
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let joined = path.canonicalize().ok()?;
    joined.starts_with(&root).then_some(joined)
}

fn prelude(id: u64) -> String {
    format!(
        r#"(function () {{
  var __ascodeId = {id};
  var registry = Object.create(null);
  var modules = Object.create(null);
  var root = '/';

  function host(op, payload) {{
    return __ascodeHost(__ascodeId, op, payload);
  }}

  function normalize(path) {{
    var parts = String(path).split('/');
    var out = [];
    for (var i = 0; i < parts.length; i++) {{
      var part = parts[i];
      if (part === '' || part === '.') continue;
      if (part === '..') {{ out.pop(); continue; }}
      out.push(part);
    }}
    return '/' + out.join('/');
  }}

  function dirOf(path) {{
    var index = String(path).lastIndexOf('/');
    return index <= 0 ? '/' : String(path).slice(0, index);
  }}

  function resolve(dir, spec) {{
    var base = normalize(dir + '/' + spec);
    var candidates = [base, base + '.js', base + '.json', base + '/index.js'];
    for (var i = 0; i < candidates.length; i++) {{
      if (host('exists', candidates[i]) === '1') return candidates[i];
    }}
    return null;
  }}

  function requireFrom(dir, spec) {{
    if (spec === 'vscode') return globalThis.vscode;
    var resolved = resolve(dir, spec);
    if (!resolved) throw new Error("Cannot find module '" + spec + "'");
    return load(resolved);
  }}

  function load(path) {{
    if (modules[path]) return modules[path].exports;
    var module = {{ id: path, exports: {{}} }};
    modules[path] = module;
    var source = host('read', path);
    if (path.slice(-5) === '.json') {{
      module.exports = JSON.parse(source);
      return module.exports;
    }}
    var factory = eval('(function (module, exports, require, __filename, __dirname) {{\n' + source + '\n}})');
    factory(module, module.exports, function (spec) {{ return requireFrom(dirOf(path), spec); }}, path, dirOf(path));
    return module.exports;
  }}

  function disposable(fn) {{ return {{ dispose: fn || function () {{}} }}; }}

  var vscode = {{
    version: '1.0.0',
    commands: {{
      registerCommand: function (id, callback) {{
        registry[id] = callback;
        host('register', id);
        return disposable(function () {{ delete registry[id]; }});
      }},
      registerTextEditorCommand: function (id, callback) {{
        return vscode.commands.registerCommand(id, callback);
      }},
      executeCommand: function (id) {{
        var args = Array.prototype.slice.call(arguments, 1);
        var fn = registry[id];
        if (!fn) return Promise.reject(new Error('command not found: ' + id));
        try {{ return Promise.resolve(fn.apply(null, args)); }}
        catch (error) {{ host('error', String((error && error.stack) || error)); return Promise.reject(error); }}
      }},
      getCommands: function () {{ return Promise.resolve(Object.keys(registry)); }}
    }},
    window: {{
      showInformationMessage: function (message) {{ host('message', 'info: ' + message); return Promise.resolve(undefined); }},
      showWarningMessage: function (message) {{ host('message', 'warning: ' + message); return Promise.resolve(undefined); }},
      showErrorMessage: function (message) {{ host('message', 'error: ' + message); return Promise.resolve(undefined); }},
      showQuickPick: function () {{ return Promise.resolve(undefined); }},
      showInputBox: function () {{ return Promise.resolve(undefined); }},
      createOutputChannel: function (name) {{
        return {{
          name: name,
          append: function (text) {{ host('output', text); }},
          appendLine: function (text) {{ host('output', text + '\n'); }},
          replace: function (text) {{ host('output', text); }},
          clear: function () {{}},
          show: function () {{}},
          hide: function () {{}},
          dispose: function () {{}}
        }};
      }},
      activeTextEditor: undefined,
      visibleTextEditors: [],
      onDidChangeActiveTextEditor: function () {{ return disposable(); }},
      withProgress: function (options, task) {{ return Promise.resolve(task({{ report: function () {{}} }}, {{ isCancellationRequested: false }})); }},
      setStatusBarMessage: function (text) {{ host('message', 'status: ' + text); return disposable(); }}
    }},
    workspace: {{
      workspaceFolders: undefined,
      rootPath: undefined,
      name: undefined,
      getConfiguration: function () {{
        return {{
          get: function (key, fallback) {{ return fallback; }},
          has: function () {{ return false; }},
          update: function () {{ return Promise.resolve(); }},
          inspect: function () {{ return undefined; }}
        }};
      }},
      onDidChangeTextDocument: function () {{ return disposable(); }},
      onDidSaveTextDocument: function () {{ return disposable(); }},
      onDidOpenTextDocument: function () {{ return disposable(); }},
      onDidCloseTextDocument: function () {{ return disposable(); }},
      onDidChangeConfiguration: function () {{ return disposable(); }},
      onDidChangeWorkspaceFolders: function () {{ return disposable(); }},
      findFiles: function () {{ return Promise.resolve([]); }},
      asRelativePath: function (path) {{ return String(path); }},
      fs: {{
        readFile: function () {{ return Promise.reject(new Error('workspace.fs is not available')); }},
        writeFile: function () {{ return Promise.reject(new Error('workspace.fs is not available')); }}
      }}
    }},
    Uri: {{
      file: function (path) {{ return {{ scheme: 'file', fsPath: path, path: path, toString: function () {{ return 'file://' + path; }} }}; }},
      parse: function (value) {{ return {{ scheme: 'file', fsPath: String(value), path: String(value), toString: function () {{ return String(value); }} }}; }},
      joinPath: function (base) {{
        var parts = Array.prototype.slice.call(arguments, 1).map(function (part) {{ return part && part.path ? part.path : String(part); }});
        return vscode.Uri.file(normalize((base && base.path ? base.path : '') + '/' + parts.join('/')));
      }}
    }},
    env: {{ appName: 'AsCode', appHost: 'ascode', language: 'en', machineId: 'ascode', sessionId: 'ascode' }},
    EventEmitter: function () {{
      var listeners = [];
      this.event = function (listener) {{ listeners.push(listener); return disposable(); }};
      this.fire = function (value) {{ listeners.slice().forEach(function (listener) {{ listener(value); }}); }};
      this.dispose = function () {{ listeners.length = 0; }};
    }},
    Disposable: (function () {{
      function Disposable(fn) {{ this.dispose = fn || function () {{}}; }}
      Disposable.from = function () {{
        var items = Array.prototype.slice.call(arguments);
        return new Disposable(function () {{
          items.forEach(function (item) {{ if (item && item.dispose) item.dispose(); }});
        }});
      }};
      return Disposable;
    }})(),
    ThemeColor: function (id) {{ this.id = id; }},
    TreeItem: function (label) {{ this.label = label; }},
    TreeItemCollapsibleState: {{ None: 0, Collapsed: 1, Expanded: 2 }},
    StatusBarAlignment: {{ Left: 1, Right: 2 }},
    ViewColumn: {{ Active: -1, One: 1, Two: 2, Three: 3 }},
    ExtensionMode: {{ Production: 1, Development: 2, Test: 3 }},
    ExtensionKind: {{ UI: 1, Workspace: 2 }},
    Position: function (line, character) {{ this.line = line; this.character = character; }},
    Range: function (a, b, c, d) {{
      if (typeof a === 'number') {{ this.start = new vscode.Position(a, b); this.end = new vscode.Position(c, d); }}
      else {{ this.start = a; this.end = b; }}
    }},
    Selection: function (a, b, c, d) {{
      vscode.Range.call(this, a, b, c, d);
      this.anchor = this.start; this.active = this.end;
    }},
    Location: function (uri, range) {{ this.uri = uri; this.range = range; }},
    Diagnostic: function (range, message, severity) {{ this.range = range; this.message = message; this.severity = severity; }},
    DiagnosticSeverity: {{ Error: 0, Warning: 1, Information: 2, Hint: 3 }},
    languages: {{
      createDiagnosticCollection: function (name) {{
        return {{ name: name, set: function () {{}}, delete: function () {{}}, clear: function () {{}}, dispose: function () {{}} }};
      }},
      registerCompletionItemProvider: function () {{ return disposable(); }},
      registerHoverProvider: function () {{ return disposable(); }},
      registerCodeActionsProvider: function () {{ return disposable(); }},
      registerDocumentFormattingEditProvider: function () {{ return disposable(); }},
      createLanguageStatusItem: function (id) {{ return {{ id: id, dispose: function () {{}} }}; }}
    }}
  }};

  globalThis.vscode = vscode;
  globalThis.__ascodeCommands = registry;
  globalThis.__ascodeRequire = function (spec) {{ return requireFrom(root, spec); }};
  globalThis.__ascodeSetRoot = function (path) {{ root = path; }};

  globalThis.__ascodeActivate = function (mainPath) {{
    root = dirOf(mainPath);
    var module = load(mainPath);
    var activate = module && module.activate;
    if (typeof activate !== 'function') return 'no-activate';
    var context = {{
      subscriptions: [],
      extensionPath: root,
      extensionUri: vscode.Uri.file(root),
      asAbsolutePath: function (relative) {{ return normalize(root + '/' + relative); }},
      storageUri: vscode.Uri.file(root + '/.storage'),
      globalStorageUri: vscode.Uri.file(root + '/.storage'),
      logUri: vscode.Uri.file(root + '/.log'),
      extensionMode: 3,
      globalState: {{ get: function (key, fallback) {{ return fallback; }}, update: function () {{ return Promise.resolve(); }}, keys: function () {{ return []; }}, setKeysForSync: function () {{}} }},
      workspaceState: {{ get: function (key, fallback) {{ return fallback; }}, update: function () {{ return Promise.resolve(); }}, keys: function () {{ return []; }} }}
    }};
    globalThis.__ascodeContext = context;
    globalThis.__ascodeDeactivate = module.deactivate;
    var result = activate(context);
    if (result && typeof result.then === 'function') return 'activated';
    return 'activated';
  }};

  globalThis.__ascodeSetDocument = function (spec) {{
    var starts = [0];
    for (var i = 0; i < spec.text.length; i++) {{
      if (spec.text.charCodeAt(i) === 10) starts.push(i + 1);
    }}
    function lineEnd(index) {{
      var end = index + 1 < starts.length ? starts[index + 1] - 1 : spec.text.length;
      if (end > starts[index] && spec.text.charCodeAt(end - 1) === 13) end--;
      return end;
    }}
    function lineText(index) {{
      if (index < 0 || index >= starts.length) return '';
      return spec.text.slice(starts[index], lineEnd(index));
    }}
    function offsetAt(position) {{
      var line = Math.max(0, Math.min(position.line, starts.length - 1));
      var limit = lineEnd(line) - starts[line];
      return starts[line] + Math.max(0, Math.min(position.character, limit));
    }}
    function positionAt(offset) {{
      var value = Math.max(0, Math.min(offset, spec.text.length));
      var low = 0, high = starts.length - 1;
      while (low < high) {{
        var mid = Math.ceil((low + high) / 2);
        if (starts[mid] <= value) low = mid; else high = mid - 1;
      }}
      return new vscode.Position(low, value - starts[low]);
    }}
    var document = {{
      uri: vscode.Uri.file(spec.path),
      fileName: spec.path,
      languageId: spec.language,
      version: 1,
      isDirty: false,
      isUntitled: false,
      isClosed: false,
      eol: spec.text.indexOf('\r\n') >= 0 ? 2 : 1,
      lineCount: starts.length,
      getText: function (range) {{
        if (!range) return spec.text;
        return spec.text.slice(offsetAt(range.start), offsetAt(range.end));
      }},
      lineAt: function (line) {{
        var text = lineText(line);
        var firstNonWhitespace = 0;
        while (firstNonWhitespace < text.length && /\s/.test(text[firstNonWhitespace])) firstNonWhitespace++;
        return {{
          lineNumber: line,
          text: text,
          range: new vscode.Range(line, 0, line, text.length),
          rangeIncludingLineBreak: new vscode.Range(line, 0, line, text.length),
          firstNonWhitespaceCharacterIndex: firstNonWhitespace,
          isEmptyOrWhitespace: text.trim().length === 0
        }};
      }},
      positionAt: positionAt,
      offsetAt: offsetAt,
      getWordRangeAtPosition: function (position) {{
        var text = lineText(position.line);
        var start = position.character;
        while (start > 0 && /[A-Za-z0-9_$]/.test(text[start - 1])) start--;
        var end = position.character;
        while (end < text.length && /[A-Za-z0-9_$]/.test(text[end])) end++;
        if (end === start) return undefined;
        return new vscode.Range(position.line, start, position.line, end);
      }},
      validateRange: function (range) {{ return range; }},
      validatePosition: function (position) {{ return position; }},
      save: function () {{ return Promise.resolve(true); }}
    }};
    var editor = {{
      document: document,
      selection: new vscode.Selection(0, 0, 0, 0),
      selections: [new vscode.Selection(0, 0, 0, 0)],
      options: {{ tabSize: 4, insertSpaces: true }},
      viewColumn: 1,
      edit: function (callback) {{
        var ops = [];
        var builder = {{
          replace: function (range, value) {{
            ops.push({{ sl: range.start.line, sc: range.start.character, el: range.end.line, ec: range.end.character, text: String(value) }});
          }},
          insert: function (position, value) {{
            ops.push({{ sl: position.line, sc: position.character, el: position.line, ec: position.character, text: String(value) }});
          }},
          delete: function (range) {{
            ops.push({{ sl: range.start.line, sc: range.start.character, el: range.end.line, ec: range.end.character, text: '' }});
          }},
          setEndOfLine: function () {{}}
        }};
        try {{ callback(builder); }}
        catch (error) {{ host('error', String((error && error.stack) || error)); return Promise.resolve(false); }}
        if (ops.length) host('edit', JSON.stringify(ops));
        return Promise.resolve(true);
      }},
      revealRange: function () {{}},
      setDecorations: function () {{}},
      insertSnippet: function () {{ return Promise.resolve(true); }}
    }};
    vscode.window.activeTextEditor = editor;
    vscode.window.visibleTextEditors = [editor];
    vscode.workspace.textDocuments = [document];
    globalThis.__ascodeDocument = document;
    return 'ok';
  }};

  globalThis.__ascodeRun = function (id) {{
    var fn = registry[id];
    if (!fn) return 'missing';
    try {{ fn(); return 'ok'; }}
    catch (error) {{ host('error', String((error && error.stack) || error)); return 'error'; }}
  }};
}})();"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extension(name: &str, files: &[(&str, &str)]) -> InstalledExtension {
        let root =
            std::env::temp_dir().join(format!("ascode-runtime-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for (path, body) in files {
            let target = root.join(path);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(target, body).unwrap();
        }
        let manifest = crate::load_manifest(&root.join("package.json")).unwrap();
        InstalledExtension { root, manifest }
    }

    const MANIFEST: &str =
        r#"{"name":"demo","publisher":"acme","version":"1.0.0","main":"./extension.js"}"#;

    #[test]
    fn activates_an_extension_and_runs_its_command() {
        let demo = extension(
            "activate",
            &[
                ("package.json", MANIFEST),
                (
                    "extension.js",
                    r#"
                    const vscode = require('vscode');
                    function activate(context) {
                        context.subscriptions.push(vscode.commands.registerCommand('demo.hello', () => {
                            vscode.window.showInformationMessage('hello from demo');
                        }));
                    }
                    exports.activate = activate;
                    "#,
                ),
            ],
        );
        let mut runtime = Runtime::new().unwrap();
        assert_eq!(runtime.activate(&demo).unwrap(), "activated");
        assert_eq!(runtime.registered(), vec!["demo.hello".to_string()]);

        assert_eq!(runtime.run("demo.hello"), Outcome::Ran);
        assert_eq!(
            runtime.take_log(),
            vec!["info: hello from demo".to_string()]
        );
        assert!(runtime.take_log().is_empty());
        assert_eq!(runtime.run("demo.missing"), Outcome::Unknown);
    }

    #[test]
    fn require_loads_a_sibling_module_and_json() {
        let demo = extension(
            "require",
            &[
                ("package.json", MANIFEST),
                (
                    "extension.js",
                    r#"
                    const vscode = require('vscode');
                    const helper = require('./lib/helper');
                    const data = require('./lib/data.json');
                    exports.activate = (context) => {
                        vscode.commands.registerCommand('demo.sum', () => {
                            vscode.window.showInformationMessage(helper.label() + ':' + data.count);
                        });
                    };
                    "#,
                ),
                (
                    "lib/helper.js",
                    "module.exports = { label: () => 'helper' };",
                ),
                ("lib/data.json", r#"{"count": 7}"#),
            ],
        );
        let mut runtime = Runtime::new().unwrap();
        runtime.activate(&demo).unwrap();
        assert_eq!(runtime.run("demo.sum"), Outcome::Ran);
        assert_eq!(runtime.take_log(), vec!["info: helper:7".to_string()]);
    }

    #[test]
    fn a_throwing_activate_is_reported() {
        let demo = extension(
            "throws",
            &[
                ("package.json", MANIFEST),
                (
                    "extension.js",
                    "exports.activate = () => { throw new Error('boom'); };",
                ),
            ],
        );
        let mut runtime = Runtime::new().unwrap();
        let error = runtime.activate(&demo).unwrap_err();
        assert!(error.to_string().contains("boom"), "{error}");
    }

    #[test]
    fn a_throwing_command_is_logged_not_propagated() {
        let demo = extension(
            "command-throws",
            &[
                ("package.json", MANIFEST),
                (
                    "extension.js",
                    r#"
                    const vscode = require('vscode');
                    exports.activate = () => {
                        vscode.commands.registerCommand('demo.fail', () => { throw new Error('nope'); });
                    };
                    "#,
                ),
            ],
        );
        let mut runtime = Runtime::new().unwrap();
        runtime.activate(&demo).unwrap();
        assert_eq!(runtime.run("demo.fail"), Outcome::Failed);
        assert!(runtime.take_log()[0].contains("nope"));
    }

    #[test]
    fn extensions_without_a_main_are_declarative_only() {
        let demo = extension(
            "declarative",
            &[("package.json", r#"{"name":"theme","version":"1.0.0"}"#)],
        );
        let mut runtime = Runtime::new().unwrap();
        assert_eq!(runtime.activate(&demo).unwrap(), "declarative-only");
        assert!(runtime.registered().is_empty());
    }

    #[test]
    fn require_cannot_read_outside_the_extension() {
        let demo = extension(
            "escape",
            &[
                ("package.json", MANIFEST),
                (
                    "extension.js",
                    r#"
                    exports.activate = () => {
                        try { require('../../../../etc/passwd'); }
                        catch (error) { vscode.window.showErrorMessage('blocked'); }
                    };
                    const vscode = require('vscode');
                    "#,
                ),
            ],
        );
        let mut runtime = Runtime::new().unwrap();
        runtime.activate(&demo).unwrap();
        let log = runtime.take_log();
        assert_eq!(log, vec!["error: blocked".to_string()]);
    }

    #[test]
    fn a_command_can_read_the_active_document() {
        let demo = extension(
            "document",
            &[
                ("package.json", MANIFEST),
                (
                    "extension.js",
                    r#"
                    const vscode = require('vscode');
                    exports.activate = () => {
                        vscode.commands.registerCommand('demo.report', () => {
                            const editor = vscode.window.activeTextEditor;
                            const document = editor.document;
                            const words = document.getText().split(/\s+/).filter(Boolean).length;
                            vscode.window.showInformationMessage(
                                words + ' words, ' + document.lineCount + ' lines, second: ' + document.lineAt(1).text
                            );
                        });
                    };
                    "#,
                ),
            ],
        );
        let mut runtime = Runtime::new().unwrap();
        runtime.activate(&demo).unwrap();
        runtime
            .set_active_document("/tmp/demo.txt", "plaintext", "one two\nthree four five\n")
            .unwrap();
        assert_eq!(runtime.run("demo.report"), Outcome::Ran);
        assert_eq!(
            runtime.take_log(),
            vec!["info: 5 words, 3 lines, second: three four five".to_string()]
        );
    }

    #[test]
    fn a_command_can_edit_the_active_document() {
        let demo = extension(
            "edit",
            &[
                ("package.json", MANIFEST),
                (
                    "extension.js",
                    r#"
                    const vscode = require('vscode');
                    exports.activate = () => {
                        vscode.commands.registerCommand('demo.shout', () => {
                            const editor = vscode.window.activeTextEditor;
                            const document = editor.document;
                            return editor.edit((builder) => {
                                builder.replace(new vscode.Range(0, 0, 0, 3), 'HELLO');
                                builder.insert(new vscode.Position(1, 0), '> ');
                            }).then(() => vscode.window.showInformationMessage('edited ' + document.fileName));
                        });
                    };
                    "#,
                ),
            ],
        );
        let mut runtime = Runtime::new().unwrap();
        runtime.activate(&demo).unwrap();
        runtime
            .set_active_document("/tmp/demo.txt", "plaintext", "one\ntwo\n")
            .unwrap();
        assert_eq!(runtime.run("demo.shout"), Outcome::Ran);
        assert_eq!(
            runtime.take_edits(),
            vec![
                Edit {
                    start_line: 0,
                    start_character: 0,
                    end_line: 0,
                    end_character: 3,
                    text: "HELLO".into()
                },
                Edit {
                    start_line: 1,
                    start_character: 0,
                    end_line: 1,
                    end_character: 0,
                    text: "> ".into()
                },
            ]
        );
        assert!(runtime.take_edits().is_empty());
    }
}
