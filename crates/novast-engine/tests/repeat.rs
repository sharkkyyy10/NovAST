//! The same request must give the same answer, down to the last bit of every score.
//!
//! Every `HashMap` is seeded differently, even inside one process, so a sum or a tie that
//! depends on map order shows up when the same call is simply made again.

use novast_engine::context::{self, Request};
use novast_engine::git::History;
use novast_engine::index::{build_mem, MemSource};
use novast_engine::{task, Config, Workspace};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Many look-alike files that change with the target at uneven rates: most scores are
/// nearly tied, which is where rounding decides the order.
fn workspace() -> Workspace {
    let mut files: HashMap<String, Arc<str>> = HashMap::new();
    files.insert("app.py".into(), "from m0 import load_0\n\n\ndef run(text):\n    return load_0(text)\n".into());
    for i in 0..60 {
        let body = format!(
            "def load_{i}(text):\n    return parse_{i}(text)\n\n\ndef parse_{i}(text):\n    return text.split()\n\n\ndef save_{i}(rows):\n    return rows\n"
        );
        files.insert(format!("m{i}.py"), body.into());
    }
    let mut commits = Vec::new();
    for c in 0..90usize {
        let mut f = vec!["app.py".to_string()];
        f.extend((0..60).filter(|i| (c * 7 + i * 3) % (5 + i % 11) == 0).take(12).map(|i| format!("m{i}.py")));
        commits.push((format!("fix load and save step {} for parse {}", c % 13, c % 7), f));
    }
    let index = build_mem(&files);
    Workspace::from_parts(
        PathBuf::from("/none"),
        index,
        Arc::new(MemSource { files }),
        Config::default(),
        Arc::new(History::from_parts(commits)),
    )
}

const TIMES: usize = 12;

#[test]
fn pointer_is_repeatable() {
    let ws = workspace();
    for words in [None, Some("load fails when the parse step is slow, save too")] {
        let mut req = Request::new("app.py", 5, 400);
        req.task = words.map(str::to_string);
        let once = || {
            let p = context::pointer(&ws, &req, 600).unwrap();
            let bits: Vec<_> = p.toc.iter().map(|e| (e.file.clone(), e.symbol.clone(), e.score.to_bits(), e.p_need.to_bits())).collect();
            (p.text, bits)
        };
        let first = once();
        assert!(first.1.len() > 20, "the list should be long enough to have near ties: {}", first.1.len());
        for i in 1..TIMES {
            let again = once();
            assert_eq!(again.0, first.0, "text changed on call {i}, task {words:?}");
            assert_eq!(again.1, first.1, "scores changed on call {i}, task {words:?}");
        }
    }
}

#[test]
fn build_map_and_locate_are_repeatable() {
    let ws = workspace();
    let words = "load fails when the parse step is slow, save too";
    let once = || {
        // A new workspace each time, so nothing is remembered between calls.
        let ws = Workspace::from_parts(ws.root.clone(), workspace().index, ws.source.clone(), ws.config.clone(), ws.history.clone());
        let mut req = Request::new("app.py", 5, 900);
        req.task = Some(words.into());
        let places: Vec<_> =
            task::locate(&ws.index, &ws.history, words, 0, 1.0, 1.0).into_iter().map(|p| (p.file, p.score.to_bits(), p.symbols)).collect();
        let c = context::build(&ws, &req).unwrap();
        (c.text, c.coverage.map(f64::to_bits), context::map(&ws, 500).unwrap().text, places)
    };
    let first = once();
    for _ in 1..TIMES {
        assert_eq!(once(), first);
    }
}
