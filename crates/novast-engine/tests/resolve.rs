//! Names on changed lines must mean one definition, or be left out.

use novast_engine::index::build_mem;
use novast_engine::resolve::uses;
use std::collections::HashMap;
use std::sync::Arc;

/// Resolve all of `path`; returns `file::qual` per use and the unresolved names.
fn run(files: &[(&str, &str)], path: &str) -> (Vec<String>, Vec<String>) {
    let map: HashMap<String, Arc<str>> = files.iter().map(|(p, t)| (p.to_string(), Arc::from(*t))).collect();
    let ix = build_mem(&map);
    let code = files.iter().find(|f| f.0 == path).unwrap().1;
    let u = uses(&ix, path, code, &[(0, u32::MAX)]);
    let name = |id: &(u32, u32)| format!("{}::{}", ix.file(*id).path, ix.sym(*id).qual);
    let mut found: Vec<String> = u.found.iter().map(|alts| alts.iter().map(name).collect::<Vec<_>>().join("|")).collect();
    found.sort();
    (found, u.unresolved.into_iter().collect())
}

#[test]
fn python_names_follow_imports_and_not_spelling() {
    let files = [
        ("pkg/net.py", "class Request:\n    def url(self):\n        pass\n\n    def copy(self):\n        return self.url()\n\n\ndef load(x):\n    return x\n"),
        ("pkg/other.py", "def load(x):\n    return x\n\n\nclass Page:\n    def url(self):\n        pass\n\n    def append(self):\n        pass\n"),
        ("pkg/__init__.py", "from pkg.net import Request\n"),
        (
            "app.py",
            "from requests import load\nfrom pkg.net import load as _\nfrom pkg import Request, other\n\n\ndef go(page, items):\n    items.append(1)\n    page.url()\n    other.load(2)\n    Request.copy(page)\n    return Request(url=3)\n",
        ),
    ];
    let (found, unresolved) = run(&files, "app.py");
    assert_eq!(found, ["pkg/net.py::Request", "pkg/net.py::Request.copy", "pkg/other.py::load"]);
    assert_eq!(unresolved, ["append", "url"]);
    // `self.url()` is this class's own method, not the other class's.
    assert_eq!(run(&files, "pkg/net.py").0, ["pkg/net.py::Request.url"]);
}

#[test]
fn python_locals_hide_definitions_and_methods_are_inherited() {
    let files = [
        ("base.py", "class Base:\n    def start(self):\n        pass\n"),
        ("m.py", "from base import Base\n\n\ndef request():\n    pass\n\n\nclass A(Base):\n    def go(self, request):\n        self.start()\n        return request\n"),
    ];
    let (found, unresolved) = run(&files, "m.py");
    assert_eq!(found, ["base.py::Base", "base.py::Base.start"]);
    assert_eq!(unresolved, ["request"]);
}

#[test]
fn outside_packages_do_not_match_same_named_definitions() {
    let files = [("lib/path.py", "class Path:\n    pass\n"), ("m.py", "from pathlib import Path\n\n\ndef f():\n    return Path('.')\n")];
    assert_eq!(run(&files, "m.py"), (vec![], vec!["Path".to_string()]));
}

#[test]
fn go_packages_receivers_and_platform_files() {
    let files = [
        ("src/term.go", "package fzf\n\nimport \"x/src/tui\"\n\ntype Terminal struct{ n int }\n\nfunc (t *Terminal) draw() {\n\tt.size()\n\ttui.Init()\n\thelper()\n}\n"),
        ("src/size.go", "package fzf\n\nfunc (t *Terminal) size() int { return 1 }\n\nfunc helper() {}\n"),
        ("src/tui/unix.go", "package tui\n\nfunc Init() {}\n\nfunc helper() {}\n"),
        ("src/tui/win.go", "package tui\n\nfunc Init() {}\n"),
    ];
    let (found, unresolved) = run(&files, "src/term.go");
    assert_eq!(
        found,
        ["src/size.go::Terminal.size", "src/size.go::helper", "src/term.go::Terminal", "src/tui/unix.go::Init|src/tui/win.go::Init"]
    );
    assert!(unresolved.is_empty(), "{unresolved:?}");
}

#[test]
fn typescript_and_rust_imports() {
    let ts = [
        ("src/a.ts", "export function load() {}\nexport class Box { open() {} }\n"),
        ("src/b.ts", "export function load() {}\n"),
        ("src/c.ts", "import { load, Box } from './a';\nexport function go(q: Box) {\n  load();\n  q.open();\n}\n"),
    ];
    let (found, unresolved) = run(&ts, "src/c.ts");
    assert_eq!(found, ["src/a.ts::Box", "src/a.ts::load"]);
    assert_eq!(unresolved, ["open"]);
    let rs = [
        ("src/git.rs", "pub fn load() {}\n"),
        ("src/cfg.rs", "pub fn load() {}\npub struct Cfg;\n"),
        ("src/main.rs", "mod git;\nuse crate::cfg::{self, Cfg};\nfn main() {\n    git::load();\n    let c: Cfg = cfg::load();\n}\n"),
    ];
    assert_eq!(run(&rs, "src/main.rs").0, ["src/cfg.rs::Cfg", "src/cfg.rs::load", "src/git.rs::load"]);
}

#[test]
fn overloads_relative_paths_require_and_implicit_this() {
    let py = [
        ("p/misc.py", "from typing import overload\n\n\n@overload\ndef one(x: int) -> int: ...\n@overload\ndef one(x: str) -> str: ...\ndef one(x):\n    return x\n"),
        ("m.py", "from p.misc import one\n\n\ndef f():\n    return one(1)\n"),
    ];
    let (found, unresolved) = run(&py, "m.py");
    assert_eq!(found.len(), 1);
    assert!(found[0].starts_with("p/misc.py::one"), "{found:?}");
    assert!(unresolved.is_empty(), "{unresolved:?}");
    // The same file name in two trees: the relative path decides.
    let js = [
        ("web/App.js", "export function App() {}\n"),
        ("old/App.js", "export function App() {}\n"),
        ("old/db.js", "function openDb() {}\nfunction close() {}\nmodule.exports = { openDb, close };\n"),
        ("web/db.js", "function openDb() {}\nmodule.exports = { openDb };\n"),
        ("web/t/main.js", "import { App } from '../App';\nconst {\n  openDb,\n} = require('../../old/db');\nfunction go(close) {\n  App();\n  openDb();\n  close();\n}\n"),
    ];
    assert_eq!(run(&js, "web/t/main.js"), (vec!["old/db.js::openDb".into(), "web/App.js::App".into()], vec!["close".to_string()]));
    let rb = [
        ("base.rb", "class Base\n  def wait\n    1\n  end\nend\n"),
        ("t.rb", "require_relative 'base'\nclass T < Base\n  def run\n    wait()\n  end\nend\n"),
    ];
    assert_eq!(run(&rb, "t.rb").0, ["base.rb::Base", "base.rb::Base.wait"]);
}
