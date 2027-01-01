"""Which commits have tests that fail before the change and pass after it? Writes data/solve.json."""
import json, sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from sandbox import *

def one(a):
    repo, commit = a
    files = changed(repo, commit)
    r = {"repo": repo, "commit": commit}
    if not any(is_source(repo, p) for _, p in files) or not any(is_test(repo, p) and st != "D" for st, p in files):
        return {**r, "why": "no source or no test in the commit"}
    try:
        with Tree(repo, commit) as t:
            before, log0 = run_tests(repo, t.path, t.tests)
            before2, _ = run_tests(repo, t.path, t.tests)
            overlay(repo, commit, t.path, [f for f in t.files if not is_test(repo, f[1])])
            runs = [run_tests(repo, t.path, t.tests) for _ in range(2)]
    except Exception as e:
        return {**r, "why": f"{type(e).__name__}: {e}"[:300]}
    after = {k for k, v in runs[0][0].items() if v and runs[1][0].get(k)}
    ever = {k for b in (before, before2) for k, v in b.items() if v}
    always = {k for k, v in before.items() if v and before2.get(k)}
    r |= {"fail_to_pass": sorted(after - ever), "pass_to_pass": sorted(after & always), "before": len(before), "after": len(runs[0][0])}
    if not r["fail_to_pass"]:
        r["why"] = "no test goes from fail to pass"; r["log"] = runs[0][1][-600:]
    return r

if __name__ == "__main__":
    jobs = []
    for repo in ("scrapy__scrapy", "junegunn__fzf"):
        for l in open(f"results/gemini/{repo}.jsonl"):
            x = json.loads(l)
            if x["method"] == "model":
                jobs.append((repo, x["commit"]))
    if len(sys.argv) > 1:
        jobs = [j for j in jobs if j[1].startswith(tuple(sys.argv[1:]))]
    with ThreadPoolExecutor(5) as ex:
        rows = list(ex.map(one, jobs))
    out = "data/solve.json" if len(sys.argv) == 1 else "/dev/stdout"
    Path(out).write_text(json.dumps(rows, indent=1))
    good = [r for r in rows if not r.get("why")]
    print({k: sum(r["repo"] == k for r in good) for k in ("scrapy__scrapy", "junegunn__fzf")}, "of", len(rows), file=sys.stderr)
