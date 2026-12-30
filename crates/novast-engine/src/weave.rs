//! AST-anchored edits. Edits name symbols, not line numbers, so they survive
//! context compression. Every change is re-parsed and rejected if it adds syntax
//! errors; writes are atomic.

use crate::index::index_one;
use crate::lang::Lang;
use crate::parse::{error_count, first_errors, FileIndex};
use crate::workspace::Workspace;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Component, Path};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Edit {
    /// Replace a whole definition (signature + body).
    ReplaceSymbol {
        #[serde(default)]
        file: Option<String>,
        symbol: String,
        code: String,
    },
    InsertBefore {
        #[serde(default)]
        file: Option<String>,
        symbol: String,
        code: String,
    },
    InsertAfter {
        #[serde(default)]
        file: Option<String>,
        symbol: String,
        code: String,
    },
    DeleteSymbol {
        #[serde(default)]
        file: Option<String>,
        symbol: String,
    },
    /// Find/replace inside one definition: the cheapest way to change a few lines.
    EditSymbol {
        #[serde(default)]
        file: Option<String>,
        symbol: String,
        find: String,
        replace: String,
    },
    /// Text replacement; `search` must match exactly once (blank lines, comment-only
    /// lines and indentation are tolerated when there is no exact match).
    Replace {
        file: String,
        search: String,
        replace: String,
    },
    /// Append to the end of a file.
    Append {
        file: String,
        code: String,
    },
    CreateFile {
        file: String,
        code: String,
    },
}

impl Edit {
    fn file_hint(&self) -> Option<&str> {
        match self {
            Edit::ReplaceSymbol { file, .. }
            | Edit::EditSymbol { file, .. }
            | Edit::InsertBefore { file, .. }
            | Edit::InsertAfter { file, .. }
            | Edit::DeleteSymbol { file, .. } => file.as_deref(),
            Edit::Replace { file, .. } | Edit::Append { file, .. } | Edit::CreateFile { file, .. } => Some(file),
        }
    }
}

/// Accepts a bare array, `{"edits": [...]}`, or text with a JSON block in it.
pub fn parse_edits(text: &str) -> Result<Vec<Edit>, String> {
    let t = text.trim();
    let t = strip_fence(t);
    if let Ok(v) = serde_json::from_str::<Vec<Edit>>(t) {
        return Ok(v);
    }
    #[derive(Deserialize)]
    struct Wrapped {
        edits: Vec<Edit>,
    }
    if let Ok(w) = serde_json::from_str::<Wrapped>(t) {
        return Ok(w.edits);
    }
    if let (Some(a), Some(b)) = (t.find('['), t.rfind(']')) {
        if a < b {
            match serde_json::from_str::<Vec<Edit>>(&t[a..=b]) {
                Ok(v) => return Ok(v),
                Err(e) => return Err(format!("edits are not valid JSON: {e}")),
            }
        }
    }
    Err("no JSON array of edits found".into())
}

fn strip_fence(t: &str) -> &str {
    if let Some(rest) = t.strip_prefix("```") {
        let rest = rest.split_once('\n').map(|x| x.1).unwrap_or(rest);
        return rest.trim_end().strip_suffix("```").unwrap_or(rest).trim();
    }
    t
}

#[derive(Clone, Debug, Serialize)]
pub struct FileChange {
    pub path: String,
    pub created: bool,
    #[serde(skip)]
    pub after: String,
    /// Content the change was computed from (`None` for a new file). `write` refuses if
    /// the file no longer matches.
    #[serde(skip)]
    pub before: Option<String>,
    pub diff: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct WeaveError {
    pub problems: Vec<String>,
}

impl std::fmt::Display for WeaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.problems.join("\n"))
    }
}

impl std::error::Error for WeaveError {}

fn safe_rel(p: &str) -> Result<String, String> {
    let path = Path::new(p);
    if path.is_absolute() {
        return Err(format!("`{p}`: absolute paths are not allowed; use a path relative to the workspace root"));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir | Component::Prefix(_) | Component::RootDir)) {
        return Err(format!("`{p}`: path escapes the workspace root"));
    }
    let parts: Vec<String> =
        path.components().filter(|c| matches!(c, Component::Normal(_))).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    if parts.is_empty() || p.contains('\0') {
        return Err(format!("`{p}`: not a file path"));
    }
    // Writing into git's own directory can plant hooks or config that run commands.
    // Trailing dots/spaces and `git~1` are aliases of `.git` on some file systems.
    if parts.iter().any(|c| {
        let c = c.trim_end_matches(['.', ' ']).to_ascii_lowercase();
        c == ".git" || c == "git~1" || c.starts_with(".git:")
    }) {
        return Err(format!("`{p}`: git metadata is off limits"));
    }
    Ok(parts.join("/"))
}

/// Reject paths that leave the workspace through a symlink, or whose file is a symlink
/// (replacing it would silently turn the link into a regular file).
fn check_links(root: &Path, rel: &str) -> Result<(), String> {
    let real_root = root.canonicalize().map_err(|e| format!("cannot resolve the workspace root: {e}"))?;
    let abs = root.join(rel);
    if std::fs::symlink_metadata(&abs).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
        return Err(format!("`{rel}` is a symbolic link; edit the file it points to"));
    }
    let mut dir = abs.parent();
    while let Some(d) = dir {
        if std::fs::symlink_metadata(d).is_ok() {
            let real = d.canonicalize().map_err(|e| format!("`{rel}`: {e}"))?;
            if !real.starts_with(&real_root) {
                return Err(format!("`{rel}`: path escapes the workspace root through a symbolic link"));
            }
            if real.strip_prefix(&real_root).map(|r| r.components().any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))).unwrap_or(false) {
                return Err(format!("`{rel}`: git metadata is off limits"));
            }
            return Ok(());
        }
        dir = d.parent();
    }
    Err(format!("`{rel}`: no parent directory"))
}

/// Every line ends in CRLF (such files are edited as LF and converted back).
fn is_crlf(text: &str) -> bool {
    let n = text.matches('\n').count();
    n > 0 && text.matches("\r\n").count() == n
}

fn line_start(text: &str, byte: usize) -> usize {
    text[..byte].rfind('\n').map(|i| i + 1).unwrap_or(0)
}

fn line_end(text: &str, byte: usize) -> usize {
    text[byte..].find('\n').map(|i| byte + i + 1).unwrap_or(text.len())
}

fn dedent(code: &str) -> String {
    let code = code.trim_matches('\n');
    let min = code.lines().filter(|l| !l.trim().is_empty()).map(|l| l.len() - l.trim_start().len()).min().unwrap_or(0);
    code.lines().map(|l| if l.len() >= min { &l[min..] } else { l.trim_start() }).collect::<Vec<_>>().join("\n")
}

fn indent(code: &str, ind: &str, first: bool) -> String {
    code.lines()
        .enumerate()
        .map(|(i, l)| if l.is_empty() || (i == 0 && !first) { l.to_string() } else { format!("{ind}{l}") })
        .collect::<Vec<_>>()
        .join("\n")
}

fn looks_like_comment(line: &str) -> bool {
    let l = line.trim_start();
    ["//", "/*", "*", "#", "--", "///", "@", "\"\"\""].iter().any(|p| l.starts_with(p))
}

struct Work {
    text: String,
    exists: bool,
    /// Text exactly as on disk (before CRLF normalization).
    raw: Option<String>,
    crlf: bool,
    index: Option<FileIndex>,
    /// (start, end, replacement) against the original text
    splices: Vec<(usize, usize, String)>,
}

/// Validate and compute every change without touching disk.
pub fn plan(ws: &Workspace, edits: &[Edit]) -> Result<Vec<FileChange>, WeaveError> {
    let mut problems = Vec::new();
    let mut files: BTreeMap<String, Work> = BTreeMap::new();

    for (n, e) in edits.iter().enumerate() {
        let label = format!("edit #{}", n + 1);
        // Resolve the file.
        let path = match e.file_hint() {
            Some(f) => match safe_rel(f) {
                Ok(p) => p,
                Err(err) => {
                    problems.push(format!("{label}: {err}"));
                    continue;
                }
            },
            None => {
                let sym = match e {
                    Edit::ReplaceSymbol { symbol, .. }
                    | Edit::EditSymbol { symbol, .. }
                    | Edit::InsertBefore { symbol, .. }
                    | Edit::InsertAfter { symbol, .. }
                    | Edit::DeleteSymbol { symbol, .. } => symbol,
                    _ => unreachable!(),
                };
                let hits = ws.index.lookup(sym, None);
                let mut paths: Vec<String> = hits.iter().map(|id| ws.index.file(*id).path.clone()).collect();
                paths.dedup();
                match paths.len() {
                    1 => paths.remove(0),
                    0 => {
                        problems.push(format!("{label}: symbol `{sym}` not found; add a `file`"));
                        continue;
                    }
                    _ => {
                        problems.push(format!("{label}: `{sym}` is defined in several files ({}); add a `file`", paths.join(", ")));
                        continue;
                    }
                }
            }
        };
        if !files.contains_key(&path) {
            if let Err(err) = check_links(&ws.root, &path) {
                problems.push(format!("{label}: {err}"));
                continue;
            }
            let raw = match std::fs::read(ws.root.join(&path)) {
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(t) => Some(t),
                    Err(_) => {
                        problems.push(format!("{label}: `{path}` exists but is not UTF-8 text; refusing to touch it"));
                        continue;
                    }
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => {
                    problems.push(format!("{label}: cannot read `{path}`: {e}"));
                    continue;
                }
            };
            let exists = raw.is_some();
            let crlf = raw.as_deref().map(is_crlf).unwrap_or(false);
            let text = raw.clone().unwrap_or_default();
            let text = if crlf { text.replace("\r\n", "\n") } else { text };
            let index = if exists { index_one(&path, &text) } else { None };
            files.insert(path.clone(), Work { text, exists, raw, crlf, index, splices: Vec::new() });
        }
        let work = files.get_mut(&path).expect("inserted above");

        if let Edit::CreateFile { code, .. } = e {
            if work.exists || !work.splices.is_empty() {
                problems.push(format!("{label}: `{path}` already exists; use replace_symbol or replace"));
            } else {
                let mut c = code.clone();
                if !c.ends_with('\n') {
                    c.push('\n');
                }
                work.splices.push((0, 0, c));
            }
            continue;
        }
        if !work.exists {
            problems.push(format!("{label}: `{path}` does not exist (use create_file)"));
            continue;
        }
        let text = work.text.clone();
        match e {
            Edit::Replace { search, replace, .. } => match locate(&text, 0, text.len(), search, replace) {
                Ok((s0, e0, rep)) => work.splices.push((s0, e0, rep)),
                Err(why) => problems.push(format!("{label}: `search` {why} in {path}")),
            },
            Edit::EditSymbol { symbol, find: needle, replace, .. } => {
                let Some(s) = find(work.index.as_ref(), symbol, &path, &label, &mut problems) else { continue };
                match locate(&text, s.start_byte as usize, s.end_byte as usize, needle, replace) {
                    Ok((s0, e0, rep)) => work.splices.push((s0, e0, rep)),
                    Err(why) => problems.push(format!("{label}: `find` {why} inside `{symbol}` ({path})")),
                }
            }
            Edit::Append { code, .. } => {
                let sep = if text.ends_with("\n\n") || text.is_empty() {
                    ""
                } else if text.ends_with('\n') {
                    "\n"
                } else {
                    "\n\n"
                };
                work.splices.push((text.len(), text.len(), format!("{sep}{}\n", code.trim_end())));
            }
            Edit::ReplaceSymbol { symbol, code, .. } | Edit::InsertBefore { symbol, code, .. } | Edit::InsertAfter { symbol, code, .. } => {
                let Some(s) = find(work.index.as_ref(), symbol, &path, &label, &mut problems) else { continue };
                let (start, decl, end) = (s.start_byte as usize, s.decl_byte as usize, s.end_byte as usize);
                let ls = line_start(&text, start);
                let ind: String = text[ls..start].chars().take_while(|c| c.is_whitespace()).collect();
                let body = dedent(code);
                match e {
                    Edit::ReplaceSymbol { .. } => {
                        // Keep the original doc comments unless the new code brings its own.
                        let from = if body.lines().next().map(looks_like_comment).unwrap_or(false) { start } else { decl };
                        work.splices.push((from, end, indent(&body, &ind, false)));
                    }
                    Edit::InsertBefore { .. } => {
                        work.splices.push((ls, ls, format!("{}\n\n", indent(&body, &ind, true))));
                    }
                    _ => {
                        let le = line_end(&text, end);
                        let nl = if le == text.len() && !text.ends_with('\n') { "\n" } else { "" };
                        work.splices.push((le, le, format!("{nl}\n{}\n", indent(&body, &ind, true))));
                    }
                }
            }
            Edit::DeleteSymbol { symbol, .. } => {
                let Some(s) = find(work.index.as_ref(), symbol, &path, &label, &mut problems) else { continue };
                let ls = line_start(&text, s.start_byte as usize);
                let mut le = line_end(&text, s.end_byte as usize);
                // swallow one following blank line
                if text[le..].starts_with('\n') {
                    le += 1;
                } else if text[le..].starts_with("\r\n") {
                    le += 2;
                }
                work.splices.push((ls, le, String::new()));
            }
            Edit::CreateFile { .. } => unreachable!(),
        }
    }

    let mut changes = Vec::new();
    for (path, mut w) in files {
        w.splices.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut ok = true;
        for pair in w.splices.windows(2) {
            if pair[1].0 < pair[0].1 {
                problems.push(format!("{path}: two edits overlap the same code; merge them into one"));
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }
        let mut after = w.text.clone();
        for (s, e, rep) in w.splices.iter().rev() {
            after.replace_range(*s..*e, &if w.crlf { rep.replace("\r\n", "\n") } else { rep.clone() });
        }
        if let Some(lang) = Lang::from_path(Path::new(&path)) {
            let before_errors = if w.exists { lang.parse(&w.text).map(|t| error_count(t.root_node())).unwrap_or(0) } else { 0 };
            if let Some(tree) = lang.parse(&after) {
                let after_errors = error_count(tree.root_node());
                if after_errors > before_errors {
                    let lines: Vec<&str> = after.lines().collect();
                    let mut msg = format!("{path}: the edit introduces syntax errors ({} → {}):", before_errors, after_errors);
                    for (row, col, what) in first_errors(tree.root_node(), 3) {
                        let src = lines.get(row as usize).copied().unwrap_or("").trim_end();
                        msg.push_str(&format!("\n  {}:{}: {what}\n    {} | {src}", row + 1, col + 1, row + 1));
                    }
                    problems.push(msg);
                    continue;
                }
            }
        }
        let diff = similar::TextDiff::from_lines(&w.text, &after)
            .unified_diff()
            .context_radius(3)
            .header(&format!("a/{path}"), &format!("b/{path}"))
            .to_string();
        let after = if w.crlf { after.replace('\n', "\r\n") } else { after };
        changes.push(FileChange { path, created: !w.exists, after, before: w.raw, diff });
    }
    if problems.is_empty() {
        Ok(changes)
    } else {
        Err(WeaveError { problems })
    }
}

/// Find `needle` in `text[lo..hi]`: exactly once, or else once when blank lines,
/// comment-only lines and indentation are ignored. Returns the byte range and the
/// replacement adjusted to start at that range.
fn locate(text: &str, lo: usize, hi: usize, needle: &str, replace: &str) -> Result<(usize, usize, String), String> {
    if needle.trim().is_empty() {
        return Err("is empty".into());
    }
    let region = &text[lo..hi];
    let exact: Vec<usize> = region.match_indices(needle).map(|(i, _)| lo + i).collect();
    match exact.len() {
        1 => return Ok((exact[0], exact[0] + needle.len(), replace.to_string())),
        n if n > 1 => return Err(format!("matched {n} times; it must match exactly once (include more surrounding lines)")),
        _ => {}
    }
    // Loose match over significant lines.
    let want: Vec<&str> = needle.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let mut lines: Vec<(usize, usize, &str)> = Vec::new(); // (content start, content end, trimmed)
    let mut pos = lo;
    for raw in region.split_inclusive('\n') {
        let body = raw.trim_end_matches(['\n', '\r']);
        let lead = body.len() - body.trim_start().len();
        let t = body.trim();
        if !t.is_empty() {
            lines.push((pos + lead, pos + body.trim_end().len(), t));
        }
        pos += raw.len();
    }
    let skippable = |t: &str| ["//", "#", "/*", "*", "--"].iter().any(|p| t.starts_with(p));
    let mut hits = Vec::new();
    for i in 0..lines.len() {
        if lines[i].2 != want[0] {
            continue;
        }
        let (mut j, mut k) = (i, 0);
        while j < lines.len() && k < want.len() {
            if lines[j].2 == want[k] {
                k += 1;
                j += 1;
            } else if k > 0 && skippable(lines[j].2) {
                j += 1;
            } else {
                break;
            }
        }
        if k == want.len() {
            hits.push((lines[i].0, lines[j - 1].1));
        }
    }
    match hits.len() {
        1 => {
            let (s0, e0) = hits[0];
            // The range starts after indentation, so drop that much indent from the
            // replacement's first line (its other lines keep their own indentation).
            let first_indent = needle.lines().find(|l| !l.trim().is_empty()).map(|l| l.len() - l.trim_start().len()).unwrap_or(0);
            let rep = replace.trim_matches('\n');
            let ri = rep.len() - rep.trim_start().len();
            Ok((s0, e0, rep[first_indent.min(ri)..].to_string()))
        }
        0 => Err("was not found".into()),
        n => Err(format!("matched {n} times; it must match exactly once (include more surrounding lines)")),
    }
}

fn find<'a>(
    ix: Option<&'a FileIndex>,
    symbol: &str,
    path: &str,
    label: &str,
    problems: &mut Vec<String>,
) -> Option<&'a crate::parse::Symbol> {
    let Some(ix) = ix else {
        problems.push(format!("{label}: cannot parse {path}"));
        return None;
    };
    let wanted = symbol.replace("::", ".");
    let exact: Vec<_> = ix.symbols.iter().filter(|s| s.qual == wanted).collect();
    let hits: Vec<_> = if !exact.is_empty() {
        exact
    } else {
        let leaf = wanted.rsplit('.').next().unwrap_or(&wanted);
        ix.symbols.iter().filter(|s| s.name == leaf && (s.qual.ends_with(&format!(".{wanted}")) || !wanted.contains('.'))).collect()
    };
    match hits.len() {
        1 => Some(hits[0]),
        0 => {
            let mut known: Vec<&str> = ix.symbols.iter().map(|s| s.qual.as_str()).collect();
            known.truncate(25);
            problems.push(format!("{label}: no symbol `{symbol}` in {path}. Known symbols: {}", known.join(", ")));
            None
        }
        _ => {
            let lines: Vec<String> = hits.iter().map(|s| format!("{} (line {})", s.qual, s.start_row + 1)).collect();
            problems.push(format!("{label}: `{symbol}` is ambiguous in {path}: {}; use the qualified name", lines.join(", ")));
            None
        }
    }
}

/// Write planned changes as one transaction. Everything is checked and staged next to its
/// destination first; if any step then fails, files already replaced are restored.
pub fn write(ws: &Workspace, changes: &[FileChange]) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind, Write};
    let refuse = |m: String| Error::other(m);
    for c in changes {
        let rel = safe_rel(&c.path).map_err(refuse)?;
        check_links(&ws.root, &rel).map_err(refuse)?;
        let now = match std::fs::read(ws.root.join(&rel)) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(Error::new(e.kind(), format!("{}: {e}", c.path))),
        };
        if now.as_deref() != c.before.as_deref().map(str::as_bytes) {
            return Err(refuse(format!("{} changed on disk since the edit was planned; nothing written", c.path)));
        }
    }
    let mut staged: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new();
    let mut done: Vec<usize> = Vec::new();
    let mut new_dirs: Vec<std::path::PathBuf> = Vec::new();
    let result = (|| -> std::io::Result<()> {
        for (i, c) in changes.iter().enumerate() {
            let abs = ws.root.join(&c.path);
            let dir = abs.parent().ok_or_else(|| refuse(format!("{}: no parent directory", c.path)))?;
            let mut d = Some(dir);
            let mut missing = Vec::new();
            while let Some(x) = d.filter(|x| !x.exists()) {
                missing.push(x.to_path_buf());
                d = x.parent();
            }
            new_dirs.extend(missing.into_iter().rev());
            std::fs::create_dir_all(dir)?;
            let name = abs.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let tmp = dir.join(format!(".{name}.{}-{i}.novast-tmp", std::process::id()));
            // create_new: never follow or reuse something already at the temporary path.
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .map_err(|e| Error::new(e.kind(), format!("{}: {e}", c.path)))?;
            staged.push((tmp.clone(), abs.clone()));
            f.write_all(c.after.as_bytes())?;
            f.sync_all()?;
            if let Ok(meta) = std::fs::metadata(&abs) {
                std::fs::set_permissions(&tmp, meta.permissions())?;
            }
        }
        for (i, (tmp, abs)) in staged.iter().enumerate() {
            std::fs::rename(tmp, abs).map_err(|e| Error::new(e.kind(), format!("{}: {e}", changes[i].path)))?;
            done.push(i);
        }
        Ok(())
    })();
    let Err(e) = result else { return Ok(()) };
    let mut stuck = Vec::new();
    for &i in done.iter().rev() {
        let abs = &staged[i].1;
        let undone = match &changes[i].before {
            Some(b) => std::fs::write(abs, b),
            None => std::fs::remove_file(abs),
        };
        if undone.is_err() {
            stuck.push(changes[i].path.clone());
        }
    }
    for (tmp, _) in &staged {
        let _ = std::fs::remove_file(tmp);
    }
    for d in new_dirs.iter().rev() {
        let _ = std::fs::remove_dir(d); // only succeeds when empty
    }
    let tail = if stuck.is_empty() { "nothing was changed".to_string() } else { format!("could not restore: {}", stuck.join(", ")) };
    Err(Error::new(e.kind(), format!("{e}; {tail}")))
}

/// Instructions for a model producing edits in this format.
pub const EDIT_PROTOCOL: &str = r#"Reply with ONLY a JSON array of edit operations, no prose. Address code by symbol name, never by line number.
Operations:
  {"op":"edit_symbol","file":"path","symbol":"Class.method","find":"<exact lines inside it>","replace":"<new lines>"}
  {"op":"replace_symbol","file":"path","symbol":"Class.method","code":"<complete new definition>"}
  {"op":"insert_after","file":"path","symbol":"Name","code":"<new code>"}
  {"op":"insert_before","file":"path","symbol":"Name","code":"<new code>"}
  {"op":"delete_symbol","file":"path","symbol":"Name"}
  {"op":"replace","file":"path","search":"<exact existing text, unique in the file>","replace":"<new text>"}
  {"op":"append","file":"path","code":"<code added at the end of the file>"}
  {"op":"create_file","file":"path","code":"<full file contents>"}
Prefer edit_symbol: it costs the fewest output tokens. Use replace_symbol only when most of a definition changes.
If the context has an `## aliases:` line, you may write either the alias or the real name; both are understood.
Symbols are qualified with dots through their enclosing classes/modules (e.g. Server.handle).
Paths are relative to the workspace root, exactly as shown after `##` in the context.
Lines shown as ⋮ are omitted code that still exists; never reproduce or delete it unless asked."#;

/// An edit that changes a definition other code depends on.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Drift {
    pub file: String,
    pub symbol: String,
    /// `signature_changed`, `removed`
    pub kind: &'static str,
    pub before: String,
    pub after: String,
    /// `path:line qual` of referencing definitions outside the edited files.
    pub callers: Vec<String>,
}

impl std::fmt::Display for Drift {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            "removed" => write!(f, "`{}` in {} was removed or renamed", self.symbol, self.file)?,
            _ => write!(f, "`{}` in {} changed signature: `{}` → `{}`", self.symbol, self.file, self.before, self.after)?,
        }
        write!(f, "; still referenced by: {}", self.callers.join(", "))
    }
}

fn signature(text: &str, s: &crate::parse::Symbol) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let decl_row = text[..s.decl_byte as usize].matches('\n').count() as u32;
    let last = match s.hide {
        Some((lo, _)) if lo > decl_row => lo - 1,
        _ => decl_row,
    };
    let sig: Vec<&str> = (decl_row..=last.min(s.end_row)).filter_map(|r| lines.get(r as usize).copied()).collect();
    sig.join(" ").split_whitespace().collect::<Vec<_>>().join(" ").trim_end_matches('{').trim_end().to_string()
}

/// Definitions whose signature changed (or that disappeared) in `changes`, with the
/// callers that the same batch did not touch.
pub fn drift(ws: &Workspace, changes: &[FileChange]) -> Vec<Drift> {
    let changed: std::collections::HashSet<&str> = changes.iter().map(|c| c.path.as_str()).collect();
    let mut out = Vec::new();
    for c in changes.iter().filter(|c| !c.created) {
        let Ok(before) = std::fs::read_to_string(ws.root.join(&c.path)) else { continue };
        let (Some(old), Some(new)) = (index_one(&c.path, &before), index_one(&c.path, &c.after)) else { continue };
        for s in old.symbols.iter().filter(|s| s.kind == crate::lang::SymKind::Function || s.kind == crate::lang::SymKind::Type) {
            let after = new.symbols.iter().find(|n| n.qual == s.qual);
            let old_sig = signature(&before, s);
            let (kind, new_sig) = match after {
                None => ("removed", String::new()),
                Some(n) => {
                    let ns = signature(&c.after, n);
                    if ns == old_sig {
                        continue;
                    }
                    ("signature_changed", ns)
                }
            };
            // Callers from the workspace index, excluding files this batch already edits.
            let Some(&fid) = ws.index.by_path.get(&c.path) else { continue };
            let Some(si) = ws.index.files[fid as usize].symbols.iter().position(|x| x.qual == s.qual) else { continue };
            let mut callers: Vec<String> = ws
                .index
                .callers((fid, si as u32), 1.0)
                .into_iter()
                .filter(|(id, _)| !changed.contains(ws.index.file(*id).path.as_str()))
                .map(|(id, _)| format!("{}:{} {}", ws.index.file(id).path, ws.index.sym(id).start_row + 1, ws.index.sym(id).qual))
                .collect();
            if callers.is_empty() {
                continue;
            }
            callers.sort();
            callers.truncate(15);
            out.push(Drift { file: c.path.clone(), symbol: s.qual.clone(), kind, before: old_sig, after: new_sig, callers });
        }
    }
    out
}
