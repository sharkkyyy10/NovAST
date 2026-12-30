//! Black-box tests of the `novast` binary.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_novast");

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    std::fs::create_dir_all(r.join("src")).unwrap();
    std::fs::create_dir_all(r.join(".git")).unwrap(); // marks the root
    std::fs::write(r.join("src/math.ts"), "export function add(a: number, b: number): number {\n  return a + b;\n}\n").unwrap();
    std::fs::write(
        r.join("src/app.ts"),
        "import { add } from './math';\n\nexport function total(xs: number[]): number {\n  let t = 0;\n  for (const x of xs) {\n    t = add(t, x);\n  }\n  return t;\n}\n",
    )
    .unwrap();
    dir
}

fn novast(dir: &Path) -> Command {
    let mut c = Command::new(BIN);
    c.current_dir(dir).env("NOVAST_CACHE_DIR", dir.join(".novast-cache")).env("XDG_CONFIG_HOME", dir.join(".config")).env("HOME", dir);
    for k in ["NOVAST_PROVIDER", "NOVAST_BASE_URL", "NOVAST_MODEL", "NOVAST_API_KEY", "OPENAI_API_KEY", "ANTHROPIC_API_KEY"] {
        c.env_remove(k);
    }
    c
}

#[test]
fn context_text_and_json() {
    let dir = project();
    let out = novast(dir.path()).args(["context", "src/app.ts:6", "--budget", "500"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("## src/math.ts"), "{text}");
    assert!(text.contains("export function add(a: number, b: number): number"));
    assert!(text.contains("## src/app.ts (target: total)"));

    let out = novast(dir.path()).args(["context", "src/app.ts:6", "--json"]).output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["target"], "total");
    assert!(v["tokens"].as_u64().unwrap() <= 4000);
    assert!(v["included"].as_array().unwrap().iter().any(|i| i["symbol"] == "add"));
}

#[test]
fn bad_target_reports_clearly() {
    let dir = project();
    let out = novast(dir.path()).args(["context", "src/app.ts"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("expected FILE:LINE"));
    let out = novast(dir.path()).args(["context", "README.md:1"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("not indexed"));
}

#[test]
fn skeleton_symbol_references_index() {
    let dir = project();
    let s = novast(dir.path()).args(["skeleton", "src/app.ts"]).output().unwrap();
    let s = String::from_utf8(s.stdout).unwrap();
    assert!(s.contains("export function total(xs: number[]): number {") && !s.contains("t = add"));
    let s = String::from_utf8(novast(dir.path()).args(["symbol", "add"]).output().unwrap().stdout).unwrap();
    assert!(s.contains("## src/math.ts:1-3 add (function)") && s.contains("return a + b;"));
    let s = String::from_utf8(novast(dir.path()).args(["references", "add"]).output().unwrap().stdout).unwrap();
    assert!(s.contains("src/app.ts:3  total"), "{s}");
    let s = String::from_utf8(novast(dir.path()).args(["index"]).output().unwrap().stdout).unwrap();
    assert!(s.contains("2 files"), "{s}");
}

#[test]
fn apply_dry_run_then_write() {
    let dir = project();
    let edits = r#"[{"op":"replace_symbol","file":"src/math.ts","symbol":"add","code":"export function add(a: number, b: number): number {\n  return b + a;\n}"}]"#;
    std::fs::write(dir.path().join("e.json"), edits).unwrap();
    let out = novast(dir.path()).args(["apply", "e.json", "--dry-run"]).output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("+  return b + a;"));
    assert!(std::fs::read_to_string(dir.path().join("src/math.ts")).unwrap().contains("a + b"));
    let mut child =
        novast(dir.path()).args(["apply", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(edits.as_bytes()).unwrap();
    assert!(child.wait_with_output().unwrap().status.success());
    assert!(std::fs::read_to_string(dir.path().join("src/math.ts")).unwrap().contains("b + a"));
}

#[test]
fn mcp_session() {
    let dir = project();
    let mut child = novast(dir.path()).arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut rpc = |msg: Value| -> Option<Value> {
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        msg.get("id")?;
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        Some(serde_json::from_str(&line).unwrap())
    };
    let init = rpc(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}})).unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "novast");
    assert!(rpc(json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());
    let tools = rpc(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).unwrap();
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec![
            "novast_context",
            "novast_pointer",
            "novast_expand",
            "novast_rename",
            "novast_locate",
            "novast_missing",
            "novast_reset",
            "novast_map",
            "novast_skeleton",
            "novast_symbol",
            "novast_references",
            "novast_apply"
        ]
    );
    let ctx = rpc(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"novast_context","arguments":{"file":"src/app.ts","line":6,"budget":400}}})).unwrap();
    assert_eq!(ctx["result"]["isError"], false);
    assert!(ctx["result"]["content"][0]["text"].as_str().unwrap().contains("export function add"));
    // Delta: the second call does not resend `add`.
    let again = rpc(json!({"jsonrpc":"2.0","id":31,"method":"tools/call","params":{"name":"novast_context","arguments":{"file":"src/app.ts","line":4,"budget":400}}})).unwrap();
    let t = again["result"]["content"][0]["text"].as_str().unwrap();
    assert!(t.contains("already in your context, unchanged: src/math.ts (add)"), "{t}");
    let reset = rpc(json!({"jsonrpc":"2.0","id":32,"method":"tools/call","params":{"name":"novast_reset","arguments":{}}})).unwrap();
    assert!(reset["result"]["content"][0]["text"].as_str().unwrap().starts_with("forgot "));
    let bad = rpc(json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"novast_apply","arguments":{"edits":[{"op":"delete_symbol","file":"src/app.ts","symbol":"missing"}]}}})).unwrap();
    assert_eq!(bad["result"]["isError"], true);
    assert!(bad["result"]["content"][0]["text"].as_str().unwrap().contains("no symbol `missing`"));
    let unknown = rpc(json!({"jsonrpc":"2.0","id":5,"method":"nope"})).unwrap();
    assert_eq!(unknown["error"]["code"], -32601);
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

/// One-connection-per-request mock of a chat API. Returns the replies it was asked for.
fn mock_server(replies: Vec<Value>) -> (u16, std::thread::JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for reply in replies {
            let (mut sock, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut len = 0usize;
            loop {
                let mut l = String::new();
                reader.read_line(&mut l).unwrap();
                if l == "\r\n" || l.is_empty() {
                    break;
                }
                if let Some(v) = l.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            seen.push(serde_json::from_slice(&body).unwrap());
            let text = reply.to_string();
            write!(
                sock,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            )
            .unwrap();
        }
        seen
    });
    (port, h)
}

fn openai_reply(content: &str) -> Value {
    json!({"choices": [{"message": {"role": "assistant", "content": content}}]})
}

#[test]
fn edit_loop_repairs_rejected_edits() {
    let dir = project();
    let broken = r#"[{"op":"replace_symbol","file":"src/math.ts","symbol":"add","code":"export function add(a: number, b: number): number {\n  return a + ;\n}"}]"#;
    let fixed = "```json\n[{\"op\":\"replace_symbol\",\"file\":\"src/math.ts\",\"symbol\":\"add\",\"code\":\"export function add(a: number, b: number): number {\\n  return a + b + 0;\\n}\"}]\n```";
    let (port, h) = mock_server(vec![openai_reply(broken), openai_reply(fixed)]);
    let out = novast(dir.path())
        .args(["edit", "src/math.ts:2", "make", "it", "explicit"])
        .env("NOVAST_BASE_URL", format!("http://127.0.0.1:{port}/v1"))
        .env("NOVAST_MODEL", "test-model")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("after 2 attempt(s)"), "{stderr}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("src/math.ts")).unwrap(),
        "export function add(a: number, b: number): number {\n  return a + b + 0;\n}\n"
    );
    let seen = h.join().unwrap();
    assert_eq!(seen[0]["model"], "test-model");
    assert!(seen[0]["messages"][1]["content"].as_str().unwrap().contains("# Request\nmake it explicit"));
    let feedback = seen[1]["messages"][3]["content"].as_str().unwrap();
    assert!(feedback.contains("introduces syntax errors"), "the rejection is fed back: {feedback}");
}

#[test]
fn edit_with_anthropic_shape() {
    let dir = project();
    let reply = json!({"content": [{"type": "text", "text": "[{\"op\":\"append\",\"file\":\"src/math.ts\",\"code\":\"export const ZERO = 0;\"}]"}]});
    let (port, h) = mock_server(vec![reply]);
    let out = novast(dir.path())
        .args(["edit", "src/math.ts:1", "add", "a", "constant", "--dry-run"])
        .env("NOVAST_PROVIDER", "anthropic")
        .env("NOVAST_BASE_URL", format!("http://127.0.0.1:{port}"))
        .env("NOVAST_API_KEY", "k")
        .env("NOVAST_MODEL", "m")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("+export const ZERO = 0;"));
    assert!(!std::fs::read_to_string(dir.path().join("src/math.ts")).unwrap().contains("ZERO"), "dry run writes nothing");
    let seen = h.join().unwrap();
    assert!(seen[0]["system"].as_str().unwrap().contains("replace_symbol"));
}

#[test]
fn edit_without_configuration_explains() {
    let dir = project();
    let out = novast(dir.path()).args(["edit", "src/math.ts:1", "x"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("NOVAST_MODEL"));
}

#[cfg(unix)]
#[test]
fn bridge_requires_token_and_local_host() {
    let dir = project();
    // Start the bridge and wait for its own "listening" line. A free port can be taken by a
    // parallel test between probing and binding, so retry on a fresh port if it fails.
    let (mut child, port) = 'start: {
        for _ in 0..5 {
            let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let mut child = novast(dir.path()).args(["serve", "--port", &port.to_string()]).stderr(Stdio::piped()).spawn().unwrap();
            let mut err = BufReader::new(child.stderr.take().unwrap());
            let mut line = String::new();
            if err.read_line(&mut line).unwrap_or(0) > 0 && line.contains("novast bridge on") {
                // keep draining stderr so the child never blocks on a full pipe
                std::thread::spawn(move || {
                    let mut sink = String::new();
                    let _ = err.read_to_string(&mut sink);
                });
                break 'start (child, port);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        panic!("bridge did not start");
    };
    let out = novast(dir.path()).arg("token").output().unwrap();
    let token = String::from_utf8(out.stdout).unwrap().lines().last().unwrap().trim().to_string();
    assert_eq!(token.len(), 48);
    let base = format!("http://127.0.0.1:{port}");
    let status = |r: Result<ureq::Response, ureq::Error>| match r {
        Ok(r) => r.status(),
        Err(ureq::Error::Status(c, _)) => c,
        Err(e) => panic!("{e}"),
    };
    assert_eq!(status(ureq::get(&format!("{base}/health")).call()), 200);
    assert_eq!(status(ureq::get(&format!("{base}/context")).call()), 401);
    assert_eq!(status(ureq::get(&format!("{base}/context")).set("Host", "evil.example:80").set("X-NovAST-Token", &token).call()), 403);
    assert_eq!(status(ureq::get(&format!("{base}/context")).set("Authorization", &format!("Bearer {token}")).call()), 409);
    let r = ureq::post(&format!("{base}/focus"))
        .set("X-NovAST-Token", &token)
        .send_string(&json!({"file": dir.path().join("src/app.ts").to_string_lossy(), "line": 6}).to_string());
    assert_eq!(status(r), 200);
    let r = ureq::get(&format!("{base}/context?budget=300")).set("X-NovAST-Token", &token).call().unwrap();
    assert!(r.header("Access-Control-Allow-Origin").is_none(), "no CORS: web pages must not read code");
    let v: Value = serde_json::from_str(&r.into_string().unwrap()).unwrap();
    assert_eq!(v["target"], "total");
    assert!(v["context"].as_str().unwrap().contains("export function add"));
    child.kill().unwrap();
    let _ = child.wait();
}

#[test]
fn edit_loop_follows_up_on_signature_drift() {
    let dir = project();
    let changed = r#"[{"op":"replace_symbol","file":"src/math.ts","symbol":"add","code":"export function add(a: number, b: number, c: number): number {\n  return a + b + c;\n}"}]"#;
    let (port, h) = mock_server(vec![openai_reply(changed), openai_reply("[]")]);
    let out = novast(dir.path())
        .args(["edit", "src/math.ts:2", "take", "three", "numbers"])
        .env("NOVAST_BASE_URL", format!("http://127.0.0.1:{port}/v1"))
        .env("NOVAST_MODEL", "m")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("warning: `add` in src/math.ts changed signature"), "{stderr}");
    assert!(stderr.contains("src/app.ts:3 total"), "{stderr}");
    let seen = h.join().unwrap();
    let follow = seen[1]["messages"][3]["content"].as_str().unwrap();
    assert!(follow.contains("change definitions other code depends on"), "{follow}");
    assert!(std::fs::read_to_string(dir.path().join("src/math.ts")).unwrap().contains("c: number"));
}

#[test]
fn context_explain_and_session() {
    let dir = project();
    let out = novast(dir.path()).args(["context", "src/app.ts:6", "--explain"]).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("p(need)") && err.contains("src/math.ts::add"), "{err}");
    assert!(err.contains("expected coverage"), "{err}");
    let sess = dir.path().join("s.json");
    let s = sess.to_str().unwrap();
    assert!(novast(dir.path()).args(["context", "src/app.ts:6", "--session", s]).output().unwrap().status.success());
    let second = novast(dir.path()).args(["context", "src/app.ts:4", "--session", s]).output().unwrap();
    assert!(String::from_utf8_lossy(&second.stdout).contains("already in your context, unchanged: src/math.ts (add)"));
}

fn verbose(dir: &Path) {
    let mut a = String::new();
    for i in 0..10 {
        a.push_str(&format!("export function computeRequestDescriptor{i}(incomingRequestDescriptor: string): string {{\n  return incomingRequestDescriptor + incomingRequestDescriptor + '{i}';\n}}\n"));
    }
    a.push_str("export function dispatchAll(incomingRequestDescriptor: string): string {\n");
    for i in 0..10 {
        a.push_str(&format!("  incomingRequestDescriptor = computeRequestDescriptor{i}(incomingRequestDescriptor);\n"));
    }
    a.push_str("  return incomingRequestDescriptor;\n}\n");
    std::fs::write(dir.join("src/req.ts"), a).unwrap();
}

#[test]
fn max_compression_round_trips_through_edits() {
    let dir = project();
    verbose(dir.path());
    // Context with aliases recorded in a session file, then an aliased edit applied through it.
    let sess = dir.path().join("s.json");
    let out =
        novast(dir.path()).args(["--compress", "max", "context", "src/req.ts:12", "--session", sess.to_str().unwrap()]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.contains("## aliases: "), "{text}");
    let session: Value = serde_json::from_str(&std::fs::read_to_string(&sess).unwrap()).unwrap();
    let pairs = session["aliases"].as_array().unwrap();
    let (alias, name) = pairs
        .iter()
        .map(|p| (p[0].as_str().unwrap().to_string(), p[1].as_str().unwrap().to_string()))
        .find(|(_, n)| n == "incomingRequestDescriptor")
        .expect("the long parameter is aliased");
    let edits = format!(
        r#"[{{"op":"edit_symbol","file":"src/req.ts","symbol":"dispatchAll","find":"  return {alias};","replace":"  return {alias}.trim();"}}]"#
    );
    std::fs::write(dir.path().join("e.json"), edits).unwrap();
    let out = novast(dir.path()).args(["apply", "e.json", "--session", sess.to_str().unwrap()]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let after = std::fs::read_to_string(dir.path().join("src/req.ts")).unwrap();
    assert!(after.contains(&format!("  return {name}.trim();")), "{after}");
}

#[test]
fn edit_loop_expands_aliases_from_the_model() {
    let dir = project();
    verbose(dir.path());
    // The model answers in aliased form; whatever alias it uses must be expanded. Build the
    // same context the CLI will send to learn the alias first.
    let out = novast(dir.path()).args(["--compress", "max", "context", "src/req.ts:12", "--json"]).output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let alias =
        v["aliases"].as_array().unwrap().iter().find(|p| p[1] == "incomingRequestDescriptor").unwrap()[0].as_str().unwrap().to_string();
    let reply = format!(
        r#"[{{"op":"edit_symbol","file":"src/req.ts","symbol":"dispatchAll","find":"  return {alias};","replace":"  return {alias}.toUpperCase();"}}]"#
    );
    let (port, h) = mock_server(vec![openai_reply(&reply)]);
    let out = novast(dir.path())
        .args(["--compress", "max", "edit", "src/req.ts:12", "shout", "--budget", "4000"])
        .env("NOVAST_BASE_URL", format!("http://127.0.0.1:{port}/v1"))
        .env("NOVAST_MODEL", "m")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let sent = h.join().unwrap();
    assert!(sent[0]["messages"][1]["content"].as_str().unwrap().contains("## aliases: "));
    assert!(std::fs::read_to_string(dir.path().join("src/req.ts")).unwrap().contains("  return incomingRequestDescriptor.toUpperCase();"));
}

#[test]
fn rename_and_pointer_commands() {
    let dir = project();
    let out = novast(dir.path()).args(["pointer", "src/app.ts:6", "--budget", "200", "--toc", "200"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let out = novast(dir.path()).args(["expand", "src/math.ts::add"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("return a + b;"));
    let out = novast(dir.path()).args(["rename", "add", "sum"]).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && err.contains("0 model tokens"), "{err}");
    assert!(std::fs::read_to_string(dir.path().join("src/app.ts")).unwrap().contains("import { sum } from './math';"));
    assert!(std::fs::read_to_string(dir.path().join("src/app.ts")).unwrap().contains("t = sum(t, x);"));
    assert!(std::fs::read_to_string(dir.path().join("src/math.ts")).unwrap().starts_with("export function sum("));
}

#[test]
fn locate_and_missing_learn_from_history() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let git = |args: &[&str]| {
        let id = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
        assert!(Command::new("git").arg("-C").arg(d).args(id).args(args).output().unwrap().status.success(), "git {args:?}");
    };
    git(&["init", "-q"]);
    for i in 0..8 {
        std::fs::write(d.join("schema.ts"), format!("export const columns = {i};\n")).unwrap();
        std::fs::write(d.join("migrate.ts"), format!("export function applySteps() {{ return {i}; }}\n")).unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "extend customer table"]);
    }
    std::fs::write(d.join("mailer.ts"), "export function sendWelcomeEmail() { return 1; }\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "greeting"]);
    let run = |args: &[&str]| {
        let o = novast(d).args(args).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    assert!(run(&["locate", "welcome", "emails", "are", "sent", "twice"]).starts_with("mailer.ts  sendWelcomeEmail:1"));
    // No code mentions customers; only past commit messages do.
    let t = run(&["locate", "customer table needs a phone number"]);
    assert!(t.contains("schema.ts") && t.contains("[similar past commits]") && !t.contains("mailer.ts"), "{t}");
    std::fs::write(d.join("schema.ts"), "export const columns = 99;\n").unwrap();
    assert!(run(&["missing"]).contains("migrate.ts  (with schema.ts in 8 past commits)"));
    assert!(run(&["missing", "schema.ts", "migrate.ts"]).contains("nothing seems to be missing"));
    let c = run(&["context", "schema.ts:1", "--task", "send the welcome email", "--json"]);
    assert!(c.contains("sendWelcomeEmail"), "{c}");
}
