"""Sixth run: up to 10 commits per repository that pass every check, newest first. validate6.py <repo>... Writes cache/six/<repo>.valid.json."""
import json, sys, time
from concurrent.futures import ThreadPoolExecutor
import solve
from validate import one
from sandbox import *

WANT, LIMIT, AT_ONCE = 10, 24000, 3

def check(a):
    repo, x = a
    n = len(solve.test_diff(repo, x["commit"]))
    if n > LIMIT:
        return {"repo": repo, "commit": x["commit"], "why": f"test diff of {n} characters"}
    return one((repo, x["commit"]))

def run(repo):
    out = HERE / f"cache/six/{repo}.valid.json"
    rows, t0 = json.loads(out.read_text()) if out.exists() else [], time.time()
    todo = json.loads((HERE / f"cache/six/{repo}.reach.json").read_text())
    good = lambda: sum(not r.get("why") for r in rows)
    with ThreadPoolExecutor(AT_ONCE) as ex:
        while len(rows) < len(todo) and good() < WANT:
            rows += ex.map(check, [(repo, x) for x in todo[len(rows):len(rows) + AT_ONCE]])
            out.write_text(json.dumps(rows, indent=1))
    odd = [r["commit"][:9] for r in rows if r.get("why") and ("INTERNALERROR" in r.get("log", "") or "ModuleNotFoundError" in r.get("log", "") or "module lookup disabled" in r.get("log", ""))]
    print(f"{repo}: {good()} usable of {len(rows)} tried, {len(todo)} available, {time.time() - t0:.0f}s" + (f"; TOOL OR SETUP FAULT in {len(odd)}: {odd[:5]}" if odd else ""), flush=True)

if __name__ == "__main__":
    with ThreadPoolExecutor(3) as ex:
        list(ex.map(run, sys.argv[1:]))
