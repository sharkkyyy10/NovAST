//! End-to-end engine behavior on a small on-disk project.

use novast_engine::context::{self, Mode, Request};
use novast_engine::weave::{self, Edit};
use novast_engine::Workspace;
use std::fs;
use std::path::Path;

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    write(
        r,
        "src/types.ts",
        "export interface Payload {\n  messages: string[];\n  budget: number;\n}\n\nexport type Mode = 'full' | 'signature';\n",
    );
    write(
        r,
        "src/heatmap.ts",
        "import { Payload } from './types';\n\n/** Score lines by relevance. */\nexport function generateHeatmap(code: string, line: number): string {\n  const rows = code.split('\\n');\n  return rows.slice(Math.max(0, line - 5), line + 5).join('\\n');\n}\n\nexport function unrelated(): number {\n  let total = 0;\n  for (let i = 0; i < 100; i++) {\n    total += i;\n  }\n  return total;\n}\n",
    );
    write(
        r,
        "src/proxy.ts",
        "import { generateHeatmap } from './heatmap';\nimport { Payload } from './types';\nimport { unused } from './nowhere';\n\nexport class Proxy {\n  private cache = new Map<string, string>();\n\n  /** Build the payload. */\n  buildPayload(prompt: string, code: string, line: number): Payload {\n    const heatmap = generateHeatmap(code, line);\n    return { messages: [heatmap, prompt], budget: 4000 };\n  }\n\n  clear(): void {\n    this.cache.clear();\n  }\n}\n",
    );
    write(r, "src/main.ts", "import { Proxy } from './proxy';\n\nexport function main() {\n  const p = new Proxy();\n  return p.buildPayload('hi', 'code', 1);\n}\n");
    write(r, "node_modules/dep/index.js", "export function shouldNotBeIndexed() {}\n");
    write(r, ".gitignore", "generated/\n");
    write(r, "generated/out.ts", "export function alsoIgnored() {}\n");
    write(r, "README.md", "# not code\n");
    dir
}

fn open(dir: &tempfile::TempDir) -> Workspace {
    std::env::set_var("NOVAST_CACHE_DIR", dir.path().join(".cache-test"));
    Workspace::open(dir.path(), false).unwrap()
}

#[test]
fn index_respects_ignores() {
    let dir = project();
    let ws = open(&dir);
    let paths: Vec<&str> = ws.index.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["src/heatmap.ts", "src/main.ts", "src/proxy.ts", "src/types.ts"]);
}

#[test]
fn context_contains_dependencies_and_callers() {
    let dir = project();
    let ws = open(&dir);
    let c = context::build(&ws, &Request::new("src/proxy.ts", 10, 2000)).unwrap();
    assert_eq!(c.target.as_deref(), Some("Proxy.buildPayload"));
    assert_eq!(c.has("src/proxy.ts", "Proxy.buildPayload"), Some(Mode::Full));
    assert_eq!(c.has("src/proxy.ts", "Proxy"), Some(Mode::Header), "enclosing class header is always shown");
    assert!(c.has("src/heatmap.ts", "generateHeatmap").is_some(), "callee");
    assert!(c.has("src/types.ts", "Payload").is_some(), "return type");
    assert!(c.has("src/main.ts", "main").is_some(), "caller");
    // Used imports kept, unused dropped.
    assert!(c.text.contains("import { generateHeatmap } from './heatmap';"));
    assert!(!c.text.contains("nowhere"));
    // Target file is last, others in path order.
    let headers: Vec<&str> = c.text.lines().filter(|l| l.starts_with("## ")).collect();
    assert_eq!(headers.last().unwrap(), &"## src/proxy.ts (target: Proxy.buildPayload)");
    let mut others: Vec<&str> = headers[..headers.len() - 1].to_vec();
    let sorted = {
        let mut s = others.clone();
        s.sort();
        s
    };
    assert_eq!(others, sorted);
    others.clear();
    assert!(c.tokens <= 2000);
}

#[test]
fn budget_is_never_exceeded() {
    let dir = project();
    let ws = open(&dir);
    for f in ["src/proxy.ts", "src/heatmap.ts", "src/main.ts", "src/types.ts"] {
        let rows = fs::read_to_string(dir.path().join(f)).unwrap().lines().count() as u32;
        for line in 1..=rows {
            for budget in [60, 120, 250, 500, 1000, 3000] {
                let c = context::build(&ws, &Request::new(f, line, budget)).unwrap();
                let real = ws.tok.count(&c.text);
                assert!(real <= budget, "{f}:{line} budget {budget}: {real} tokens");
                assert_eq!(real, c.tokens);
            }
        }
    }
}

#[test]
fn output_is_deterministic() {
    let dir = project();
    let ws = open(&dir);
    let a = context::build(&ws, &Request::new("src/proxy.ts", 10, 800)).unwrap();
    let b = context::build(&ws, &Request::new("src/proxy.ts", 10, 800)).unwrap();
    assert_eq!(a.text, b.text);
}

#[test]
fn map_is_a_cursor_independent_prefix() {
    let dir = project();
    let ws = open(&dir);
    let mut r1 = Request::new("src/proxy.ts", 10, 1500);
    r1.map_ratio = 0.3;
    let mut r2 = Request::new("src/heatmap.ts", 5, 1500);
    r2.map_ratio = 0.3;
    let a = context::build(&ws, &r1).unwrap();
    let b = context::build(&ws, &r2).unwrap();
    let m = context::map(&ws, 450).unwrap();
    assert!(!m.text.is_empty());
    assert!(a.text.starts_with(&m.text) && b.text.starts_with(&m.text), "both requests share the map prefix byte for byte");
    assert!(a.tokens <= 1500 && b.tokens <= 1500);
}

#[test]
fn oversized_target_is_windowed() {
    let dir = tempfile::tempdir().unwrap();
    let mut body = String::from("export function huge(x: number): number {\n");
    for i in 0..400 {
        body.push_str(&format!("  x = x * {i} + Math.floor(x / {});\n", i + 1));
    }
    body.push_str("  return x;\n}\n");
    write(dir.path(), "big.ts", &body);
    let ws = open(&dir);
    let c = context::build(&ws, &Request::new("big.ts", 200, 500)).unwrap();
    assert_eq!(c.has("big.ts", "huge"), Some(Mode::Window));
    assert!(c.tokens <= 500);
    assert!(c.text.contains("x * 198"), "rows around the cursor are shown");
    assert!(c.text.contains("export function huge"), "signature kept");
}

#[test]
fn skeleton_hides_bodies_only() {
    let dir = project();
    let ws = open(&dir);
    let s = context::skeleton(&ws, "src/proxy.ts").unwrap();
    assert!(s.contains("buildPayload(prompt: string, code: string, line: number): Payload {"));
    assert!(!s.contains("const heatmap"));
    assert!(s.contains("private cache"));
    assert!(s.contains("/** Build the payload. */"));
}

#[test]
fn weave_replace_keeps_docs_and_indentation() {
    let dir = project();
    let ws = open(&dir);
    let edits = vec![Edit::ReplaceSymbol {
        file: Some("src/proxy.ts".into()),
        symbol: "Proxy.buildPayload".into(),
        code: "buildPayload(prompt: string, code: string, line: number): Payload {\n  return { messages: [prompt], budget: line };\n}"
            .into(),
    }];
    let changes = weave::plan(&ws, &edits).unwrap();
    weave::write(&ws, &changes).unwrap();
    let after = fs::read_to_string(dir.path().join("src/proxy.ts")).unwrap();
    assert!(after.contains("  /** Build the payload. */\n  buildPayload(prompt: string, code: string, line: number): Payload {\n    return { messages: [prompt], budget: line };\n  }\n"), "{after}");
    assert!(changes[0].diff.contains("-    const heatmap"));
}

#[test]
fn weave_insert_delete_append_create() {
    let dir = project();
    let ws = open(&dir);
    let edits = weave::parse_edits(
        r#"```json
        [{"op":"insert_after","symbol":"Proxy.clear","file":"src/proxy.ts","code":"size(): number {\n  return this.cache.size;\n}"},
         {"op":"delete_symbol","symbol":"unrelated"},
         {"op":"append","file":"src/main.ts","code":"export const VERSION = 2;"},
         {"op":"create_file","file":"src/new.ts","code":"export const x = 1;"}]
        ```"#,
    )
    .unwrap();
    let changes = weave::plan(&ws, &edits).unwrap();
    weave::write(&ws, &changes).unwrap();
    let proxy = fs::read_to_string(dir.path().join("src/proxy.ts")).unwrap();
    assert!(proxy.contains("    this.cache.clear();\n  }\n\n  size(): number {\n    return this.cache.size;\n  }\n}"), "{proxy}");
    let heat = fs::read_to_string(dir.path().join("src/heatmap.ts")).unwrap();
    assert!(!heat.contains("unrelated"));
    assert!(fs::read_to_string(dir.path().join("src/main.ts")).unwrap().ends_with("export const VERSION = 2;\n"));
    assert_eq!(fs::read_to_string(dir.path().join("src/new.ts")).unwrap(), "export const x = 1;\n");
}

#[test]
fn weave_rejects_syntax_errors_and_explains() {
    let dir = project();
    let ws = open(&dir);
    let before = fs::read_to_string(dir.path().join("src/proxy.ts")).unwrap();
    let edits =
        vec![Edit::ReplaceSymbol { file: None, symbol: "Proxy.clear".into(), code: "clear(): void {\n  this.cache.clear(;\n".into() }];
    let err = weave::plan(&ws, &edits).unwrap_err();
    assert!(err.to_string().contains("introduces syntax errors"), "{err}");
    assert_eq!(fs::read_to_string(dir.path().join("src/proxy.ts")).unwrap(), before, "nothing written");
}

#[test]
fn weave_rejects_bad_targets() {
    let dir = project();
    let ws = open(&dir);
    let cases = vec![
        (Edit::Replace { file: "src/proxy.ts".into(), search: "import".into(), replace: "x".into() }, "matched 3 times"),
        (Edit::DeleteSymbol { file: Some("src/proxy.ts".into()), symbol: "nope".into() }, "no symbol `nope`"),
        (Edit::CreateFile { file: "../escape.ts".into(), code: "x".into() }, "escapes the workspace"),
        (Edit::CreateFile { file: "src/main.ts".into(), code: "x".into() }, "already exists"),
        (Edit::Append { file: "src/missing.ts".into(), code: "x".into() }, "does not exist"),
    ];
    for (e, want) in cases {
        let err = weave::plan(&ws, &[e]).unwrap_err().to_string();
        assert!(err.contains(want), "expected `{want}` in `{err}`");
    }
    let overlap = vec![
        Edit::ReplaceSymbol { file: Some("src/proxy.ts".into()), symbol: "Proxy.clear".into(), code: "clear(): void {}".into() },
        Edit::DeleteSymbol { file: Some("src/proxy.ts".into()), symbol: "Proxy.clear".into() },
    ];
    assert!(weave::plan(&ws, &overlap).unwrap_err().to_string().contains("overlap"));
}

#[test]
fn cache_round_trip_is_identical() {
    let dir = project();
    let cache = dir.path().join(".cache-rt");
    let (a, s1) = novast_engine::index::build_with_cache(dir.path(), Some(&cache)).unwrap();
    let (b, s2) = novast_engine::index::build_with_cache(dir.path(), Some(&cache)).unwrap();
    assert_eq!(s1.parsed, 4);
    assert_eq!(s2.parsed, 0);
    assert_eq!(s2.reused, 4);
    assert_eq!(a.files, b.files);
}

#[test]
fn coverage_is_reported_and_auto_budget_shrinks() {
    let dir = project();
    let ws = open(&dir);
    let full = context::build(&ws, &Request::new("src/proxy.ts", 10, 3000)).unwrap();
    let cov = full.coverage.expect("the shipped prior estimates coverage");
    assert!((0.0..=1.0).contains(&cov));
    let mut r = Request::new("src/proxy.ts", 10, 3000);
    r.coverage = Some((cov * 0.5).max(0.01));
    let auto = context::build(&ws, &r).unwrap();
    assert!(auto.budget <= 3000 && auto.tokens <= auto.budget);
    assert!(auto.coverage.unwrap() >= r.coverage.unwrap() - 1e-9 || auto.budget == 3000);
    // Rank-only and learned packings both respect the budget.
    for lv in [Some(true), Some(false)] {
        let mut q = Request::new("src/proxy.ts", 10, 600);
        q.learned_values = lv;
        assert!(context::build(&ws, &q).unwrap().tokens <= 600);
    }
}

#[test]
fn delta_skips_unchanged_and_resends_changed() {
    let dir = project();
    let ws = open(&dir);
    let first = context::build(&ws, &Request::new("src/proxy.ts", 10, 3000)).unwrap();
    let mut seen = std::collections::HashMap::new();
    context::remember(&mut seen, &first);
    assert!(seen.keys().any(|(f, q)| f == "src/types.ts" && q == "Payload"));
    let mut r = Request::new("src/proxy.ts", 14, 3000);
    r.seen = seen.clone();
    let second = context::build(&ws, &r).unwrap();
    assert!(second.already_shown.iter().any(|a| a == "src/types.ts::Payload"));
    assert!(second.text.contains("## already in your context, unchanged: "));
    assert!(second.has("src/types.ts", "Payload").is_none());
    // A changed definition is sent again.
    let key = ("src/types.ts".to_string(), "Payload".to_string());
    seen.insert(key, 1);
    let mut r = Request::new("src/proxy.ts", 14, 3000);
    r.seen = seen;
    let third = context::build(&ws, &r).unwrap();
    assert!(!third.already_shown.iter().any(|a| a == "src/types.ts::Payload"));
}

#[test]
fn drift_lists_callers_outside_the_edit() {
    let dir = project();
    let ws = open(&dir);
    let edits = vec![Edit::ReplaceSymbol {
        file: Some("src/heatmap.ts".into()),
        symbol: "generateHeatmap".into(),
        code: "export function generateHeatmap(code: string, line: number, radius: number): string {\n  return code;\n}".into(),
    }];
    let changes = weave::plan(&ws, &edits).unwrap();
    let d = weave::drift(&ws, &changes);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].kind, "signature_changed");
    assert!(d[0].after.contains("radius: number"));
    assert!(d[0].callers.iter().any(|c| c.starts_with("src/proxy.ts:") && c.ends_with("Proxy.buildPayload")), "{:?}", d[0].callers);
    // Body-only change: no drift.
    let body = vec![Edit::ReplaceSymbol {
        file: Some("src/heatmap.ts".into()),
        symbol: "generateHeatmap".into(),
        code: "export function generateHeatmap(code: string, line: number): string {\n  return code.trim();\n}".into(),
    }];
    assert!(weave::drift(&ws, &weave::plan(&ws, &body).unwrap()).is_empty());
    // Removal with callers left behind.
    let del = vec![Edit::DeleteSymbol { file: Some("src/heatmap.ts".into()), symbol: "generateHeatmap".into() }];
    let d = weave::drift(&ws, &weave::plan(&ws, &del).unwrap());
    assert_eq!(d[0].kind, "removed");
}

fn verbose_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mut a = String::from("export interface ConfigurationDescriptor {\n  name: string;\n}\n\n");
    for i in 0..12 {
        a.push_str(&format!(
            "/** Builds descriptor {i}. */\nexport function buildConfigurationDescriptor{i}(previousConfigurationDescriptor: ConfigurationDescriptor): ConfigurationDescriptor {{\n  // copy the previous descriptor\n\n  const nextConfigurationDescriptor = {{ ...previousConfigurationDescriptor }};\n\n  // and rename it\n  nextConfigurationDescriptor.name = previousConfigurationDescriptor.name + '{i}';\n  return nextConfigurationDescriptor;\n}}\n\n"
        ));
    }
    a.push_str("export function main(): ConfigurationDescriptor {\n  let d: ConfigurationDescriptor = { name: 'x' };\n");
    for i in 0..12 {
        a.push_str(&format!("  d = buildConfigurationDescriptor{i}(d);\n"));
    }
    a.push_str("  return d;\n}\n");
    write(dir.path(), "src/conf.ts", &a);
    dir
}

#[test]
fn compression_levels_keep_budget_and_round_trip() {
    use novast_engine::config::Compress;
    let dir = verbose_project();
    let mut ws = open(&dir);
    let rows = fs::read_to_string(dir.path().join("src/conf.ts")).unwrap().lines().count() as u32;
    for level in [Compress::None, Compress::Safe, Compress::Max] {
        ws.config.compress = level;
        for line in (1..=rows).step_by(7) {
            for budget in [150, 400, 1200] {
                let c = context::build(&ws, &Request::new("src/conf.ts", line, budget)).unwrap();
                assert!(ws.tok.count(&c.text) <= budget, "{level:?} {line} {budget}");
            }
        }
    }
    // safe: no blank rows and no comment rows inside bodies; doc comments stay.
    ws.config.compress = Compress::Safe;
    let safe = context::build(&ws, &Request::new("src/conf.ts", 7, 3000)).unwrap();
    assert!(!safe.text.lines().any(|l| l.trim().is_empty()), "{}", safe.text);
    assert!(!safe.text.contains("// copy the previous descriptor"));
    assert!(safe.text.contains("/** Builds descriptor 0. */"));
    // max: aliases with a legend, losslessly expandable.
    ws.config.compress = Compress::Max;
    let max = context::build(&ws, &Request::new("src/conf.ts", 7, 3000)).unwrap();
    assert!(!max.aliases.is_empty(), "{}", max.text);
    assert!(max.text.contains(novast_engine::alias::LEGEND));
    let body: String = max.text.lines().filter(|l| !l.starts_with(novast_engine::alias::LEGEND)).collect::<Vec<_>>().join("\n");
    let expanded = novast_engine::alias::expand(&body, &max.aliases);
    assert!(expanded.contains("previousConfigurationDescriptor"));
    assert!(!max.aliases.iter().any(|(a, _)| expanded.contains(a.as_str())));
    // Same budget, fewer or equal tokens per definition shown.
    assert!(max.included.len() >= safe.included.len());
}

#[test]
fn edit_symbol_and_tolerant_matching() {
    let dir = verbose_project();
    let ws = open(&dir);
    // Exact find inside one definition.
    let e = vec![Edit::EditSymbol {
        file: Some("src/conf.ts".into()),
        symbol: "buildConfigurationDescriptor3".into(),
        find: "+ '3';".into(),
        replace: "+ '-three';".into(),
    }];
    let ch = weave::plan(&ws, &e).unwrap();
    assert!(ch[0].after.contains("previousConfigurationDescriptor.name + '-three';"));
    assert_eq!(ch[0].after.matches("'-three'").count(), 1);
    // The model saw compressed code (no blank line, no comment): still applies.
    let e = vec![Edit::EditSymbol {
        file: Some("src/conf.ts".into()),
        symbol: "buildConfigurationDescriptor5".into(),
        find: "  const nextConfigurationDescriptor = { ...previousConfigurationDescriptor };\n  nextConfigurationDescriptor.name = previousConfigurationDescriptor.name + '5';".into(),
        replace: "  const nextConfigurationDescriptor = { ...previousConfigurationDescriptor, name: 'five' };".into(),
    }];
    let ch = weave::plan(&ws, &e).unwrap();
    assert!(
        ch[0].after.contains("  const nextConfigurationDescriptor = { ...previousConfigurationDescriptor, name: 'five' };\n  return"),
        "{}",
        ch[0].after
    );
    // A find shared by several definitions is rejected unless scoped.
    let e = vec![Edit::Replace { file: "src/conf.ts".into(), search: "return nextConfigurationDescriptor;".into(), replace: "x".into() }];
    assert!(weave::plan(&ws, &e).unwrap_err().to_string().contains("matched 12 times"));
    let e = vec![Edit::EditSymbol { file: None, symbol: "main".into(), find: "not there".into(), replace: "x".into() }];
    assert!(weave::plan(&ws, &e).unwrap_err().to_string().contains("was not found inside `main`"));
}

#[test]
fn rename_is_syntax_aware_and_guarded() {
    let dir = project();
    write(dir.path(), "src/notes.ts", "// generateHeatmap is mentioned here\nexport const label = 'generateHeatmap';\n");
    let ws = open(&dir);
    let plan = novast_engine::codemod::rename(&ws, "generateHeatmap", "buildHeatmap", None).unwrap();
    let paths: Vec<&str> = plan.changes.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(paths, vec!["src/heatmap.ts", "src/proxy.ts"]);
    let proxy = &plan.changes[1].after;
    assert!(proxy.contains("import { buildHeatmap } from './heatmap';") && proxy.contains("const heatmap = buildHeatmap(code, line);"));
    assert!(!plan.changes.iter().any(|c| c.after.contains("generateHeatmap(")));
    // Strings and comments are untouched (the notes file is not even a reference).
    assert!(!paths.contains(&"src/notes.ts"));
    assert!(novast_engine::codemod::rename(&ws, "nope", "x", None).unwrap_err().contains("no definition"));
    assert!(novast_engine::codemod::rename(&ws, "unrelated", "Proxy", None).unwrap_err().contains("already defined"));
    assert!(novast_engine::codemod::rename(&ws, "unrelated", "1bad", None).unwrap_err().contains("plain identifiers"));
}

#[test]
fn pointer_offers_and_expand_delivers() {
    let dir = verbose_project();
    let ws = open(&dir);
    let rows = fs::read_to_string(dir.path().join("src/conf.ts")).unwrap().lines().count() as u32;
    let p = context::pointer(&ws, &Request::new("src/conf.ts", rows - 2, 250), 300).unwrap();
    assert!(p.text.contains(context::TOC_HEADER), "{}", p.text);
    assert!(!p.toc.is_empty());
    assert_eq!(p.tokens, ws.tok.count(&p.text));
    let shown: Vec<(String, String)> = p.base.included.iter().map(|i| (i.file.clone(), i.symbol.clone())).collect();
    assert!(p.toc.iter().all(|e| !shown.contains(&(e.file.clone(), e.symbol.clone()))), "TOC never repeats what was sent");
    let handle = format!("{}::{}", p.toc[0].file, p.toc[0].symbol);
    let (text, tokens, missing) = context::expand(&ws, &[handle, "src/x.ts::Nope".into()]);
    assert!(text.contains(&format!("## {} ({})", p.toc[0].file, p.toc[0].symbol)));
    assert!(tokens > 0);
    assert_eq!(missing, vec!["src/x.ts::Nope".to_string()]);
}
