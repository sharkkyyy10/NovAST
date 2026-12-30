mod llm;
mod mcp;
mod report;
mod serve;

use anyhow::{bail, Context as _, Result};
use clap::{Parser, Subcommand};
use novast_engine::bench;
use novast_engine::context::{self, Request};
use novast_engine::index;
use novast_engine::weave;
use novast_engine::workspace::find_root;
use novast_engine::{Config, Workspace};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(name = "novast", version, about = "Context compiler for code LLMs", long_about = None)]
struct Cli {
    /// Workspace root (default: nearest directory with .git or .novast.toml)
    #[arg(long, global = true)]
    root: Option<PathBuf>,
    /// Do not read or write the index cache
    #[arg(long, global = true)]
    no_cache: bool,
    /// Encoding of shown code: none | safe (default) | max (aliases, expanded back in edits)
    #[arg(long, global = true)]
    compress: Option<novast_engine::config::Compress>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Ranked, budget-exact context for a cursor position
    Context {
        /// FILE:LINE (1-based line)
        target: String,
        #[arg(short, long, default_value_t = 4000)]
        budget: u32,
        /// Share of the budget for a cursor-independent repo map placed first
        #[arg(long, default_value_t = 0.0)]
        map_ratio: f64,
        /// Prefix shown rows with their line numbers
        #[arg(long)]
        line_numbers: bool,
        /// Print JSON with the list of included definitions
        #[arg(long)]
        json: bool,
        /// Use the smallest budget (up to --budget) whose expected coverage reaches this, e.g. 0.8
        #[arg(long)]
        coverage: Option<f64>,
        /// What the edit is for, in plain words: steers which code is chosen
        #[arg(short, long)]
        task: Option<String>,
        /// List every included definition with its learned probabilities
        #[arg(long)]
        explain: bool,
        /// Session file: skip definitions already sent in full (and unchanged), then record this one
        #[arg(long)]
        session: Option<PathBuf>,
    },
    /// Cursor-independent map of the most central definitions
    Map {
        #[arg(short, long, default_value_t = 2000)]
        budget: u32,
        #[arg(long)]
        json: bool,
    },
    /// A file with every function body hidden
    Skeleton { file: String },
    /// Full source of a definition (`name` or `Outer.name`)
    Symbol {
        name: String,
        #[arg(long)]
        file: Option<String>,
    },
    /// Definitions that reference a name
    References { name: String },
    /// Build or refresh the index and print statistics
    Index,
    /// Apply symbol-addressed edits from a JSON file (or `-` for stdin)
    Apply {
        edits: String,
        #[arg(long)]
        dry_run: bool,
        /// Expand identifier aliases recorded in this session file (from `context --session`)
        #[arg(long)]
        session: Option<PathBuf>,
    },
    /// Ask a model for an edit at FILE:LINE, validate it, and apply it
    Edit {
        target: String,
        /// What to change
        #[arg(required = true, num_args = 1..)]
        request: Vec<String>,
        #[arg(short, long, default_value_t = 6000)]
        budget: u32,
        /// Show the diff without writing
        #[arg(long)]
        dry_run: bool,
        /// Times a rejected edit is sent back for repair
        #[arg(long, default_value_t = 2)]
        retries: usize,
    },
    /// Replay git history and measure context recall against baselines
    Bench {
        #[arg(long, default_value_t = 40)]
        commits: usize,
        #[arg(long, value_delimiter = ',', default_value = "1000,2000,4000,8000")]
        budgets: Vec<u32>,
        /// Fit ranking weights to this repository's history
        #[arg(long)]
        tune: bool,
        /// With --tune: write the result to .novast.toml
        #[arg(long)]
        write: bool,
        /// Evaluate with the model from this file (written by `novast train`)
        #[arg(long)]
        model: Option<PathBuf>,
        /// Also replay multi-hunk commits as sessions (delta context vs re-sending)
        #[arg(long)]
        sessions: bool,
        /// Also measure compression levels and output-token savings (at the middle budget)
        #[arg(long)]
        compression: bool,
        /// Also measure pull-based (pointer) context against pushed context
        #[arg(long)]
        pager: bool,
        /// Also use each commit's subject as the task (with another commit's subject as control)
        #[arg(long)]
        task: bool,
        /// Also test `locate`: find a commit's files from its subject alone
        #[arg(long)]
        locate: bool,
        /// Evaluate only these methods (novast, task, decoy, learned, ppr, skeleton, window)
        #[arg(long, value_delimiter = ',')]
        methods: Vec<String>,
        /// Also hide one file from each past commit and check `missing` finds it
        #[arg(long)]
        missing: bool,
        /// Also count commits that were pure renames and check `rename` reproduces them
        #[arg(long)]
        mechanical: bool,
        #[arg(long)]
        json: bool,
    },
    /// Train a relevance model on the history of one or more repositories
    Train {
        #[arg(required = true, num_args = 1..)]
        repos: Vec<PathBuf>,
        #[arg(long, default_value_t = 60)]
        commits: usize,
        /// Write the model here (TOML `[model]` section; default: print it)
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Where to start: files that match a task in plain words (no cursor needed)
    Locate {
        #[arg(required = true, num_args = 1..)]
        task: Vec<String>,
        #[arg(short, long, default_value_t = 8)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Files that usually change together with your change, but are not in it
    Missing {
        /// Changed files (default: everything changed since the last commit)
        files: Vec<String>,
        #[arg(long, default_value_t = 0.6)]
        min_confidence: f64,
        #[arg(long)]
        json: bool,
    },
    /// Pull-based context: small base + table of contents with expansion costs
    Pointer {
        target: String,
        #[arg(short, long, default_value_t = 1000)]
        budget: u32,
        /// What the edit is for, in plain words
        #[arg(short, long)]
        task: Option<String>,
        /// Tokens for the table of contents
        #[arg(long, default_value_t = 300)]
        toc: u32,
    },
    /// Full source of `file::Symbol` handles from a pointer context
    Expand {
        #[arg(required = true, num_args = 1..)]
        handles: Vec<String>,
    },
    /// Rename an identifier everywhere it is used, from the syntax tree (no model, 0 tokens)
    Rename {
        old: String,
        new: String,
        /// Which definition, when the name is defined in several files
        #[arg(long)]
        file: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Model Context Protocol server on stdio
    Mcp,
    /// Local HTTP bridge for editors and userscripts (token-protected)
    Serve {
        #[arg(long, default_value_t = 6543)]
        port: u16,
    },
    /// Print the bridge token path and value
    Token,
    /// Print the edit protocol given to models
    Protocol,
}

fn load_model(p: &Path) -> Result<novast_engine::model::Model> {
    let text = std::fs::read_to_string(p).with_context(|| format!("cannot read {}", p.display()))?;
    let cfg: Config = Config::parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
    if !cfg.model.is_valid() {
        bail!("{}: no valid [model] section", p.display());
    }
    Ok(cfg.model)
}

type Seen = std::collections::HashMap<(String, String), u64>;

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Session {
    #[serde(default)]
    seen: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    aliases: Vec<(String, String)>,
}

fn load_session(p: &Path) -> (Seen, Vec<(String, String)>) {
    let Ok(text) = std::fs::read_to_string(p) else { return Default::default() };
    let s: Session = serde_json::from_str(&text).unwrap_or_default();
    let seen = s.seen.into_iter().filter_map(|(k, v)| k.split_once("::").map(|(f, q)| ((f.to_string(), q.to_string()), v))).collect();
    (seen, s.aliases)
}

fn save_session(p: &Path, seen: &Seen, aliases: &[(String, String)]) -> Result<()> {
    let s = Session { seen: seen.iter().map(|((f, q), h)| (format!("{f}::{q}"), *h)).collect(), aliases: aliases.to_vec() };
    std::fs::write(p, serde_json::to_string_pretty(&s)?)?;
    Ok(())
}

/// Add newly used aliases to a session's table (one name per alias).
fn merge_aliases(into: &mut Vec<(String, String)>, new: &[(String, String)]) {
    for a in new {
        if !into.iter().any(|(x, n)| x == &a.0 || n == &a.1) {
            into.push(a.clone());
        }
    }
}

fn toml_string<T: serde::Serialize>(v: &T) -> Result<String> {
    novast_engine::config::to_toml(v)
}

fn split_target(t: &str) -> Result<(String, u32)> {
    if let Some((f, l)) = t.rsplit_once(':') {
        if let Ok(n) = l.parse::<u32>() {
            return Ok((f.to_string(), n.max(1)));
        }
    }
    bail!("expected FILE:LINE, got `{t}`")
}

fn root_for(cli_root: &Option<PathBuf>, hint: Option<&str>) -> PathBuf {
    match cli_root {
        Some(r) => r.clone(),
        None => match hint {
            Some(f) if Path::new(f).exists() => find_root(Path::new(f)),
            _ => find_root(&std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))),
        },
    }
}

fn open(cli: &Cli, hint: Option<&str>) -> Result<Workspace> {
    let mut ws = Workspace::open(&root_for(&cli.root, hint), !cli.no_cache)?;
    if let Some(c) = cli.compress {
        ws.config.compress = c;
    }
    Ok(ws)
}

fn main() {
    if let Err(e) = run() {
        eprintln!("novast: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    match &cli.cmd {
        Cmd::Context { target, budget, map_ratio, line_numbers, json, coverage, task, explain, session } => {
            let (file, line) = split_target(target)?;
            let ws = open(&cli, Some(&file))?;
            let mut req = Request::new(ws.rel(&file), line, *budget);
            req.map_ratio = *map_ratio;
            req.line_numbers = *line_numbers;
            req.coverage = *coverage;
            req.task = task.clone();
            if let Some(p) = session {
                let (seen, aliases) = load_session(p);
                req.seen = seen;
                req.aliases = aliases;
            }
            let c = context::build(&ws, &req)?;
            if let Some(p) = session {
                let mut seen = req.seen.clone();
                context::remember(&mut seen, &c);
                let mut aliases = req.aliases.clone();
                merge_aliases(&mut aliases, &c.aliases);
                save_session(p, &seen, &aliases)?;
            }
            if *json {
                println!("{}", serde_json::to_string_pretty(&c)?);
            } else {
                print!("{}", c.text);
                if *explain {
                    eprint!("{}", report::explain(&c));
                }
                let cov = c.coverage.map(|x| format!(", ~{:.0}% expected coverage", x * 100.0)).unwrap_or_default();
                eprintln!("[novast] {} / {} tokens, {} definitions{cov}, {} ms", c.tokens, c.budget, c.included.len(), c.millis);
            }
        }
        Cmd::Map { budget, json } => {
            let ws = open(&cli, None)?;
            let c = context::map(&ws, *budget)?;
            if *json {
                println!("{}", serde_json::to_string_pretty(&c)?);
            } else {
                print!("{}", c.text);
                eprintln!("[novast] {} / {} tokens, {} definitions", c.tokens, c.budget, c.included.len());
            }
        }
        Cmd::Skeleton { file } => {
            let ws = open(&cli, Some(file))?;
            print!("{}", context::skeleton(&ws, &ws.rel(file))?);
        }
        Cmd::Symbol { name, file } => {
            let ws = open(&cli, file.as_deref())?;
            let f = file.as_ref().map(|f| ws.rel(f));
            print!("{}", report::symbol_text(&ws, name, f.as_deref()));
        }
        Cmd::References { name } => {
            let ws = open(&cli, None)?;
            print!("{}", report::references_text(&ws, name));
        }
        Cmd::Index => {
            let root = root_for(&cli.root, None);
            let (ix, stats) = index::build(&root, !cli.no_cache)?;
            let mut langs: std::collections::BTreeMap<&str, usize> = Default::default();
            for f in &ix.files {
                *langs.entry(f.lang.name()).or_default() += 1;
            }
            println!(
                "{}: {} files, {} definitions ({} parsed, {} cached) in {} ms",
                root.display(),
                stats.files,
                ix.symbol_count(),
                stats.parsed,
                stats.reused,
                stats.millis
            );
            for (l, n) in langs {
                println!("  {l:<11} {n}");
            }
        }
        Cmd::Apply { edits, dry_run, session } => {
            let ws = open(&cli, None)?;
            let mut text = String::new();
            if edits == "-" {
                std::io::stdin().read_to_string(&mut text)?;
            } else {
                text = std::fs::read_to_string(edits).with_context(|| format!("cannot read {edits}"))?;
            }
            if let Some(p) = session {
                text = novast_engine::alias::expand(&text, &load_session(p).1);
            }
            let list = weave::parse_edits(&text).map_err(anyhow::Error::msg)?;
            let changes = weave::plan(&ws, &list)?;
            for c in &changes {
                print!("{}", c.diff);
            }
            for d in weave::drift(&ws, &changes) {
                eprintln!("[novast] warning: {d}");
            }
            if *dry_run {
                eprintln!("[novast] dry run: {} file(s) would change", changes.len());
            } else {
                weave::write(&ws, &changes)?;
                eprintln!("[novast] wrote {} file(s)", changes.len());
            }
        }
        Cmd::Edit { target, request, budget, dry_run, retries } => {
            let (file, line) = split_target(target)?;
            let ws = open(&cli, Some(&file))?;
            let llm = llm::Llm::from_env()?;
            let request = request.join(" ");
            let mut req = Request::new(ws.rel(&file), line, *budget);
            req.task = Some(request.clone());
            let c = context::build(&ws, &req)?;
            eprintln!("[novast] context: {} tokens, {} definitions", c.tokens, c.included.len());
            let outcome = llm::edit_loop(&llm, &ws, &c.text, &c.aliases, &request, *retries, &mut |m| eprintln!("[novast] {m}"))?;
            for ch in &outcome.changes {
                print!("{}", ch.diff);
            }
            for d in &outcome.drift {
                eprintln!("[novast] warning: {d}");
            }
            if *dry_run {
                eprintln!("[novast] dry run after {} attempt(s): nothing written", outcome.attempts);
            } else {
                weave::write(&ws, &outcome.changes)?;
                eprintln!("[novast] wrote {} file(s) after {} attempt(s)", outcome.changes.len(), outcome.attempts);
            }
        }
        Cmd::Bench {
            commits,
            budgets,
            tune,
            write,
            model,
            sessions,
            compression,
            pager,
            task,
            locate,
            methods,
            missing,
            mechanical,
            json,
        } => {
            let root = root_for(&cli.root, None);
            let mut config = Config::load(&root)?;
            if let Some(c) = cli.compress {
                config.compress = c;
            }
            if let Some(m) = model {
                config.model = load_model(m)?;
            }
            let opts = bench::Options { commits: *commits, budgets: budgets.clone(), ..Default::default() };
            eprintln!("[novast] replaying up to {commits} commits…");
            let mut cases = bench::collect(&root, &opts, &config)?;
            if cases.is_empty() {
                bail!("no usable commits: need commits that modify existing source files in a supported language");
            }
            let tuned = if *tune {
                let mid = budgets.get(budgets.len() / 2).copied().unwrap_or(4000);
                eprintln!("[novast] tuning on {} commits at {mid} tokens…", cases.len());
                Some(bench::tune(&mut cases, &config, mid))
            } else {
                None
            };
            let scores = {
                let mut run: Vec<&str> = methods.iter().map(String::as_str).collect();
                if run.is_empty() {
                    run = vec!["novast", "learned", "ppr", "skeleton", "window"];
                    if *task {
                        run.splice(1..1, ["task", "decoy"]);
                    }
                }
                bench::evaluate(&cases, budgets, &run)
            };
            let loc = if *locate { bench::locating(&cases) } else { Vec::new() };
            let miss = missing.then(|| bench::missing_files(&root, 400));
            let rep = bench::Report {
                repo: root.display().to_string(),
                cases: cases.len(),
                needs: cases.iter().map(|c| c.modified.len() + c.used.len()).sum(),
                used: cases.iter().map(|c| c.used.len()).sum(),
                unresolved: cases.iter().map(|c| c.unresolved.len()).sum(),
                scores,
            };
            let comp = if *compression {
                let mid = budgets.get(budgets.len() / 2).copied().unwrap_or(4000);
                Some(bench::compression(&root, &mut cases, mid))
            } else {
                None
            };
            let pg: Vec<bench::PagerReport> = if *pager {
                [300, 1000, 2500].iter().map(|&t| bench::pager(&cases, 1000, t, if t == 300 { budgets } else { &[] })).collect()
            } else {
                Vec::new()
            };
            let mech = if *mechanical { Some(bench::mechanical(&root, 400, &config)?) } else { None };
            let sess: Vec<bench::SessionScore> =
                if *sessions { budgets.iter().map(|&b| bench::sessions(&cases, b)).collect() } else { Vec::new() };
            if *json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({"report": rep, "tune": tuned, "sessions": sess, "compression": comp, "pager": pg, "mechanical": mech, "missing": miss, "locate": loc})
                    )?
                );
            } else {
                print!("{}", report::bench_table(&rep));
                if let Some(c) = &comp {
                    print!("{}", report::compression_text(c));
                }
                for p in &pg {
                    print!("{}", report::pager_text(p));
                }
                if !loc.is_empty() {
                    print!("{}", report::locate_bench_text(&loc, cases.len()));
                }
                if let Some(m) = &miss {
                    print!("{}", report::missing_bench_text(m));
                }
                if let Some(m) = &mech {
                    print!("{}", report::mechanical_text(m));
                }
                if !sess.is_empty() {
                    println!("\nSessions (visit every hunk of the target file in turn; union of what was shown):");
                    println!("budget/call  sessions  re-send recall  delta recall");
                    for s in &sess {
                        println!("{:>11}  {:>8}  {:>13.1}%  {:>11.1}%", s.budget, s.cases, s.recall_plain * 100.0, s.recall_delta * 100.0);
                    }
                }
                if let Some(t) = &tuned {
                    println!("\n{}", report::tune_text(t));
                }
            }
            if let (true, Some(t)) = (*write, &tuned) {
                let top = novast_engine::git::toplevel(&root).unwrap_or(root.clone());
                std::fs::write(top.join(Config::FILE), t.config.to_toml())?;
                eprintln!("[novast] wrote {}", top.join(Config::FILE).display());
            }
        }
        Cmd::Train { repos, commits, out } => {
            let config = Config::default();
            let opts = bench::Options { commits: *commits, ..Default::default() };
            eprintln!("[novast] replaying history of {} repositories…", repos.len());
            let r = bench::train_repos(repos, &opts, &config)?;
            for name in &r.repos {
                eprintln!("  {name}");
            }
            eprintln!(
                "[novast] {} commits, {} candidates, {} needed; log loss {:.4} (base rate {:.4})",
                r.cases, r.samples, r.positives, r.log_loss_need, r.log_loss_base
            );
            #[derive(serde::Serialize)]
            struct Out<'a> {
                model: &'a novast_engine::model::Model,
            }
            let text = toml_string(&Out { model: &r.model })?;
            match out {
                Some(p) => {
                    std::fs::write(p, text)?;
                    eprintln!("[novast] wrote {}", p.display());
                }
                None => print!("{text}"),
            }
        }
        Cmd::Locate { task, limit, json } => {
            let ws = open(&cli, None)?;
            let mut places = novast_engine::task::locate(&ws.index, &ws.history, &task.join(" "), 0, 1.0, 1.0);
            places.truncate(*limit);
            if *json {
                println!("{}", serde_json::to_string_pretty(&places)?);
            } else {
                print!("{}", report::locate_text(&places));
            }
        }
        Cmd::Missing { files, min_confidence, json } => {
            let root = root_for(&cli.root, None);
            let top = novast_engine::git::toplevel(&root).context("`missing` needs a git repository")?;
            let touched = if files.is_empty() {
                novast_engine::git::changed_files(&top)?
            } else {
                let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
                files.iter().map(|f| index::rel_path(&canon(&top), &canon(Path::new(f)))).collect()
            };
            let h = novast_engine::git::History::load(&top, novast_engine::workspace::HISTORY_COMMITS);
            let mut m = novast_engine::task::missing(&h, &touched, 0, |f| top.join(f).exists());
            m.retain(|x| x.confidence >= *min_confidence);
            m.truncate(10);
            if *json {
                println!("{}", serde_json::to_string_pretty(&m)?);
            } else {
                print!("{}", report::missing_text(&m, touched.len()));
            }
        }
        Cmd::Pointer { target, budget, toc, task } => {
            let (file, line) = split_target(target)?;
            let ws = open(&cli, Some(&file))?;
            let mut req = Request::new(ws.rel(&file), line, *budget);
            req.task = task.clone();
            let p = context::pointer(&ws, &req, *toc)?;
            print!("{}", p.text);
            let all: u32 = p.toc.iter().map(|e| e.tokens).sum();
            eprintln!("[novast] {} tokens sent; {} more definitions offered ({} tokens if all were pushed)", p.tokens, p.toc.len(), all);
        }
        Cmd::Expand { handles } => {
            let ws = open(&cli, None)?;
            let (text, tokens, missing) = context::expand(&ws, handles);
            print!("{text}");
            for m in &missing {
                eprintln!("[novast] not found: {m}");
            }
            eprintln!("[novast] {tokens} tokens");
        }
        Cmd::Rename { old, new, file, dry_run } => {
            let ws = open(&cli, file.as_deref())?;
            let f = file.as_ref().map(|f| ws.rel(f));
            let plan = novast_engine::codemod::rename(&ws, old, new, f.as_deref()).map_err(anyhow::Error::msg)?;
            for c in &plan.changes {
                print!("{}", c.diff);
            }
            if !plan.left_alone.is_empty() {
                let shown: Vec<&str> = plan.left_alone.iter().take(10).map(String::as_str).collect();
                eprintln!(
                    "[novast] {} same-spelled names mean something else and were left alone: {}",
                    plan.left_alone.len(),
                    shown.join(", ")
                );
            }
            if *dry_run {
                eprintln!("[novast] dry run: {} occurrences in {} file(s), 0 model tokens", plan.occurrences, plan.changes.len());
            } else {
                weave::write(&ws, &plan.changes)?;
                eprintln!("[novast] renamed {} occurrences in {} file(s), 0 model tokens", plan.occurrences, plan.changes.len());
            }
        }
        Cmd::Mcp => mcp::serve(&root_for(&cli.root, None))?,
        Cmd::Serve { port } => serve::serve(&root_for(&cli.root, None), *port)?,
        Cmd::Token => {
            let t = serve::token()?;
            println!("{}\n{t}", serve::token_path()?.display());
        }
        Cmd::Protocol => println!("{}", weave::EDIT_PROTOCOL),
    }
    Ok(())
}
