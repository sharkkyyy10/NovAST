//! Model Context Protocol server over stdio (newline-delimited JSON-RPC 2.0).

use crate::report;
use anyhow::Result;
use novast_engine::context::{self, Request};
use novast_engine::weave::{self, Edit, EDIT_PROTOCOL};
use novast_engine::Workspace;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::Path;

const PROTOCOL: &str = "2025-06-18";

fn tools() -> Value {
    json!([
        {
            "name": "novast_context",
            "description": "Ranked, token-budgeted context for a cursor position: the definition being edited in full, plus the code it depends on and the code that depends on it, as signatures or full bodies chosen to fit the budget exactly. Omitted code is shown as ⋮.",
            "inputSchema": {"type": "object", "properties": {
                "file": {"type": "string", "description": "Path relative to the workspace root (or absolute)"},
                "line": {"type": "integer", "minimum": 1, "description": "1-based cursor line"},
                "budget": {"type": "integer", "minimum": 200, "default": 4000, "description": "Token budget"},
                "map_ratio": {"type": "number", "minimum": 0, "maximum": 0.9, "default": 0, "description": "Share of the budget for a cursor-independent repo map placed first (cache-friendly)"},
                "task": {"type": "string", "description": "What the edit is for, in plain words. Steers which code is chosen; pass it whenever you know it"},
                "coverage": {"type": "number", "minimum": 0, "maximum": 1, "description": "Use the smallest budget (up to `budget`) whose expected coverage reaches this"},
                "delta": {"type": "boolean", "default": true, "description": "Skip definitions already sent in full earlier in this session and unchanged since"},
                "compress": {"type": "string", "enum": ["none", "safe", "max"], "description": "none = exact rows; safe = no blank/comment rows in bodies (default); max = also identifier aliases, which novast_apply expands back"}
            }, "required": ["file", "line"]}
        },
        {
            "name": "novast_pointer",
            "description": "Pull instead of push: the definition at the cursor and its closest code, plus a table of contents of further relevant definitions with the tokens each costs. Call novast_expand for only the entries you need.",
            "inputSchema": {"type": "object", "properties": {
                "file": {"type": "string"}, "line": {"type": "integer", "minimum": 1},
                "budget": {"type": "integer", "minimum": 200, "default": 1000},
                "task": {"type": "string", "description": "What the edit is for, in plain words"},
                "toc": {"type": "integer", "minimum": 50, "default": 300}
            }, "required": ["file", "line"]}
        },
        {
            "name": "novast_expand",
            "description": "Full source of definitions named as `file::Symbol` (as listed by novast_pointer).",
            "inputSchema": {"type": "object", "properties": {"handles": {"type": "array", "items": {"type": "string"}}}, "required": ["handles"]}
        },
        {
            "name": "novast_rename",
            "description": "Rename an identifier everywhere it is used, from the syntax tree, with no model involved (strings and comments untouched; rejected if any file would gain a syntax error). Costs no output tokens.",
            "inputSchema": {"type": "object", "properties": {
                "old": {"type": "string"}, "new": {"type": "string"},
                "file": {"type": "string", "description": "Which definition, if the name is defined in several files"},
                "dry_run": {"type": "boolean", "default": false}
            }, "required": ["old", "new"]}
        },
        {
            "name": "novast_locate",
            "description": "Where to start: files most likely to hold the work described in plain words, with matching definitions and lines. Uses the words in the code and what similar past commits changed. Call it before searching the repository.",
            "inputSchema": {"type": "object", "properties": {
                "task": {"type": "string"}, "limit": {"type": "integer", "minimum": 1, "maximum": 50, "default": 8}
            }, "required": ["task"]}
        },
        {
            "name": "novast_missing",
            "description": "Files that past commits usually changed together with these, but that are not in the change: what you may have forgotten. Call it before finishing a change.",
            "inputSchema": {"type": "object", "properties": {
                "files": {"type": "array", "items": {"type": "string"}, "description": "Changed files relative to the repository root (default: everything changed since the last commit)"},
                "min_confidence": {"type": "number", "minimum": 0, "maximum": 1, "default": 0.6}
            }}
        },
        {
            "name": "novast_reset",
            "description": "Forget what this session has already sent (use after the conversation context was cleared).",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "novast_map",
            "description": "Cursor-independent map of the repository's most central definitions, as signatures. Identical across calls until the code changes, so it caches well as a prompt prefix.",
            "inputSchema": {"type": "object", "properties": {"budget": {"type": "integer", "minimum": 200, "default": 2000}}}
        },
        {
            "name": "novast_skeleton",
            "description": "A file with every function body hidden: imports, types, classes and signatures only.",
            "inputSchema": {"type": "object", "properties": {"file": {"type": "string"}}, "required": ["file"]}
        },
        {
            "name": "novast_symbol",
            "description": "Full source of every definition with this name (`name` or `Outer.name`).",
            "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}, "file": {"type": "string"}}, "required": ["name"]}
        },
        {
            "name": "novast_references",
            "description": "Definitions that reference a name: the blast radius of changing it.",
            "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}
        },
        {
            "name": "novast_apply",
            "description": format!("Apply symbol-addressed edits. Each file is re-parsed and the whole batch is rejected, with reasons, if any edit adds a syntax error or cannot be resolved. Writes are atomic.\n{EDIT_PROTOCOL}"),
            "inputSchema": {"type": "object", "properties": {
                "edits": {"type": "array", "items": {"type": "object"}},
                "dry_run": {"type": "boolean", "default": false}
            }, "required": ["edits"]}
        }
    ])
}

fn arg_str<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    a.get(k).and_then(Value::as_str).ok_or_else(|| format!("missing string argument `{k}`"))
}

type Seen = std::collections::HashMap<(String, String), u64>;

#[derive(Default)]
struct Session {
    seen: Seen,
    aliases: Vec<(String, String)>,
}

/// Run a tool; a panic becomes an error reply and a fresh workspace, not a dead server.
fn guarded(ws: &mut Workspace, sess: &mut Session, name: &str, args: &Value) -> Result<String, String> {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call(ws, sess, name, args)));
    r.unwrap_or_else(|_| {
        if let Ok(fresh) = Workspace::open(&ws.root.clone(), true) {
            *ws = fresh;
        }
        Err(format!("internal error in {name}; the workspace was reloaded"))
    })
}

fn call(ws: &mut Workspace, sess: &mut Session, name: &str, args: &Value) -> Result<String, String> {
    ws.refresh().map_err(|e| e.to_string())?;
    match name {
        "novast_context" => {
            let file = ws.rel(arg_str(args, "file")?);
            let line = args.get("line").and_then(Value::as_u64).ok_or("missing integer argument `line`")? as u32;
            let mut req = Request::new(file, line, args.get("budget").and_then(Value::as_u64).unwrap_or(4000) as u32);
            req.map_ratio = args.get("map_ratio").and_then(Value::as_f64).unwrap_or(0.0);
            req.task = args.get("task").and_then(Value::as_str).map(str::to_string);
            req.coverage = args.get("coverage").and_then(Value::as_f64);
            let delta = args.get("delta").and_then(Value::as_bool).unwrap_or(true);
            if delta {
                req.seen = sess.seen.clone();
            }
            req.aliases = sess.aliases.clone();
            let saved = ws.config.compress;
            if let Some(c) = args.get("compress").and_then(Value::as_str) {
                ws.config.compress = c.parse()?;
            }
            let built = context::build(ws, &req).map_err(|e| e.to_string());
            ws.config.compress = saved;
            let c = built?;
            if delta {
                context::remember(&mut sess.seen, &c);
            }
            for a in &c.aliases {
                if !sess.aliases.iter().any(|(x, n)| x == &a.0 || n == &a.1) {
                    sess.aliases.push(a.clone());
                }
            }
            let cov = c.coverage.map(|x| format!(", ~{:.0}% expected coverage", x * 100.0)).unwrap_or_default();
            Ok(format!("{}\n[{} / {} tokens{cov}]", c.text.trim_end(), c.tokens, c.budget))
        }
        "novast_pointer" => {
            let file = ws.rel(arg_str(args, "file")?);
            let line = args.get("line").and_then(Value::as_u64).ok_or("missing integer argument `line`")? as u32;
            let mut req = Request::new(file, line, args.get("budget").and_then(Value::as_u64).unwrap_or(1000) as u32);
            req.task = args.get("task").and_then(Value::as_str).map(str::to_string);
            let p = context::pointer(ws, &req, args.get("toc").and_then(Value::as_u64).unwrap_or(300) as u32).map_err(|e| e.to_string())?;
            Ok(p.text)
        }
        "novast_expand" => {
            let handles: Vec<String> = args
                .get("handles")
                .and_then(Value::as_array)
                .ok_or("missing array argument `handles`")?
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            let (text, _, missing) = context::expand(ws, &handles);
            if text.is_empty() {
                return Err(format!("not found: {}", missing.join(", ")));
            }
            Ok(if missing.is_empty() { text } else { format!("{text}\nnot found: {}", missing.join(", ")) })
        }
        "novast_rename" => {
            let file = args.get("file").and_then(Value::as_str).map(|f| ws.rel(f));
            let plan = novast_engine::codemod::rename(ws, arg_str(args, "old")?, arg_str(args, "new")?, file.as_deref())?;
            if !args.get("dry_run").and_then(Value::as_bool).unwrap_or(false) {
                weave::write(ws, &plan.changes).map_err(|e| e.to_string())?;
            }
            let diffs: String = plan.changes.iter().map(|c| c.diff.as_str()).collect();
            let left = if plan.left_alone.is_empty() {
                String::new()
            } else {
                format!("\nleft alone (same spelling, different thing): {}", plan.left_alone.join(", "))
            };
            Ok(format!("{} occurrences in {} file(s)\n{diffs}{left}", plan.occurrences, plan.changes.len()))
        }
        "novast_locate" => {
            let mut p = novast_engine::task::locate(&ws.index, &ws.history, arg_str(args, "task")?, 0, 1.0, 1.0);
            p.truncate(args.get("limit").and_then(Value::as_u64).unwrap_or(8).clamp(1, 50) as usize);
            Ok(report::locate_text(&p))
        }
        "novast_missing" => {
            let top = novast_engine::git::toplevel(&ws.root).ok_or("not a git repository")?;
            let touched: Vec<String> = match args.get("files").and_then(Value::as_array) {
                Some(a) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
                None => novast_engine::git::changed_files(&top).map_err(|e| e.to_string())?,
            };
            let h = novast_engine::git::History::load(&top, novast_engine::workspace::HISTORY_COMMITS);
            let mut m = novast_engine::task::missing(&h, &touched, 0, |f| top.join(f).exists());
            let min = args.get("min_confidence").and_then(Value::as_f64).unwrap_or(0.6);
            m.retain(|x| x.confidence >= min);
            m.truncate(10);
            Ok(report::missing_text(&m, touched.len()))
        }
        "novast_reset" => {
            let n = sess.seen.len();
            sess.seen.clear();
            sess.aliases.clear();
            Ok(format!("forgot {n} definitions"))
        }
        "novast_map" => {
            let c = context::map(ws, args.get("budget").and_then(Value::as_u64).unwrap_or(2000) as u32).map_err(|e| e.to_string())?;
            Ok(c.text)
        }
        "novast_skeleton" => {
            let file = ws.rel(arg_str(args, "file")?);
            context::skeleton(ws, &file).map_err(|e| e.to_string())
        }
        "novast_symbol" => {
            let file = args.get("file").and_then(Value::as_str).map(|f| ws.rel(f));
            Ok(report::symbol_text(ws, arg_str(args, "name")?, file.as_deref()))
        }
        "novast_references" => Ok(report::references_text(ws, arg_str(args, "name")?)),
        "novast_apply" => {
            let edits: Vec<Edit> =
                serde_json::from_value(args.get("edits").cloned().unwrap_or(Value::Null)).map_err(|e| format!("invalid edits: {e}"))?;
            let dry = args.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
            let changes = weave::plan(ws, &edits).map_err(|e| e.to_string())?;
            let drift = weave::drift(ws, &changes);
            if !dry {
                weave::write(ws, &changes).map_err(|e| e.to_string())?;
            }
            let mut out = String::new();
            for c in &changes {
                out.push_str(&c.diff);
            }
            if out.is_empty() {
                out.push_str("no changes");
            }
            for d in &drift {
                out.push_str(&format!("\nwarning: {d}"));
            }
            Ok(if dry { format!("dry run, nothing written\n{out}") } else { out })
        }
        _ => Err(format!("unknown tool `{name}`")),
    }
}

fn reply(out: &mut impl Write, id: &Value, result: Result<Value, (i64, String)>) -> std::io::Result<()> {
    let msg = match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err((code, m)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": m}}),
    };
    writeln!(out, "{msg}")?;
    out.flush()
}

pub fn serve(root: &Path) -> Result<()> {
    let mut ws = Workspace::open(root, true)?;
    let mut sess = Session::default();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                reply(&mut out, &Value::Null, Err((-32700, format!("parse error: {e}"))))?;
                continue;
            }
        };
        let Some(id) = msg.get("id").cloned() else { continue }; // notification
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL),
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "novast", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "Use novast_context before editing code at a location; it returns exactly the code that matters within a token budget. Use novast_apply for symbol-addressed, syntax-checked edits."
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools()})),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                Ok(match guarded(&mut ws, &mut sess, name, &args) {
                    Ok(text) => json!({"content": [{"type": "text", "text": text}], "isError": false}),
                    Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
                })
            }
            "resources/list" => Ok(json!({"resources": []})),
            "prompts/list" => Ok(json!({"prompts": []})),
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        reply(&mut out, &id, result)?;
    }
    Ok(())
}
