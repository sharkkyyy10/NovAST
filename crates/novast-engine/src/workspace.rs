//! A workspace ties together the index, the file source, git history and config.

use crate::config::Config;
use crate::git::History;
use crate::index::{self, FsSource, Index, Source, SymId};
use crate::parse::line_starts;
use crate::tokens::Tokenizer;
use anyhow::{Context as _, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// File text split into rows. Token counts are computed per row on first use.
pub struct Text {
    pub text: Arc<str>,
    starts: Vec<usize>,
    row_tokens: Vec<AtomicU32>,
    tok: Tokenizer,
}

const UNCOUNTED: u32 = u32::MAX;

impl Text {
    pub fn new(text: Arc<str>, tok: Tokenizer) -> Text {
        let starts = line_starts(&text);
        let n = starts.len();
        Text { text, starts, row_tokens: (0..n).map(|_| AtomicU32::new(UNCOUNTED)).collect(), tok }
    }
    pub fn rows(&self) -> u32 {
        let n = self.starts.len() as u32;
        if self.text.ends_with('\n') {
            n - 1
        } else {
            n
        }
    }
    pub fn row(&self, r: u32) -> &str {
        let r = r as usize;
        let Some(&s) = self.starts.get(r) else { return "" };
        let e = self.starts.get(r + 1).copied().unwrap_or(self.text.len());
        self.text[s..e].trim_end_matches(['\n', '\r'])
    }
    fn row_cost(&self, r: u32) -> u32 {
        let Some(cell) = self.row_tokens.get(r as usize) else { return 0 };
        let v = cell.load(Ordering::Relaxed);
        if v != UNCOUNTED {
            return v;
        }
        let c = self.tok.count(self.row(r)) + 1;
        cell.store(c, Ordering::Relaxed);
        c
    }
    /// Tokens of rows `lo..=hi` (each row plus its newline).
    pub fn cost(&self, lo: u32, hi: u32) -> u32 {
        if lo > hi {
            return 0;
        }
        let hi = hi.min(self.rows().saturating_sub(1));
        (lo..=hi).map(|r| self.row_cost(r)).sum()
    }
}

pub struct Workspace {
    pub root: PathBuf,
    pub index: Index,
    pub source: Arc<dyn Source>,
    pub config: Config,
    pub history: Arc<History>,
    pub tok: Tokenizer,
    texts: Mutex<HashMap<u32, Arc<Text>>>,
    global_rank: Mutex<Option<Arc<HashMap<SymId, f64>>>>,
}

pub const HISTORY_COMMITS: usize = 2000;

/// Nearest ancestor holding `.git` or `.novast.toml`, else the start directory.
pub fn find_root(start: &Path) -> PathBuf {
    let start = if start.is_file() { start.parent().unwrap_or(start) } else { start };
    let start = start.canonicalize().unwrap_or_else(|_| start.to_path_buf());
    let mut cur = Some(start.as_path());
    while let Some(d) = cur {
        if d.join(".git").exists() || d.join(Config::FILE).exists() {
            return d.to_path_buf();
        }
        cur = d.parent();
    }
    start
}

impl Workspace {
    pub fn open(root: &Path, use_cache: bool) -> Result<Workspace> {
        let root = root.canonicalize().with_context(|| format!("no such directory: {}", root.display()))?;
        let config = Config::load(&root)?;
        // Loading a BPE vocabulary takes ~0.1 s; overlap it with indexing.
        let tok = Tokenizer(config.tokenizer);
        let warm = std::thread::spawn(move || tok.count("warm up"));
        let (index, _) = index::build(&root, use_cache)?;
        let history = Arc::new(History::load(&root, HISTORY_COMMITS));
        let source: Arc<dyn Source> = Arc::new(FsSource { root: root.clone() });
        let _ = warm.join();
        Ok(Workspace::from_parts(root, index, source, config, history))
    }

    pub fn from_parts(root: PathBuf, index: Index, source: Arc<dyn Source>, config: Config, history: Arc<History>) -> Workspace {
        let tok = Tokenizer(config.tokenizer);
        Workspace { root, index, source, config, history, tok, texts: Mutex::new(HashMap::new()), global_rank: Mutex::new(None) }
    }

    /// Re-index changed files (cheap when nothing changed).
    pub fn refresh(&mut self) -> Result<index::BuildStats> {
        let (index, stats) = index::build(&self.root, true)?;
        if stats.parsed > 0 || index.files.len() != self.index.files.len() {
            self.index = index;
            self.texts.lock().unwrap().clear();
            *self.global_rank.lock().unwrap() = None;
            self.history = Arc::new(History::load(&self.root, HISTORY_COMMITS));
        }
        Ok(stats)
    }

    pub fn text(&self, file: u32) -> Option<Arc<Text>> {
        if let Some(t) = self.texts.lock().unwrap().get(&file) {
            return Some(t.clone());
        }
        let path = &self.index.files.get(file as usize)?.path;
        let t = Arc::new(Text::new(self.source.read(path)?, self.tok));
        self.texts.lock().unwrap().insert(file, t.clone());
        Some(t)
    }

    pub fn global_rank(&self) -> Arc<HashMap<SymId, f64>> {
        let mut g = self.global_rank.lock().unwrap();
        if let Some(r) = g.as_ref() {
            return r.clone();
        }
        let r = Arc::new(crate::rank::global(&self.index, &self.config.rank));
        *g = Some(r.clone());
        r
    }

    /// Workspace-relative path for a user-supplied path (absolute or relative to cwd/root).
    pub fn rel(&self, p: &str) -> String {
        let path = Path::new(p);
        let abs = if path.is_absolute() {
            path.to_path_buf()
        } else {
            let from_cwd = std::env::current_dir().map(|d| d.join(path)).unwrap_or_else(|_| path.to_path_buf());
            if from_cwd.exists() {
                from_cwd
            } else {
                self.root.join(path)
            }
        };
        let abs = abs.canonicalize().unwrap_or(abs);
        index::rel_path(&self.root, &abs)
    }
}
