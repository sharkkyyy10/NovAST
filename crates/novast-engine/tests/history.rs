//! History replay on a scripted git repository.

use novast_engine::bench::{self, Options};
use novast_engine::Config;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

fn commit(dir: &Path, files: &[(&str, &str)], msg: &str) {
    for (p, t) in files {
        std::fs::write(dir.join(p), t).unwrap();
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", msg]);
}

#[test]
fn replay_finds_needs_and_scores_methods() {
    if Command::new("git").arg("--version").output().is_err() {
        eprintln!("git not available; skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::env::set_var("NOVAST_CACHE_DIR", d.join(".cache"));
    git(d, &["init", "-q"]);
    commit(
        d,
        &[
            ("util.py", "def parse(text):\n    return text.split()\n\n\ndef render(items):\n    return ' '.join(items)\n"),
            ("app.py", "from util import parse\n\n\ndef run(text):\n    words = parse(text)\n    return len(words)\n"),
        ],
        "init",
    );
    commit(
        d,
        &[
            ("util.py", "def parse(text):\n    return text.split()\n\n\ndef render(items):\n    return ', '.join(items)\n"),
            ("app.py", "from util import parse, render\n\n\ndef run(text):\n    words = parse(text)\n    return render(words)\n"),
        ],
        "use render",
    );
    let opts = Options { commits: 10, budgets: vec![200, 2000], max_files: 12 };
    let cases = bench::collect(d, &opts, &Config::default()).unwrap();
    assert_eq!(cases.len(), 1);
    let c = &cases[0];
    assert!(
        c.used.iter().any(|u| u.any.iter().any(|(_, q)| q == "render")) || c.modified.iter().any(|(_, q)| q == "render"),
        "render is needed: {:?} {:?}",
        c.used,
        c.modified
    );
    let scores = bench::evaluate(&cases, &[2000], &["novast", "skeleton", "window"]);
    let novast = scores.iter().find(|s| s.method == "novast").unwrap();
    assert!((novast.recall - 1.0).abs() < 1e-9, "everything fits in 2000 tokens: {novast:?}");
    assert!(novast.max_tokens <= 2000);
    // Training on replayed commits yields a valid model, and sessions replay.
    let mut cases = cases;
    let m = bench::train_cases(&mut cases, &[0]);
    assert!(m.is_valid() && m.trained_on > 0);
    let s = bench::sessions(&cases, 2000);
    assert!(s.recall_delta >= s.recall_plain - 1e-9);
    let comp = bench::compression(d, &mut cases, 2000);
    assert_eq!(comp.levels.len(), 3);
    // A 40-token toy repo can cost more than its files (headers); only the budget is a given.
    assert!(comp.levels.iter().all(|l| l.mean_tokens <= 2000.0 && l.vs_files <= 1.0));
    assert!(comp.output.edits >= 1);
    assert!(comp.output.edit_symbol <= comp.output.replace_symbol);
}
