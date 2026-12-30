//! Hostile input: every hole found by attacking the tool stays closed, and a seeded
//! fuzzer checks that broken code and broken edits never panic or corrupt files.

use novast_engine::codemod::rename;
use novast_engine::context::{self, Request};
use novast_engine::lang::Lang;
use novast_engine::weave::{self, Edit};
use novast_engine::Workspace;
use std::fs;
use std::path::Path;

fn put(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn ws(files: &[(&str, &str)]) -> (tempfile::TempDir, Workspace) {
    let dir = tempfile::tempdir().unwrap();
    for (p, t) in files {
        put(dir.path(), p, t);
    }
    let w = Workspace::open(dir.path(), false).unwrap();
    (dir, w)
}

fn create(file: &str) -> Vec<Edit> {
    vec![Edit::CreateFile { file: file.into(), code: "x".into() }]
}

#[test]
fn git_metadata_is_off_limits_in_every_spelling() {
    let (_d, w) = ws(&[("a.ts", "export const a = 1;\n")]);
    for f in [
        ".git/hooks/pre-commit",
        ".GIT/config",
        "sub/.git/config",
        "./.git/x",
        ".git./x",
        ".git /x",
        "GIT~1/x",
        ".git::$INDEX_ALLOCATION/x",
    ] {
        let e = weave::plan(&w, &create(f)).unwrap_err().to_string();
        assert!(e.contains("off limits"), "{f}: {e}");
    }
    // Neighbors that merely look similar are fine.
    assert!(weave::plan(&w, &create(".github/workflows/x.yml")).is_ok());
    assert!(weave::plan(&w, &create(".gitignore")).is_ok());
}

#[cfg(unix)]
#[test]
fn symlinks_cannot_lead_out_or_be_replaced() {
    let (d, w) = ws(&[("src/a.ts", "export const a = 1;\n")]);
    let out = tempfile::tempdir().unwrap();
    fs::write(out.path().join("real.ts"), "export const s = 1;\n").unwrap();
    std::os::unix::fs::symlink(out.path(), d.path().join("src/link")).unwrap();
    std::os::unix::fs::symlink(out.path().join("real.ts"), d.path().join("src/sym.ts")).unwrap();
    assert!(weave::plan(&w, &create("src/link/evil.ts")).unwrap_err().to_string().contains("escapes"));
    let e = [Edit::Append { file: "src/sym.ts".into(), code: "x".into() }];
    assert!(weave::plan(&w, &e).unwrap_err().to_string().contains("symbolic link"));
    // A link planted between planning and writing is caught too.
    let ch = weave::plan(&w, &create("later/x.ts")).unwrap();
    std::os::unix::fs::symlink(out.path(), d.path().join("later")).unwrap();
    assert!(weave::write(&w, &ch).is_err());
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 1, "nothing appeared outside");
}

#[test]
fn unreadable_text_is_never_overwritten() {
    let (d, w) = ws(&[("a.ts", "export const a = 1;\n")]);
    fs::write(d.path().join("latin.ts"), b"const l = \"\xe9\";\n").unwrap();
    assert!(weave::plan(&w, &create("latin.ts")).unwrap_err().to_string().contains("not UTF-8"));
}

#[test]
fn a_file_changed_since_planning_stops_the_whole_batch() {
    let (d, w) = ws(&[("a.ts", "export const a = 1;\n"), ("b.ts", "export const b = 1;\n")]);
    let e: Vec<Edit> = ["a.ts", "b.ts"].iter().map(|f| Edit::Append { file: f.to_string(), code: "export const z = 1;".into() }).collect();
    let ch = weave::plan(&w, &e).unwrap();
    put(d.path(), "b.ts", "export const b = 'edited by a person';\n");
    assert!(weave::write(&w, &ch).unwrap_err().to_string().contains("changed on disk"));
    assert_eq!(fs::read_to_string(d.path().join("a.ts")).unwrap(), "export const a = 1;\n");
    assert!(fs::read_to_string(d.path().join("b.ts")).unwrap().contains("edited by a person"));
}

#[cfg(unix)]
#[test]
fn a_failure_midway_restores_everything() {
    use std::os::unix::fs::PermissionsExt;
    let (d, w) = ws(&[("a.ts", "export const a = 1;\n"), ("z/z.ts", "export const z = 1;\n")]);
    let ro = d.path().join("z");
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(ro.join("probe"), "x").is_ok() {
        return; // running as root: permissions do not apply
    }
    let e = vec![
        Edit::Append { file: "a.ts".into(), code: "export const n = 1;".into() },
        Edit::CreateFile { file: "new/deep/n.ts".into(), code: "export const n = 1;".into() },
        Edit::Append { file: "z/z.ts".into(), code: "export const n = 1;".into() },
    ];
    let ch = weave::plan(&w, &e).unwrap();
    let err = weave::write(&w, &ch).unwrap_err().to_string();
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(err.contains("nothing was changed"), "{err}");
    assert_eq!(fs::read_to_string(d.path().join("a.ts")).unwrap(), "export const a = 1;\n");
    assert!(!d.path().join("new").exists());
    assert_eq!(fs::read_dir(d.path()).unwrap().count(), 2, "no temporary files left");
}

#[test]
fn crlf_files_stay_crlf() {
    let (d, w) = ws(&[("a.ts", "export function a() {\r\n  return 1;\r\n}\r\nexport function b() {\r\n  return 2;\r\n}\r\n")]);
    let e = vec![
        Edit::ReplaceSymbol { file: None, symbol: "a".into(), code: "export function a() {\n  const q = 5;\n  return q;\n}".into() },
        Edit::EditSymbol { file: None, symbol: "b".into(), find: "  return 2;\n}".into(), replace: "  return 3;\n}".into() },
    ];
    weave::write(&w, &weave::plan(&w, &e).unwrap()).unwrap();
    let t = fs::read_to_string(d.path().join("a.ts")).unwrap();
    assert_eq!(t, "export function a() {\r\n  const q = 5;\r\n  return q;\r\n}\r\nexport function b() {\r\n  return 3;\r\n}\r\n");
}

#[test]
fn rename_keeps_object_keys_and_other_members() {
    let (_d, w) = ws(&[
        ("math.js", "export function add(a) { return a; }\nexport const api = { add };\nexport const use = () => api.add(1) + add(2);\n"),
        ("ns.js", "import * as math from './math';\nexport const y = math.add(3) + new Set().add(4);\n"),
        ("k.js", "import { add } from './math';\nexport const opts = { add: 1, run: add };\n"),
    ]);
    let p = rename(&w, "add", "sum", None).unwrap();
    let after = |f: &str| p.changes.iter().find(|c| c.path == f).unwrap().after.clone();
    assert!(after("math.js").contains("{ add: sum }") && after("math.js").contains("api.add(1) + sum(2)"), "{}", after("math.js"));
    assert!(after("ns.js").contains("math.sum(3) + new Set().add(4)"), "{}", after("ns.js"));
    assert!(after("k.js").contains("import { sum }") && after("k.js").contains("{ add: 1, run: sum }"), "{}", after("k.js"));
    assert_eq!(p.left_alone.len(), 3, "{:?}", p.left_alone);
}

#[test]
fn rename_refuses_shadowing_and_collisions() {
    let (_d, w) = ws(&[
        ("s.js", "export function total(x) { return x; }\nexport function o() { const total = 3; return total; }\n"),
        ("c.js", "export function foo(x) { return x; }\nexport function h() { const bar = 3; return foo(bar); }\n"),
        ("p.py", "def load(x):\n    return x\n\ndef go(load):\n    return load(1)\n"),
        ("q.py", "class A:\n    def run(self):\n        return self.run2()\n    def run2(self):\n        return 1\n\ndef free(run2):\n    return run2\n"),
    ]);
    assert!(rename(&w, "total", "grand", None).unwrap_err().contains("s.js:2: a local variable or parameter"));
    assert!(rename(&w, "foo", "bar", None).unwrap_err().contains("would collide"));
    assert!(rename(&w, "load", "fetch", None).unwrap_err().contains("p.py:4"));
    // A method is reached through an object, so an unrelated parameter of that name is safe.
    let p = rename(&w, "run2", "step", None).unwrap();
    let t = &p.changes[0].after;
    assert!(t.contains("self.step()") && t.contains("def step(self)") && t.contains("def free(run2):\n    return run2"), "{t}");
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize % n.max(1)
    }
}

/// Cut, duplicate, and splice hostile fragments at character boundaries.
fn mutate(r: &mut Rng, src: &str) -> String {
    const BAD: &[&str] =
        &["{", "}", "((((", "\"", "`${", "/*", "\r\n", "\t", "\u{feff}", "é—🚀", "α", "\0", "\n\n\n", "class ", "=>", "#", "'''", "⋮"];
    let mut s: Vec<char> = src.chars().collect();
    for _ in 0..1 + r.below(5) {
        let (a, n) = (r.below(s.len() + 1), r.below(30));
        let b = (a + n).min(s.len());
        match r.below(3) {
            0 => drop(s.drain(a..b)),
            1 => {
                let piece: Vec<char> = s[a..b].to_vec();
                s.splice(a..a, piece);
            }
            _ => drop(s.splice(a..a, BAD[r.below(BAD.len())].chars())),
        }
    }
    s.into_iter().collect()
}

#[test]
fn fuzz_broken_code_and_edits() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut fixtures: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    fixtures.sort();
    let mut r = Rng(20261230);
    for f in &fixtures {
        let name = f.file_name().unwrap().to_str().unwrap();
        let src = fs::read_to_string(f).unwrap();
        let lang = Lang::from_path(f).unwrap();
        for round in 0..150 {
            let code = mutate(&mut r, &src);
            let Some(ix) = novast_engine::parse::index_source(name, lang, &code) else { continue };
            for s in &ix.symbols {
                assert!(s.start_byte <= s.decl_byte && s.decl_byte <= s.end_byte && s.end_byte as usize <= code.len(), "{name} #{round}");
                assert!(code.is_char_boundary(s.start_byte as usize) && code.is_char_boundary(s.end_byte as usize));
                assert!(s.start_row <= s.end_row, "{name} #{round} {}", s.qual);
                if let Some((lo, hi)) = s.hide {
                    assert!(
                        s.start_row < lo && lo <= hi && hi <= s.end_row,
                        "{name} #{round} {}: {lo}..{hi} in {}..{}",
                        s.qual,
                        s.start_row,
                        s.end_row
                    );
                }
            }
            if round % 15 != 0 {
                continue;
            }
            // The expensive part, on a sample: contexts stay in budget; accepted edits apply exactly.
            let (d, w) = ws(&[(name, &code)]);
            let line = 1 + r.below(code.lines().count().max(1)) as u32;
            let budget = [0, 1, 40, 200][r.below(4)];
            if let Ok(c) = context::build(&w, &Request::new(name, line, budget)) {
                assert!(w.tok.count(&c.text) <= budget, "{name} #{round}: over {budget}");
            }
            if let Some(s) = ix.symbols.get(r.below(ix.symbols.len())) {
                let e = [
                    Edit::ReplaceSymbol { file: Some(name.into()), symbol: s.qual.clone(), code: mutate(&mut r, &src) },
                    Edit::DeleteSymbol { file: Some(name.into()), symbol: s.qual.clone() },
                    Edit::EditSymbol {
                        file: Some(name.into()),
                        symbol: s.qual.clone(),
                        find: "return".into(),
                        replace: "\r\nreturn é".into(),
                    },
                ];
                let e = &e[r.below(3)..][..1];
                match weave::plan(&w, e) {
                    Ok(ch) => {
                        weave::write(&w, &ch).unwrap();
                        assert_eq!(fs::read_to_string(d.path().join(name)).unwrap(), ch[0].after);
                    }
                    Err(_) => assert_eq!(fs::read_to_string(d.path().join(name)).unwrap(), code, "a refused edit changes nothing"),
                }
                let _ = rename(&w, &s.name, "renamed_by_fuzz", Some(name));
            }
        }
    }
}

#[test]
fn edit_json_from_a_model_never_panics() {
    let good = r#"```json
[{"op":"edit_symbol","symbol":"a","find":"x","replace":"é"},{"op":"append","file":"a.ts","code":"y"}]
```"#;
    let mut r = Rng(7);
    for _ in 0..3000 {
        let _ = weave::parse_edits(&mutate(&mut r, good));
    }
    assert_eq!(weave::parse_edits(good).unwrap().len(), 2);
}
