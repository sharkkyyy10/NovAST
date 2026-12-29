//! Workspace index: every supported file, parsed in parallel, cached on disk and
//! refreshed incrementally by size + mtime.

use crate::lang::Lang;
use crate::parse::{index_source, FileIndex};
use anyhow::Result;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Files larger than this are almost always generated or vendored.
pub const MAX_FILE_BYTES: u64 = 1_000_000;

/// Global symbol id: (file index, symbol index).
pub type SymId = (u32, u32);

/// Where file text comes from: the working tree, or an in-memory snapshot (history replay).
pub trait Source: Send + Sync {
    fn read(&self, rel: &str) -> Option<Arc<str>>;
}

pub struct FsSource {
    pub root: PathBuf,
}

impl Source for FsSource {
    fn read(&self, rel: &str) -> Option<Arc<str>> {
        std::fs::read_to_string(self.root.join(rel)).ok().map(Arc::from)
    }
}

#[derive(Default)]
pub struct MemSource {
    pub files: HashMap<String, Arc<str>>,
}

impl Source for MemSource {
    fn read(&self, rel: &str) -> Option<Arc<str>> {
        self.files.get(rel).cloned()
    }
}

#[derive(Default)]
pub struct Index {
    pub files: Vec<FileIndex>,
    pub by_path: HashMap<String, u32>,
    /// name -> symbols defining it
    pub defs: HashMap<String, Vec<SymId>>,
    /// name -> symbols referencing it bare (`name`)
    pub referrers: HashMap<String, Vec<SymId>>,
    /// name -> symbols referencing it as a member (`x.name`)
    pub member_referrers: HashMap<String, Vec<SymId>>,
}

impl Index {
    pub fn new(mut files: Vec<FileIndex>) -> Index {
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let mut ix = Index { files, ..Default::default() };
        for (fi, f) in ix.files.iter().enumerate() {
            ix.by_path.insert(f.path.clone(), fi as u32);
            for (si, s) in f.symbols.iter().enumerate() {
                let id = (fi as u32, si as u32);
                ix.defs.entry(s.name.clone()).or_default().push(id);
                for r in &s.refs {
                    match r.strip_prefix('.') {
                        Some(base) => ix.member_referrers.entry(base.to_string()).or_default().push(id),
                        None => ix.referrers.entry(r.clone()).or_default().push(id),
                    }
                }
            }
        }
        ix
    }

    pub fn sym(&self, id: SymId) -> &crate::parse::Symbol {
        &self.files[id.0 as usize].symbols[id.1 as usize]
    }

    pub fn file(&self, id: SymId) -> &FileIndex {
        &self.files[id.0 as usize]
    }

    /// Definitions a stored ref can point to, with a link weight. Member refs (`.name`)
    /// reach members fully and free definitions at `free_weight` (module-qualified calls
    /// like `utils.load()` are member syntax too).
    pub fn targets(&self, r: &str, free_weight: f64) -> Vec<(SymId, f64)> {
        let (base, member) = crate::parse::ref_base(r);
        let Some(d) = self.defs.get(base) else { return Vec::new() };
        d.iter()
            .map(|&id| (id, if member && self.sym(id).parent.is_none() { free_weight } else { 1.0 }))
            .filter(|(_, w)| *w > 0.0)
            .collect()
    }

    /// Symbols that may reference `id`, with a link weight: bare refs fully; member refs
    /// fully when `id` is a member, at `free_weight` otherwise (`utils.load()` → `load`).
    pub fn callers(&self, id: SymId, free_weight: f64) -> Vec<(SymId, f64)> {
        let s = self.sym(id);
        let bare = self.referrers.get(&s.name).map(|v| v.as_slice()).unwrap_or(&[]);
        let mw = if s.parent.is_some() { 1.0 } else { free_weight };
        let member = if mw > 0.0 { self.member_referrers.get(&s.name).map(|v| v.as_slice()).unwrap_or(&[]) } else { &[] };
        let mut out = Vec::with_capacity(bare.len() + member.len());
        out.extend(bare.iter().map(|&r| (r, 1.0)));
        if member.is_empty() {
            return out;
        }
        out.extend(member.iter().map(|&r| (r, mw)));
        // A definition using both `x` and `.x` is linked once, at the higher weight.
        out.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal)));
        out.dedup_by_key(|x| x.0);
        out
    }

    pub fn symbol_count(&self) -> usize {
        self.files.iter().map(|f| f.symbols.len()).sum()
    }

    /// Resolve `name` or `Outer.name`, optionally inside one file.
    pub fn lookup(&self, name: &str, file: Option<&str>) -> Vec<SymId> {
        let leaf = name.rsplit(['.', ':']).next().unwrap_or(name);
        let qualified = name.contains('.') || name.contains("::");
        let wanted = name.replace("::", ".");
        let mut out: Vec<SymId> = self
            .defs
            .get(leaf)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
            .iter()
            .copied()
            .filter(|id| file.map(|f| self.file(*id).path == f).unwrap_or(true))
            .filter(|id| !qualified || self.sym(*id).qual == wanted || self.sym(*id).qual.ends_with(&format!(".{wanted}")))
            .collect();
        out.sort();
        out
    }
}

#[derive(Serialize, Deserialize)]
struct CacheEntry {
    size: u64,
    mtime: u128,
    index: FileIndex,
}

#[derive(Serialize, Deserialize, Default)]
struct Cache {
    version: u32,
    entries: HashMap<String, CacheEntry>,
}

const CACHE_VERSION: u32 = 8;

pub fn rel_path(root: &Path, p: &Path) -> String {
    let r = p.strip_prefix(root).unwrap_or(p);
    r.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
}

/// Supported source files under `root`, honoring .gitignore, .ignore and .novastignore.
pub fn discover(root: &Path) -> Vec<(String, PathBuf, u64, u128)> {
    let mut ov = ignore::overrides::OverrideBuilder::new(root);
    for pat in ["!node_modules/", "!target/", "!dist/", "!build/", "!vendor/", "!.venv/", "!venv/", "!__pycache__/", "!*.min.js"] {
        let _ = ov.add(pat);
    }
    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(true)
        .require_git(false)
        .add_custom_ignore_filename(".novastignore")
        .overrides(ov.build().unwrap_or_else(|_| ignore::overrides::Override::empty()))
        .build();
    let mut out = Vec::new();
    for entry in walker.flatten() {
        let p = entry.path();
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) || Lang::from_path(p).is_none() {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
        out.push((rel_path(root, p), p.to_path_buf(), meta.len(), mtime));
    }
    out
}

/// Minified or generated code: very long average line length.
pub fn looks_generated(code: &str) -> bool {
    let lines = code.lines().count().max(1);
    code.len() / lines > 400
}

pub fn index_one(rel: &str, code: &str) -> Option<FileIndex> {
    let lang = Lang::from_path(Path::new(rel))?;
    if looks_generated(code) {
        return None;
    }
    index_source(rel, lang, code)
}

fn cache_path(root: &Path, dir: Option<&Path>) -> Option<PathBuf> {
    let base = match dir {
        Some(d) => d.to_path_buf(),
        None => std::env::var_os("NOVAST_CACHE_DIR").map(PathBuf::from).or_else(|| dirs::cache_dir().map(|d| d.join("novast")))?,
    };
    let canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    // FNV-1a: stable across toolchains, unlike std's hasher.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in canon.to_string_lossy().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    Some(base.join(format!("{h:016x}.bin")))
}

pub struct BuildStats {
    pub files: usize,
    pub parsed: usize,
    pub reused: usize,
    pub millis: u128,
}

/// Build the index for a directory, reusing the on-disk cache for unchanged files.
pub fn build(root: &Path, use_cache: bool) -> Result<(Index, BuildStats)> {
    if use_cache {
        build_with_cache(root, None)
    } else {
        build_inner(root, None)
    }
}

/// Like `build`, with the cache in `dir` (default: `NOVAST_CACHE_DIR` or the user cache dir).
pub fn build_with_cache(root: &Path, dir: Option<&Path>) -> Result<(Index, BuildStats)> {
    let cpath = cache_path(root, dir);
    build_inner(root, cpath)
}

fn build_inner(root: &Path, cpath: Option<PathBuf>) -> Result<(Index, BuildStats)> {
    let t0 = std::time::Instant::now();
    let found = discover(root);
    let mut cache: Cache = cpath
        .as_ref()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| bincode::deserialize::<Cache>(&b).ok())
        .filter(|c| c.version == CACHE_VERSION)
        .unwrap_or_default();

    let results: Vec<(String, u64, u128, Option<FileIndex>, bool)> = found
        .par_iter()
        .map(|(rel, abs, size, mtime)| {
            if let Some(e) = cache.entries.get(rel) {
                if e.size == *size && e.mtime == *mtime {
                    return (rel.clone(), *size, *mtime, Some(e.index.clone()), true);
                }
            }
            let fi = std::fs::read_to_string(abs).ok().and_then(|code| index_one(rel, &code));
            (rel.clone(), *size, *mtime, fi, false)
        })
        .collect();

    let mut files = Vec::with_capacity(results.len());
    let mut fresh = Cache { version: CACHE_VERSION, entries: HashMap::new() };
    let (mut parsed, mut reused) = (0, 0);
    for (rel, size, mtime, fi, was_cached) in results {
        let Some(fi) = fi else { continue };
        if was_cached {
            reused += 1;
        } else {
            parsed += 1;
        }
        fresh.entries.insert(rel, CacheEntry { size, mtime, index: fi.clone() });
        files.push(fi);
    }
    if let Some(p) = cpath {
        if parsed > 0 || fresh.entries.len() != cache.entries.len() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(bytes) = bincode::serialize(&fresh) {
                let tmp = p.with_extension("tmp");
                if std::fs::write(&tmp, bytes).is_ok() {
                    let _ = std::fs::rename(&tmp, &p);
                }
            }
        }
    }
    cache.entries.clear();
    let n = files.len();
    Ok((Index::new(files), BuildStats { files: n, parsed, reused, millis: t0.elapsed().as_millis() }))
}

/// Index an in-memory snapshot (used by history replay).
pub fn build_mem(files: &HashMap<String, Arc<str>>) -> Index {
    let list: Vec<FileIndex> = files.par_iter().filter_map(|(rel, code)| index_one(rel, code)).collect();
    Index::new(list)
}
