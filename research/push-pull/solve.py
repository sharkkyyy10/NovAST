"""Give each context to the writer, apply its edits, run the tests. solve.py [threads] [commit prefixes]. Safe to run again.
With SIX=1 in the environment: the sixth run (12 more repositories, pull and push only)."""
import hashlib, json, os, re, subprocess, sys, tempfile, threading, time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from sandbox import *

MODEL = "gemini-helium-high"
SIX = bool(os.environ.get("SIX"))
NOVAST = HERE.parents[1] / "target/release/novast"
CACHE = HERE / "cache/solve"
PROTOCOL = subprocess.run([str(NOVAST), "protocol"], capture_output=True, text=True, check=True).stdout
SYSTEM = ("You are a precise code editor working inside a repository. You receive part of its code: files after `##` headers, with omitted "
          "code shown as ⋮, sometimes followed by a list of other definitions. Make the change that resolves the issue and makes the given tests pass. "
          "The tests are already in the repository; do not edit them. You cannot ask for more code: do your best with what is shown.")
stop = threading.Event()

last = [0.0, True]
lock = threading.Lock()

def quota_left():
    """Leave the account 10% of its week and 5% of its five hours. Looked up at most every two minutes."""
    with lock:
        if time.time() - last[0] > 120:
            u = subprocess.run(["agy", "usage"], capture_output=True, text=True).stdout
            now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
            # A limit whose reset time (UTC) has passed says nothing about the new window.
            left = {k: float(x) for k, x, reset in re.findall(r"(Weekly|Five Hour) Limit Remaining\s+([\d.]+)%\s+(\S+)", u) if reset > now}
            last[:] = [time.time(), left.get("Weekly", 100) > 10 and left.get("Five Hour", 100) > 5]
        return last[1]

def ask(prompt):
    """One reply, no tools, from an empty folder. Cached by the prompt."""
    f = CACHE / (hashlib.sha256(f"{MODEL}\0{prompt}".encode()).hexdigest()[:20] + ".json")
    if f.exists():
        return json.loads(f.read_text())
    if not stop.is_set() and not quota_left():
        stop.set()
        raise RuntimeError("quota reserve reached")
    if stop.is_set():
        raise RuntimeError("stopped")
    empty = Path(tempfile.gettempdir()) / "push-pull-empty"
    empty.mkdir(exist_ok=True)
    p = subprocess.run(["timeout", "600", "agy", "--sandbox", "--mode", "plan", "--model", MODEL, "--output-format", "json", "-p", prompt],
                       cwd=empty, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    try:
        v = json.loads(p.stdout)
        assert v["status"] == "SUCCESS" and v["response"].strip()
    except Exception:
        stop.set()  # most likely the quota: keep what we have
        raise RuntimeError(f"agy: {p.stdout[-300:]} {p.stderr[-300:]}")
    f.write_text(json.dumps(v))
    return v

def apply(tree, reply):
    """Apply edits with novast; returns an error text or None."""
    e = subprocess.run([str(NOVAST), "apply", "--root", str(tree), "--no-cache", "-"], input=reply, capture_output=True, text=True, timeout=120)
    return None if e.returncode == 0 else (e.stderr + e.stdout)[-3000:]

def test_diff(repo, commit):
    t = [p for _, p in changed(repo, commit) if is_test(repo, p) and p.endswith((".py", ".go"))]
    return git(repo, "diff", "--no-renames", commit + "^", commit, "--", *t).decode(errors="replace")

def one(job):
    v, c, arm = job
    repo, commit = v["repo"], v["commit"]
    text = c["arms"][arm]["text"]
    prompt = (f"Do not use any tools. Do not look anything up. Answer from this message alone.\n\n{SYSTEM}\n\n{PROTOCOL}\n\n# Context\n{text}\n\n"
              f"# Issue\n{c['task']}\n\n# Tests that must pass\n```diff\n{v['diff']}\n```\n")
    r = {"repo": repo, "commit": commit, "arm": arm, "tokens": c["arms"][arm]["tokens"], "tries": 0, "applied": False, "solved": False, "turns": 0, "out": 0, "seconds": 0}
    with Tree(repo, commit, tests=False) as t:
        tests = [f for f in t.files if is_test(repo, f[1])]
        ask_now = prompt
        for _ in range(2):
            a = ask(ask_now)
            r["tries"] += 1
            r["turns"] = max(r["turns"], a["num_turns"]); r["out"] += a["usage"]["output_tokens"]; r["seconds"] += a["duration_seconds"]
            overlay(repo, commit, t.path, tests)  # the model edits a tree that already has the tests, as it was told
            err = apply(t.path, a["response"])
            if err is None:
                r["applied"] = True
                break
            r["error"] = err[-600:]
            ask_now = f"{prompt}\n# Your previous answer\n{a['response']}\n\n# It was rejected\n{err}\n\nReply with the complete corrected JSON array of edits."
        if r["applied"]:
            overlay(repo, commit, t.path, tests)
            got, log = run_tests(repo, t.path, t.tests)
            if not all(got.get(k) for k in v["fail_to_pass"] + v["pass_to_pass"]):
                again, log = run_tests(repo, t.path, t.tests)
                got = {k: got.get(k, False) or again.get(k, False) for k in got.keys() | again.keys()}
            f2p = [k for k in v["fail_to_pass"] if not got.get(k)]
            p2p = [k for k in v["pass_to_pass"] if not got.get(k)]
            r |= {"still_failing": len(f2p), "broken": len(p2p), "wanted": len(v["fail_to_pass"]), "solved": not f2p and not p2p}
            if not r["solved"]:
                r["log"] = log[-800:]
    return r

if __name__ == "__main__":
    CACHE.mkdir(parents=True, exist_ok=True)
    threads = int(sys.argv[1]) if len(sys.argv) > 1 else 4
    ctx = {}
    for f in (HERE / ("cache/six" if SIX else "cache")).glob("contexts-*.jsonl"):
        for l in open(f):
            x = json.loads(l); ctx[x["commit"]] = x
    todo = []
    for v in json.loads((HERE / ("data/solve6.json" if SIX else "data/solve.json")).read_text()):
        if v.get("why") or (sys.argv[2:] and not v["commit"].startswith(tuple(sys.argv[2:]))):
            continue
        v["diff"] = test_diff(v["repo"], v["commit"])
        if len(v["diff"]) <= 24000:
            todo += [(v, ctx[v["commit"]], a) for a in (("pull", "push") if SIX else ("pull", "push", "ranker"))]
    todo.sort(key=lambda j: j[2] == "ranker")  # the main comparison first
    if SIX:  # repositories take turns; both contexts of a commit together
        seen = {}
        turn = {}
        for v, _, a in todo:
            if v["commit"] not in turn:
                turn[v["commit"]] = seen[v["repo"]] = seen.get(v["repo"], -1) + 1
        todo.sort(key=lambda j: turn[j[0]["commit"]])
    print(len(todo) // 3, "commits", flush=True)
    def safe(j):
        done = HERE / f"cache/six/verdicts/{j[0]['commit']}-{j[2]}.json"
        if SIX and done.exists():
            return json.loads(done.read_text())
        try:
            r = one(j)
            if SIX:  # a pause must not mean testing everything again
                done.parent.mkdir(exist_ok=True)
                done.write_text(json.dumps(r))
            print(r["commit"][:9], r["arm"], "solved" if r["solved"] else "no", flush=True); return r
        except RuntimeError as e:
            return {"commit": j[0]["commit"], "arm": j[2], "missing": str(e)[:400]}
    with ThreadPoolExecutor(threads) as ex:
        rows = list(ex.map(safe, todo))
    miss = [r for r in rows if "missing" in r]
    if miss:
        print(len(miss), "missing; run again to resume.", next((m["missing"] for m in miss if m["missing"] != "stopped"), ""))
        sys.exit(3)
    if not sys.argv[2:]:
        out = HERE / ("results/solve6" if SIX else "results/solve"); out.mkdir(exist_ok=True)
        (out / "records.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows).replace(str(Path.home()) + "/", "~/"))
    else:
        for r in rows: print(json.dumps(r)[:1500])
