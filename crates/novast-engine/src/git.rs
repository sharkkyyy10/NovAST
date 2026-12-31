//! Thin wrappers over the `git` binary: co-change history and snapshots of past trees.

use anyhow::{bail, Context, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

pub fn git(root: &Path, args: &[&str]) -> Result<String> {
    // quotepath: keep non-ASCII file names readable. fsmonitor: never run a configured hook.
    let out = Command::new("git")
        .args(["-c", "core.quotepath=off", "-c", "core.fsmonitor=false"])
        .arg("-C")
        .arg(root)
        .args(args)
        .stderr(Stdio::piped())
        .output()
        .context("failed to run git")?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn toplevel(root: &Path) -> Option<PathBuf> {
    git(root, &["rev-parse", "--show-toplevel"]).ok().map(|s| PathBuf::from(s.trim()))
}

/// Path of `root` inside its repository, with a trailing `/` (empty at the top).
pub fn prefix(root: &Path) -> String {
    git(root, &["rev-parse", "--show-prefix"]).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// Files touched by each commit, newest first. Paths are relative to `root`.
#[derive(Default, Clone)]
pub struct History {
    pub commits: Vec<(String, Vec<String>)>,
    /// Subject line of each commit, in the same order.
    pub subjects: Vec<String>,
    words: OnceLock<Vec<BTreeSet<String>>>,
}

/// Commits that touch more files than this are refactors/merges and carry no signal.
pub const MAX_FILES_PER_COMMIT: usize = 40;

impl History {
    pub fn load(root: &Path, max_commits: usize) -> History {
        let n = format!("-n{max_commits}");
        let Ok(log) = git(root, &["log", "--no-merges", "--name-only", "--format=%x1e%H%x1f%s", &n, "--", "."]) else {
            return History::default();
        };
        let pre = prefix(root);
        let mut commits = Vec::new();
        let mut subjects = Vec::new();
        for chunk in log.split('\x1e').filter(|c| !c.trim().is_empty()) {
            let mut lines = chunk.lines();
            let (hash, subject) = lines.next().unwrap_or("").split_once('\x1f').unwrap_or_default();
            let files: Vec<String> =
                lines.map(str::trim).filter(|l| !l.is_empty()).filter_map(|l| l.strip_prefix(pre.as_str()).map(str::to_string)).collect();
            commits.push((hash.trim().to_string(), files));
            subjects.push(subject.trim().to_string());
        }
        History { commits, subjects, words: OnceLock::new() }
    }

    /// History from `(subject, files)` pairs, newest first.
    pub fn from_parts(parts: Vec<(String, Vec<String>)>) -> History {
        let (subjects, files): (Vec<_>, Vec<_>) = parts.into_iter().unzip();
        History { commits: files.into_iter().map(|f| (String::new(), f)).collect(), subjects, words: OnceLock::new() }
    }

    /// Keywords of every subject (computed once).
    pub fn keywords(&self) -> &[BTreeSet<String>] {
        self.words.get_or_init(|| self.subjects.iter().map(|s| crate::task::keywords(s)).collect())
    }

    /// Normalized co-change score of every file against `file`, using only commits
    /// at positions `>= from` (older than a given point in history). Ordered, because callers sum it.
    pub fn cochange(&self, file: &str, from: usize) -> BTreeMap<String, f64> {
        let mut together: HashMap<&str, f64> = HashMap::new();
        let mut changes: HashMap<&str, f64> = HashMap::new();
        let mut target_changes = 0.0;
        for (_, files) in self.commits.iter().skip(from) {
            if files.len() > MAX_FILES_PER_COMMIT || files.is_empty() {
                continue;
            }
            for f in files {
                *changes.entry(f.as_str()).or_default() += 1.0;
            }
            if files.iter().any(|f| f == file) {
                target_changes += 1.0;
                for f in files {
                    if f != file {
                        *together.entry(f.as_str()).or_default() += 1.0;
                    }
                }
            }
        }
        together
            .into_iter()
            .map(|(f, n)| {
                let denom = (target_changes * changes.get(f).copied().unwrap_or(1.0)).sqrt().max(1.0);
                (f.to_string(), n / denom)
            })
            .collect()
    }
}

/// Read many blobs through one `git cat-file --batch` process.
pub fn read_blobs(root: &Path, specs: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("failed to run git cat-file")?;
    let mut stdin = child.stdin.take().context("no stdin")?;
    let input = specs.join("\n") + "\n";
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let mut reader = BufReader::new(child.stdout.take().context("no stdout")?);
    let mut out = Vec::with_capacity(specs.len());
    for _ in specs {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 {
            break;
        }
        let parts: Vec<&str> = header.split_whitespace().collect();
        if parts.len() < 3 || parts[1] == "missing" {
            out.push(None);
            continue;
        }
        let size: usize = parts[2].parse().unwrap_or(0);
        let mut buf = vec![0u8; size];
        reader.read_exact(&mut buf)?;
        let mut nl = [0u8; 1];
        reader.read_exact(&mut nl)?;
        out.push(Some(buf));
    }
    let _ = writer.join();
    let _ = child.wait();
    Ok(out)
}

/// `(blob id, path)` for every file in a tree.
pub fn ls_tree(root: &Path, rev: &str) -> Result<Vec<(String, String)>> {
    let out = git(root, &["ls-tree", "-r", "-z", "--full-tree", rev])?;
    Ok(out
        .split('\0')
        .filter_map(|line| {
            let (meta, path) = line.split_once('\t')?;
            let mut m = meta.split_whitespace();
            let _mode = m.next()?;
            if m.next()? != "blob" {
                return None;
            }
            Some((m.next()?.to_string(), path.to_string()))
        })
        .collect())
}

/// Files changed since the last commit (staged, unstaged and untracked), relative to the top.
pub fn changed_files(top: &Path) -> Result<Vec<String>> {
    let out = git(top, &["status", "--porcelain=v1", "-z", "--untracked-files=all"])?;
    let mut files = Vec::new();
    let mut it = out.split('\0').filter(|s| s.len() > 3);
    while let Some(e) = it.next() {
        files.push(e[3..].to_string());
        if e.starts_with('R') || e.starts_with('C') {
            it.next(); // the old name follows
        }
    }
    Ok(files)
}
