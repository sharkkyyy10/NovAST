#!/usr/bin/env python3
"""Tables and the go/stop test from results/*.jsonl. Standard library only."""
import json, random, sys
from collections import Counter, defaultdict
from pathlib import Path
HERE = Path(__file__).parent
rows = [json.loads(l) for f in sorted((HERE / "results" / (sys.argv[1] if len(sys.argv) > 1 else "pilot")).glob("*.jsonl")) for l in f.open()]
by = {(r["repo"], r["commit"], r["toc"], r["method"]): r for r in rows}
repos = sorted({r["repo"] for r in rows})
commits = {p: sorted({r["commit"] for r in rows if r["repo"] == p}) for p in repos}

def pooled(rs, a, b):
    d = sum(r[b] for r in rs); return sum(r[a] for r in rs) / d if d else float("nan")
def pick(toc, m, only=None): return [by[p, c, toc, m] for p in repos if only in (None, p) for c in commits[p]]

def boot(toc, a, b, num, den, only=None, n=10000):
    """Paired resampling of commits within each repository."""
    rng = random.Random(7); ps = [p for p in repos if only in (None, p)]
    data = [[(by[p, c, toc, a][num], by[p, c, toc, b][num], by[p, c, toc, a][den]) for c in commits[p]] for p in ps]
    out = []
    for _ in range(n):
        x = y = d = 0
        for g in data:
            for u, v, w in rng.choices(g, k=len(g)): x += u; y += v; d += w
        if d: out.append((x - y) / d)
    out.sort(); return out[int(.025 * len(out))], out[int(.975 * len(out))]

pc = lambda v: f"{100*v:5.1f}"
print("cases:", {p: len(commits[p]) for p in repos})
for toc in sorted({r['toc'] for r in rows}):
    ms = ["ideal", "model", "learned", "graph", "bm25", "random"] + (["model, wrong issue"] if toc == 1000 else [])
    ms += ["learned, same count", "graph, same count", "bm25, same count"]
    print(f"\n## contents {toc}: selection recall % (of needs listed and not in the base)")
    print(f"{'chooser':22} {'all':>6} {'strict':>6} " + " ".join(f"{p.split('/')[1]:>8}" for p in repos) + f" {'spent':>7}")
    for m in ms:
        rs = pick(toc, m)
        print(f"{m:22} {pc(pooled(rs,'hits','reachable')):>6} {pc(pooled(rs,'hits_strict','reachable_strict')):>6} " +
              " ".join(f"{pc(pooled(pick(toc,m,p),'hits','reachable')):>8}" for p in repos) + f" {sum(r['spent'] for r in rs)/len(rs):7.0f}")
    r0 = pick(toc, "model"); print("needs reachable:", sum(r["reachable"] for r in r0), "strict:", sum(r["reachable_strict"] for r in r0), "of all needs", sum(r["needs"] for r in r0))
    for b in ["learned", "bm25", "random"] + (["model, wrong issue"] if toc == 1000 else []):
        for lab, num, den in (("all", "hits", "reachable"), ("strict", "hits_strict", "reachable_strict")):
            d = pooled(pick(toc, "model"), num, den) - pooled(pick(toc, b), num, den); lo, hi = boot(toc, "model", b, num, den)
            print(f"  model − {b:18} {lab:6} {100*d:+5.1f} points [{100*lo:+.1f}, {100*hi:+.1f}]")
    print(f"\n## contents {toc}: total recall, edit-recall, tokens sent")
    for m in ["ideal", "model", "learned", "bm25", "push, packed", "push, window", "push, base + bm25", "push, base + random"]:
        rs = pick(toc, m)
        print(f"{m:22} {pc(pooled(rs,'covered','needs'))} {pc(pooled(rs,'edits_full','edits'))} {sum(r['tokens'] for r in rs)/len(rs):7.0f}")
    for lab, num, den in (("recall", "covered", "needs"), ("edit-recall", "edits_full", "edits")):
        for b in ("push, packed", "push, window"):
            lo, hi = boot(toc, "model", b, num, den); d = pooled(pick(toc, "model"), num, den) - pooled(pick(toc, b), num, den)
            print(f"  model − {b:13} {lab:11} {100*d:+5.1f} [{100*lo:+.1f}, {100*hi:+.1f}]")
    c = Counter()
    for r in r0:
        for k in ("served", "unlisted", "already", "over_cap", "unknown"): c[k] += r[k]
        c["asked for nothing useful"] += r["spent"] == 0; c["invalid"] += not r["valid"]; c["cut off"] += r["done"] != "stop"
    n = len(r0); print("model requests:", dict(c)); print(f"model input {sum(r['prompt_tokens'] for r in r0)/n:.0f}, output {sum(r['output_tokens'] for r in r0)/n:.0f} tokens, {sum(r['seconds'] for r in r0)/n:.1f} s per commit; largest prompt {max(r['prompt_tokens'] for r in r0)}")
same = sum(by[p,c,1000,"model"]["chosen"] == by[p,c,1000,"model, wrong issue"]["chosen"] for p in repos for c in commits[p])
print(f"\nidentical choice with the wrong issue: {same} of {sum(map(len, commits.values()))}")
lo, hi = boot(1000, "model", "learned", "hits", "reachable")
print("PILOT RULE:", "GO" if lo > 0 else "STOP", f"(interval {100*lo:+.1f} to {100*hi:+.1f} points)")
ls, hs = boot(1000, "model", "learned", "hits_strict", "reachable_strict")
print(f"STRICT, model − learned: interval {100*ls:+.1f} to {100*hs:+.1f} points")
