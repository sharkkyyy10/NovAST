//! Pilot: does a real model choose better from a table of contents than the learned ranker?
//! See PROTOCOL.md. Usage: push-pull <repo-dir> <tasks.json> <out.jsonl> <commits.txt> <scan> <model>
//! where the model is `ollama:NAME` or `agy:NAME`.
use anyhow::{Context as _, Result};
use novast_engine::bench::{collect, Case, Options, Use};
use novast_engine::context::{self, Mode, Pointer, Request, TocEntry};
use novast_engine::lang::SymKind;
use novast_engine::{config::Config, index::SymId};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::Path;

const BASE: u32 = 1000;
const TOCS: [u32; 1] = [1000];
const CAP: u32 = 3000;
/// Handle in the request plus file header in the reply, as `novast bench --pager` charges.
const PER_ITEM: u32 = 8;
const DRAWS: u64 = 200;

/// Lower-case words, with camelCase and snake_case split.
fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in s.split(|c: char| !c.is_alphanumeric()) {
        let mut cur = String::new();
        let mut lower = false;
        for c in w.chars() {
            if c.is_uppercase() && lower {
                out.push(std::mem::take(&mut cur));
            }
            lower = c.is_lowercase() || c.is_numeric();
            cur.extend(c.to_lowercase());
        }
        out.push(cur);
    }
    out.retain(|w| w.len() > 1);
    out
}

struct Def {
    file: String,
    symbol: String,
    tokens: u32,
    bm25: f64,
}

/// Every definition, scored by BM25 (k1 1.2, b 0.75) against the task.
fn bm25(case: &Case, task: &str) -> Vec<Def> {
    let ws = &case.ws;
    let mut defs = Vec::new();
    let mut docs: Vec<HashMap<String, f64>> = Vec::new();
    for (f, fi) in ws.index.files.iter().enumerate() {
        let Some(t) = ws.text(f as u32) else { continue };
        let Some(src) = ws.source.read(&fi.path) else { continue };
        for (i, s) in fi.symbols.iter().enumerate() {
            if s.kind == SymKind::Container {
                continue;
            }
            let _: SymId = (f as u32, i as u32);
            let mut tf: HashMap<String, f64> = HashMap::new();
            let body = src.get(s.start_byte as usize..s.end_byte as usize).unwrap_or("");
            for w in words(&fi.path).into_iter().chain(words(&s.qual)).chain(words(body)) {
                *tf.entry(w).or_default() += 1.0;
            }
            docs.push(tf);
            defs.push(Def { file: fi.path.clone(), symbol: s.qual.clone(), tokens: t.cost(s.start_row, s.end_row), bm25: 0.0 });
        }
    }
    let n = docs.len() as f64;
    let len: Vec<f64> = docs.iter().map(|d| d.values().sum()).collect();
    let avg = len.iter().sum::<f64>() / n.max(1.0);
    let q: HashSet<String> = words(task).into_iter().collect();
    // Sorted so that floating-point sums do not depend on hash order.
    let mut q: Vec<String> = q.into_iter().collect();
    q.sort();
    for w in q {
        let df = docs.iter().filter(|d| d.contains_key(&w)).count() as f64;
        let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln();
        for (k, d) in docs.iter().enumerate() {
            if let Some(tf) = d.get(&w) {
                defs[k].bm25 += idf * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * len[k] / avg));
            }
        }
    }
    defs
}

type Key = (String, String);

#[derive(Default)]
struct Pick {
    items: Vec<Key>,
    tokens: u32,
}

/// Take items in order, skipping what no longer fits. The same rule for every chooser.
fn fill<'a>(order: impl Iterator<Item = (&'a str, &'a str, u32)>, budget: u32, max_items: usize) -> Pick {
    let mut p = Pick { items: Vec::new(), tokens: 0 };
    for (f, s, t) in order {
        if p.items.len() >= max_items {
            break;
        }
        if p.tokens + t + PER_ITEM <= budget {
            p.tokens += t + PER_ITEM;
            p.items.push((f.to_string(), s.to_string()));
        }
    }
    p
}

fn toc_fill(order: &[&TocEntry], budget: u32, max_items: usize) -> Pick {
    fill(order.iter().map(|e| (e.file.as_str(), e.symbol.as_str(), e.tokens)), budget, max_items)
}

/// What a method showed, as sets. `full` are the definitions sent whole.
struct Shown {
    any: HashSet<Key>,
    full: HashSet<Key>,
}

fn shown(ctx: Option<&context::Context>, extra: &[Key]) -> Shown {
    let mut s = Shown { any: HashSet::new(), full: HashSet::new() };
    for i in ctx.iter().flat_map(|c| &c.included) {
        let k = (i.file.clone(), i.symbol.clone());
        if i.mode == Mode::Full {
            s.full.insert(k.clone());
        }
        s.any.insert(k);
    }
    for k in extra {
        s.full.insert(k.clone());
        s.any.insert(k.clone());
    }
    s
}

fn score(case: &Case, s: &Shown) -> Value {
    let cov = case.modified.iter().filter(|m| s.any.contains(m)).count()
        + case.used.iter().filter(|u| u.any.iter().any(|k| s.any.contains(k))).count();
    let edit = case.modified.iter().filter(|m| s.full.contains(m)).count();
    json!({"covered": cov, "needs": case.modified.len() + case.used.len(), "edits_full": edit, "edits": case.modified.len()})
}

/// Needs that are listed and not in the base: the only ones a choice can win.
fn reachable(case: &Case, p: &Pointer) -> (Vec<Key>, Vec<Use>) {
    let base = shown(Some(&p.base), &[]);
    let listed: HashSet<Key> = p.toc.iter().map(|e| (e.file.clone(), e.symbol.clone())).collect();
    (
        case.modified.iter().filter(|m| !base.any.contains(m) && listed.contains(m)).cloned().collect(),
        case.used
            .iter()
            .filter(|u| !u.any.iter().any(|k| base.any.contains(k)) && u.any.iter().any(|k| listed.contains(k)))
            .cloned()
            .collect(),
    )
}

fn hits(r: &(Vec<Key>, Vec<Use>), pick: &[Key]) -> usize {
    let got: HashSet<&Key> = pick.iter().collect();
    r.0.iter().filter(|m| got.contains(m)).count() + r.1.iter().filter(|u| u.any.iter().any(|k| got.contains(k))).count()
}

const SYSTEM: &str = "You are a senior engineer about to fix an issue. You are shown the code around the place where the change starts, \
and a table of contents of other definitions in the repository. Each entry is a definition name followed by its cost in tokens. \
Decide which definitions you must read or change to do the work. Ask only for those: every request costs its tokens, and you may spend at most 3000 in total. \
Put the most important first. Answer with JSON: {\"expand\": [\"path/to/file::Definition.name\", ...]}. Use names exactly as listed. If nothing more is needed, answer {\"expand\": []}.";

/// Give way to other programs on the GPU: unload our model and wait until they are gone.
fn wait_for_gpu(model: &str) {
    let busy = || {
        std::process::Command::new("nvidia-smi")
            .args(["--query-compute-apps=process_name", "--format=csv,noheader"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).lines().any(|l| !l.trim().is_empty() && !l.contains("ollama")))
            .unwrap_or(false)
    };
    if !busy() {
        return;
    }
    let _ = ureq::post("http://127.0.0.1:11434/api/generate").send_json(json!({"model": model, "keep_alive": 0}));
    // A full quiet minute, so a gap between two stages of someone's queue is not taken.
    let mut quiet = 0;
    while quiet < 4 {
        std::thread::sleep(std::time::Duration::from_secs(15));
        quiet = if busy() { 0 } else { quiet + 1 };
    }
}

/// One reply: `text`, token counts, seconds, turns. Cached by everything that determines it.
fn ask(model: &str, task: &str, context: &str, cache: &Path) -> Result<Value> {
    let user = format!("# Issue\n{task}\n\n# Code\n{context}\n\nWhich definitions do you need?");
    let (host, name) = model.split_once(':').context("model is host:name")?;
    let body = if host == "ollama" {
        json!({
            "model": name, "stream": false,
            "options": {"temperature": 0, "seed": 1, "num_ctx": 12288, "num_predict": 800},
            "format": {"type": "object", "properties": {"expand": {"type": "array", "maxItems": 30, "items": {"type": "string"}}}, "required": ["expand"]},
            "messages": [{"role": "system", "content": SYSTEM}, {"role": "user", "content": user}],
        })
    } else {
        json!({"model": model, "prompt": format!("Do not use any tools. Do not look anything up. Answer from this message alone, with the JSON only.\n\n{SYSTEM}\n\n{user}")})
    };
    let mut body = body;
    if name.contains("qwen3.5") {
        // Part of the model on the GPU, so other jobs on it keep their memory.
        body["think"] = json!(false);
        body["options"]["num_gpu"] = json!(14);
        body["options"]["num_ctx"] = json!(8192);
    }
    if name.contains("devstral") {
        body["options"]["num_ctx"] = json!(8192);
    }
    let mut h = std::hash::DefaultHasher::new();
    body.to_string().hash(&mut h);
    let f = cache.join(format!("{:016x}.json", h.finish()));
    let v: Value = match std::fs::read_to_string(&f) {
        Ok(t) => serde_json::from_str(&t)?,
        Err(_) => {
            let v: Value = if host == "ollama" {
                wait_for_gpu(name);
                ureq::post("http://127.0.0.1:11434/api/chat")
                    .timeout(std::time::Duration::from_secs(1200))
                    .send_json(&body)
                    .context("ollama")?
                    .into_json()?
            } else {
                // An empty folder, so there is nothing of the machine's to see.
                let empty = std::env::temp_dir().join("push-pull-empty");
                std::fs::create_dir_all(&empty)?;
                let o = std::process::Command::new("timeout")
                    .args(["240", "agy", "--sandbox", "--mode", "plan", "--model", name, "--output-format", "json", "-p"])
                    .arg(body["prompt"].as_str().unwrap_or(""))
                    .current_dir(&empty)
                    .stdin(std::process::Stdio::null())
                    .output()?;
                let v: Value = serde_json::from_slice(&o.stdout)
                    .with_context(|| format!("agy: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))?;
                anyhow::ensure!(v["status"] == "SUCCESS", "agy: {v}");
                v
            };
            std::fs::write(&f, v.to_string())?;
            v
        }
    };
    Ok(if host == "ollama" {
        json!({"text": v["message"]["content"], "input": v["prompt_eval_count"], "output": v["eval_count"], "turns": 1,
            "seconds": (v["prompt_eval_duration"].as_f64().unwrap_or(0.0) + v["eval_duration"].as_f64().unwrap_or(0.0)) / 1e9})
    } else {
        json!({"text": v["response"], "input": v["usage"]["input_tokens"], "output": v["usage"]["output_tokens"], "turns": v["num_turns"], "seconds": v["duration_seconds"]})
    })
}

/// What became of the model's requests.
#[derive(Default)]
struct Asked {
    pick: Pick,
    requests: usize,
    /// Served although not in the table of contents.
    unlisted: usize,
    /// Already shown in full by the base.
    already: usize,
    over_cap: usize,
    unknown: usize,
    valid: bool,
}

/// Serve the model's handles as `novast expand` does: any real definition, listed or not.
/// A bare name is accepted when only one listed entry has it.
fn serve(reply: &Value, case: &Case, p: &Pointer) -> Asked {
    let mut a = Asked::default();
    let text = reply["text"].as_str().unwrap_or("");
    let text = text.find('{').zip(text.rfind('}')).filter(|(a, b)| a < b).map(|(a, b)| &text[a..=b]).unwrap_or("");
    let Ok(v) = serde_json::from_str::<Value>(text) else { return a };
    a.valid = true;
    let ix = &case.ws.index;
    let base = shown(Some(&p.base), &[]);
    let mut got: HashSet<Key> = HashSet::new();
    for h in v["expand"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let h = h.split('(').next().unwrap_or(h).trim();
        let (file, sym) = h.split_once("::").unwrap_or(("", h));
        let sym = sym.replace("::", ".");
        let by_name: Vec<&TocEntry> = p.toc.iter().filter(|e| e.symbol == sym).collect();
        let id = ix.lookup(&sym, Some(file)).into_iter().find(|id| ix.file(*id).path == file && ix.sym(*id).qual == sym).or_else(|| {
            let e = (by_name.len() == 1).then(|| by_name[0])?;
            ix.lookup(&e.symbol, Some(&e.file)).into_iter().find(|id| ix.file(*id).path == e.file && ix.sym(*id).qual == e.symbol)
        });
        let Some(id) = id else {
            a.unknown += 1;
            continue;
        };
        let (path, s) = (ix.file(id).path.clone(), ix.sym(id));
        let key = (path.clone(), s.qual.clone());
        if got.contains(&key) {
            continue;
        }
        if base.full.contains(&key) {
            a.already += 1;
            continue;
        }
        let Some(t) = case.ws.text(id.0) else { continue };
        let cost = t.cost(s.start_row, s.end_row) + PER_ITEM;
        if a.pick.tokens + cost > CAP {
            a.over_cap += 1;
            continue;
        }
        a.requests += 1;
        a.unlisted += !p.toc.iter().any(|e| e.file == key.0 && e.symbol == key.1) as usize;
        a.pick.tokens += cost;
        let inside = format!("{}.", s.qual);
        for m in ix.file(id).symbols.iter().filter(|m| m.qual == s.qual || m.qual.starts_with(&inside)) {
            let k = (path.clone(), m.qual.clone());
            if got.insert(k.clone()) {
                a.pick.items.push(k);
            }
        }
    }
    a
}

/// Raw lines of the target file around the cursor, growing both ways.
fn window(case: &Case, budget: u32) -> (Shown, u32) {
    let mut s = shown(None, &[]);
    let Some(&fid) = case.ws.index.by_path.get(&case.file) else { return (s, 0) };
    let Some(t) = case.ws.text(fid) else { return (s, 0) };
    let last = t.rows().saturating_sub(1);
    let (mut a, mut b) = ((case.line - 1).min(last), (case.line - 1).min(last));
    loop {
        let before = (a, b);
        if a > 0 && t.cost(a - 1, b) <= budget {
            a -= 1;
        }
        if b < last && t.cost(a, b + 1) <= budget {
            b += 1;
        }
        if (a, b) == before {
            break;
        }
    }
    for d in &case.ws.index.files[fid as usize].symbols {
        if d.start_row >= a && d.start_row <= b {
            let k = (case.file.clone(), d.qual.clone());
            if d.end_row <= b {
                s.full.insert(k.clone());
            }
            s.any.insert(k);
        }
    }
    (s, t.cost(a, b))
}

/// Small deterministic generator for the random baselines.
fn shuffle<T>(v: &mut [T], state: &mut u64) {
    for i in (1..v.len()).rev() {
        *state = state.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        v.swap(i, ((z ^ (z >> 31)) % (i as u64 + 1)) as usize);
    }
}

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (root, tasks, out) = (Path::new(&a[1]), &a[2], &a[3]);
    let (keep, scan, model): (HashSet<String>, usize, &str) =
        (std::fs::read_to_string(&a[4])?.lines().map(str::to_string).collect(), a[5].parse()?, &a[6]);
    let cache = Path::new("cache");
    std::fs::create_dir_all(cache)?;
    let tasks: HashMap<String, Value> = serde_json::from_str(&std::fs::read_to_string(tasks)?)?;
    let repo = root.file_name().unwrap_or_default().to_string_lossy().replace("__", "/");
    let t0 = std::time::Instant::now();
    let mut cases = collect(root, &Options { commits: scan, ..Default::default() }, &Config::default())?;
    let scanned = cases.len();
    cases.retain(|c| keep.contains(&c.commit));
    eprintln!("{repo}: {} of {scanned} replayed commits kept, {:.0?}", cases.len(), t0.elapsed());
    let task = |c: &Case| {
        let t = &tasks[&c.commit];
        format!("{}\n\n{}", t["title"].as_str().unwrap_or(""), t["body"].as_str().unwrap_or(""))
    };
    // `list:task` / `list:plain`: no model, only what an ideal agent could reach.
    if let Some(kind) = model.strip_prefix("list:") {
        let mut w = std::io::BufWriter::new(std::fs::File::create(out)?);
        let rows: Vec<Result<Value>> = cases
            .par_iter()
            .map(|c| {
                let mut req = Request::new(c.file.clone(), c.line, BASE);
                req.history_from = c.position;
                req.task = (kind == "task").then(|| task(c));
                let mut v = json!({"commit": c.commit, "date": tasks[&c.commit]["date"], "repo": repo});
                for toc in [1000, 2500] {
                    let p = context::pointer(&c.ws, &req, toc)?;
                    let listed: Vec<Key> = p.toc.iter().map(|e| (e.file.clone(), e.symbol.clone())).collect();
                    v[format!("toc{toc}")] = json!({"base": score(c, &shown(Some(&p.base), &[])), "ideal": score(c, &shown(Some(&p.base), &listed)), "tokens": p.tokens});
                }
                Ok(v)
            })
            .collect();
        for v in rows {
            writeln!(w, "{}", v?)?;
        }
        return Ok(());
    }
    let point = |c: &Case, toc: u32| {
        let mut req = Request::new(c.file.clone(), c.line, BASE);
        req.history_from = c.position;
        context::pointer(&c.ws, &req, toc)
    };
    // `solve:<records.jsonl>`: no model. Write out the contexts to be tested, from the choices already on record.
    if let Some(records) = model.strip_prefix("solve:") {
        let mut replies: HashMap<String, Value> = HashMap::new();
        for l in std::fs::read_to_string(records)?.lines() {
            let v: Value = serde_json::from_str(l)?;
            if v["method"] == "model" {
                replies.insert(v["commit"].as_str().unwrap_or("").to_string(), json!({"text": v["reply"]}));
            }
        }
        cases.retain(|c| replies.contains_key(&c.commit));
        let rows: Vec<Result<Value>> = cases
            .par_iter()
            .map(|c| {
                let p = point(c, TOCS[0])?;
                let count = |t: &str| c.ws.tok.count(t);
                let with = |items: &[Key]| {
                    // A class already brings its members.
                    let top: Vec<String> = items
                        .iter()
                        .filter(|k| !items.iter().any(|o| o.0 == k.0 && k.1.starts_with(&format!("{}.", o.1))))
                        .map(|k| format!("{}::{}", k.0, k.1))
                        .collect();
                    format!("{}\n{}", p.text, context::expand(&c.ws, &top).0)
                };
                let asked = serve(&replies[&c.commit], c, &p);
                let mut learned: Vec<&TocEntry> = p.toc.iter().collect();
                learned.sort_by(|x, y| y.p_need.total_cmp(&x.p_need));
                let by_ranker = toc_fill(&learned, asked.pick.tokens, usize::MAX);
                let (pull, ranker) = (with(&asked.pick.items), with(&by_ranker.items));
                let mut q = Request::new(c.file.clone(), c.line, count(&pull));
                q.history_from = c.position;
                let push = context::build(&c.ws, &q)?.text;
                let arms: serde_json::Map<String, Value> = [("pull", pull), ("push", push), ("ranker", ranker)]
                    .into_iter()
                    .map(|(k, t)| (k.into(), json!({"tokens": count(&t), "text": t})))
                    .collect();
                Ok(json!({"commit": c.commit, "repo": repo, "file": c.file, "line": c.line, "task": task(c), "arms": arms}))
            })
            .collect();
        let mut w = std::io::BufWriter::new(std::fs::File::create(out)?);
        for v in rows {
            writeln!(w, "{}", v?)?;
        }
        return Ok(());
    }
    // Where nothing needed is on the list there is no choice to judge.
    cases.retain(|c| {
        point(c, TOCS[0])
            .map(|p| {
                let r = reachable(c, &p);
                !r.0.is_empty() || !r.1.is_empty()
            })
            .unwrap_or(false)
    });
    eprintln!("{} with a reachable need", cases.len());
    // `reach`: no model, only which commits pose a choice, newest first.
    if model == "reach" {
        cases.sort_by_key(|c| c.position);
        let rows: Vec<Value> =
            cases.iter().map(|c| json!({"commit": c.commit, "date": tasks[&c.commit]["date"], "position": c.position})).collect();
        std::fs::write(out, serde_json::to_string_pretty(&rows)? + "\n")?;
        return Ok(());
    }
    let mut w = std::io::BufWriter::new(std::fs::File::create(out)?);
    let n = cases.len();
    let ranked: Vec<Vec<Def>> = cases.par_iter().map(|c| bm25(c, &task(c))).collect();
    // Fetch replies a few at a time; the loop below then reads them from the cache.
    let control = |i: usize| {
        i.is_multiple_of(4) && a.get(7).is_none() && // any seventh argument: no wrong-issue control
         (model.contains("helium-high") || model.contains("qwen3.5"))
    };
    let pool = rayon::ThreadPoolBuilder::new().num_threads(if model.starts_with("ollama") { 1 } else { 4 }).build()?;
    let failed: Vec<String> = pool.install(|| {
        (0..n)
            .into_par_iter()
            .flat_map_iter(|i| {
                let p = point(&cases[i], TOCS[0]);
                [Some(i), control(i).then_some((i + n / 2) % n)].map(|t| match &p {
                    Ok(_) if t.is_none() => None,
                    Ok(p) => ask(model, &task(&cases[t.unwrap_or(i)]), &p.text, cache).err().map(|e| format!("{e:#}")),
                    Err(e) => Some(format!("{e:#}")),
                })
            })
            .flatten()
            .collect()
    });
    if let Some(e) = failed.first() {
        anyhow::bail!("{} replies missing; run again to resume. First: {}", failed.len(), &e[..e.len().min(600)]);
    }
    for (ci, c) in cases.iter().enumerate() {
        for toc in TOCS {
            let p = point(c, toc)?;
            let r = reachable(c, &p);
            let total_reach = r.0.len() + r.1.len();
            let base = shown(Some(&p.base), &[]);
            let in_base = score(c, &base)["covered"].as_u64().unwrap_or(0) as usize;
            let mut emit = |method: &str, s: &Shown, chosen: Option<(&Pick, f64)>, tokens: f64, extra: Value| -> Result<()> {
                let mut v = json!({"repo": repo, "commit": c.commit, "date": tasks[&c.commit]["date"], "toc": toc, "method": method, "tokens": tokens,
                    "file": c.file, "line": c.line, "reachable": total_reach, "reachable_strict": r.0.len(), "in_base": in_base, "listed": p.toc.len(),
                    "files_changed": c.modified.iter().map(|m| &m.0).collect::<HashSet<_>>().len()});
                let m = v.as_object_mut().unwrap();
                m.extend(score(c, s).as_object().unwrap().clone());
                if let Some((pick, h)) = chosen {
                    m.insert("chosen".into(), json!(pick.items.iter().map(|k| format!("{}::{}", k.0, k.1)).collect::<Vec<_>>()));
                    m.insert("spent".into(), json!(pick.tokens));
                    m.insert("hits".into(), json!(h));
                    let got: HashSet<&Key> = pick.items.iter().collect();
                    m.insert("hits_strict".into(), json!(r.0.iter().filter(|k| got.contains(k)).count()));
                }
                if let Some(e) = extra.as_object() {
                    m.extend(e.clone());
                }
                writeln!(w, "{v}")?;
                Ok(())
            };
            let mut run = |name: &str, pick: &Pick, extra: Value| {
                emit(
                    name,
                    &shown(Some(&p.base), &pick.items),
                    Some((pick, hits(&r, &pick.items) as f64)),
                    (p.tokens + pick.tokens) as f64,
                    extra,
                )
            };
            // The model, on the real issue and (primary condition only) on another commit's.
            let own = task(c);
            let other = task(&cases[(ci + n / 2) % n]);
            let mut spent = 0;
            let mut count = 0;
            for (name, text) in [("model", &own), ("model, wrong issue", &other)] {
                if name != "model" && !control(ci) {
                    continue;
                }
                let reply = ask(model, text, &p.text, cache)?;
                let got = serve(&reply, c, &p);
                let pick = &got.pick;
                if name == "model" {
                    (spent, count) = (pick.tokens, got.requests);
                }
                run(
                    name,
                    pick,
                    json!({"served": got.requests, "unlisted": got.unlisted, "already": got.already, "over_cap": got.over_cap, "unknown": got.unknown, "valid": got.valid, "reply": reply["text"], "model": model,
                    "prompt_tokens": reply["input"], "output_tokens": reply["output"], "turns": reply["turns"], "seconds": reply["seconds"]}),
                )?;
            }
            // The same list and the same tokens, chosen by rankers.
            let score_of: HashMap<(&str, &str), f64> = ranked[ci].iter().map(|d| ((d.file.as_str(), d.symbol.as_str()), d.bm25)).collect();
            let mut learned: Vec<&TocEntry> = p.toc.iter().collect();
            learned.sort_by(|x, y| y.p_need.total_cmp(&x.p_need));
            let graph: Vec<&TocEntry> = p.toc.iter().collect();
            let bm = |e: &TocEntry| score_of.get(&(e.file.as_str(), e.symbol.as_str())).copied().unwrap_or(0.0);
            let mut lexical: Vec<&TocEntry> = p.toc.iter().collect();
            lexical.sort_by(|x, y| bm(y).total_cmp(&bm(x)));
            for (name, order) in [("learned", &learned), ("graph", &graph), ("bm25", &lexical)] {
                run(name, &toc_fill(order, spent, usize::MAX), Value::Null)?;
                run(&format!("{name}, same count"), &toc_fill(order, u32::MAX, count), Value::Null)?;
            }
            let mut met = HashSet::new();
            let want: Vec<&TocEntry> = p
                .toc
                .iter()
                .filter(|e| {
                    let k = (e.file.clone(), e.symbol.clone());
                    r.0.contains(&k) || r.1.iter().position(|u| u.any.contains(&k)).map(|i| met.insert(i)).unwrap_or(false)
                })
                .collect();
            let strict: Vec<String> = r.0.iter().map(|k| format!("{}::{}", k.0, k.1)).collect();
            let missing: Vec<String> =
                c.modified.iter().filter(|k| !base.any.contains(k) && !r.0.contains(k)).map(|k| format!("{}::{}", k.0, k.1)).collect();
            run(
                "ideal",
                &toc_fill(&want, u32::MAX, usize::MAX),
                json!({"want_modified": strict, "want_used": r.1, "modified_not_listed": missing}),
            )?;
            let mut rng = ci as u64 * 1000 + toc as u64;
            let (mut h, mut hs, mut spent_r) = (0usize, 0usize, 0u64);
            for _ in 0..DRAWS {
                let mut order: Vec<&TocEntry> = p.toc.iter().collect();
                shuffle(&mut order, &mut rng);
                let pick = toc_fill(&order, spent, usize::MAX);
                h += hits(&r, &pick.items);
                hs += hits(&(r.0.clone(), Vec::new()), &pick.items);
                spent_r += pick.tokens as u64;
            }
            let mean = h as f64 / DRAWS as f64;
            emit(
                "random",
                &base,
                None,
                p.tokens as f64 + spent_r as f64 / DRAWS as f64,
                json!({"hits": mean, "hits_strict": hs as f64 / DRAWS as f64, "spent": spent_r as f64 / DRAWS as f64, "covered": in_base as f64 + mean}),
            )?;
            // Push at the same total.
            let total = p.tokens + spent;
            let mut q = Request::new(c.file.clone(), c.line, total);
            q.history_from = c.position;
            let ctx = context::build(&c.ws, &q)?;
            emit("push, packed", &shown(Some(&ctx), &[]), None, ctx.tokens as f64, Value::Null)?;
            let (s, t) = window(c, total);
            emit("push, window", &s, None, t as f64, Value::Null)?;
            let mut all: Vec<&Def> = ranked[ci].iter().filter(|d| !base.any.contains(&(d.file.clone(), d.symbol.clone()))).collect();
            all.sort_by(|x, y| y.bm25.total_cmp(&x.bm25));
            let rest = total.saturating_sub(p.base.tokens);
            let pick = fill(all.iter().map(|d| (d.file.as_str(), d.symbol.as_str(), d.tokens)), rest, usize::MAX);
            emit("push, base + bm25", &shown(Some(&p.base), &pick.items), None, (p.base.tokens + pick.tokens) as f64, Value::Null)?;
            shuffle(&mut all, &mut rng);
            let pick = fill(all.iter().map(|d| (d.file.as_str(), d.symbol.as_str(), d.tokens)), rest, usize::MAX);
            emit("push, base + random", &shown(Some(&p.base), &pick.items), None, (p.base.tokens + pick.tokens) as f64, Value::Null)?;
        }
        eprint!("\r{}/{n} {:.0?}   ", ci + 1, t0.elapsed());
    }
    eprintln!();
    Ok(())
}
