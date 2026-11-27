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
        #[arg(long)]
        json: bool,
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
    Workspace::open(&root_for(&cli.root, hint), !cli.no_cache)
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
        Cmd::Context { target, budget, map_ratio, line_numbers, json } => {
            let (file, line) = split_target(target)?;
            let ws = open(&cli, Some(&file))?;
            let mut req = Request::new(ws.rel(&file), line, *budget);
            req.map_ratio = *map_ratio;
            req.line_numbers = *line_numbers;
            let c = context::build(&ws, &req)?;
            if *json {
                println!("{}", serde_json::to_string_pretty(&c)?);
            } else {
                print!("{}", c.text);
                eprintln!("[novast] {} / {} tokens, {} definitions, {} ms", c.tokens, c.budget, c.included.len(), c.millis);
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
        Cmd::Apply { edits, dry_run } => {
            let ws = open(&cli, None)?;
            let mut text = String::new();
            if edits == "-" {
                std::io::stdin().read_to_string(&mut text)?;
            } else {
                text = std::fs::read_to_string(edits).with_context(|| format!("cannot read {edits}"))?;
            }
            let list = weave::parse_edits(&text).map_err(anyhow::Error::msg)?;
            let changes = weave::plan(&ws, &list)?;
            for c in &changes {
                print!("{}", c.diff);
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
            let c = context::build(&ws, &Request::new(ws.rel(&file), line, *budget))?;
            eprintln!("[novast] context: {} tokens, {} definitions", c.tokens, c.included.len());
            let outcome = llm::edit_loop(&llm, &ws, &c.text, &request.join(" "), *retries, &mut |m| eprintln!("[novast] {m}"))?;
            for ch in &outcome.changes {
                print!("{}", ch.diff);
            }
            if *dry_run {
                eprintln!("[novast] dry run after {} attempt(s): nothing written", outcome.attempts);
            } else {
                weave::write(&ws, &outcome.changes)?;
                eprintln!("[novast] wrote {} file(s) after {} attempt(s)", outcome.changes.len(), outcome.attempts);
            }
        }
        Cmd::Bench { commits, budgets, tune, write, json } => {
            let root = root_for(&cli.root, None);
            let config = Config::load(&root)?;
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
            let scores = bench::evaluate(&cases, budgets, &["novast", "skeleton", "window"]);
            let rep = bench::Report {
                repo: root.display().to_string(),
                cases: cases.len(),
                needs: cases.iter().map(|c| c.modified.len() + c.used.len()).sum(),
                scores,
            };
            if *json {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({"report": rep, "tune": tuned}))?);
            } else {
                print!("{}", report::bench_table(&rep));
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
