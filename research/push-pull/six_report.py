#!/usr/bin/env python3
"""Tables for the sixth run. Refuses to compare until every run is in. six_report.py [records.jsonl]. Standard library only."""
import json, random, re, sys
from collections import Counter
from math import comb
from pathlib import Path
HERE = Path(__file__).parent
N = 10000
load = lambda f: [json.loads(l) for l in open(f)]
new = load(sys.argv[1] if len(sys.argv) > 1 else HERE / "results/solve6/records.jsonl")
plan = [v for v in json.loads((HERE / "data/solve6.json").read_text()) if not v.get("why")]
want = {(v["commit"], a) for v in plan for a in ("pull", "push")}
by = {(r["commit"], r["arm"]): r for r in new}
if set(by) != want or len(new) != len(want) or any("missing" in r for r in new):
    sys.exit(f"incomplete: {len(set(by) & want)} of {len(want)} changes; nothing compared")
old = [r for r in load(HERE / "results/solve/records.jsonl") if r["arm"] != "ranker"]
by |= {(r["commit"], r["arm"]): r for r in old}
repo = {c: r["repo"] for (c, _), r in by.items()}
NEW = sorted({r["commit"] for r in new}); OLD = sorted({r["commit"] for r in old}); ALL = sorted(NEW + OLD)
assert not set(NEW) & set(OLD)

def interval(groups, whole=False):
    """Groups of (gain, weight) per repository -> percent and 95% interval; resamples commits within repository, or whole repositories."""
    rng = random.Random(7)
    pct = lambda xs: 100 * sum(x for x, _ in xs) / d if (d := sum(w for _, w in xs)) else None
    out = []
    for _ in range(N):
        gs = rng.choices(groups, k=len(groups)) if whole else [rng.choices(g, k=len(g)) for g in groups]
        if (p := pct([u for g in gs for u in g])) is not None:
            out.append(p)
    out.sort()
    return pct([u for g in groups for u in g]), out[int(.025 * len(out))], out[int(.975 * len(out))]

def solved(cs, whole=False):
    return interval([[(by[c, "pull"]["solved"] - by[c, "push"]["solved"], 1) for c in cs if repo[c] == p] for p in sorted({repo[c] for c in cs})], whole)

def mcnemar(cs):
    x = sum(by[c, "pull"]["solved"] and not by[c, "push"]["solved"] for c in cs)
    y = sum(by[c, "push"]["solved"] and not by[c, "pull"]["solved"] for c in cs)
    n = x + y
    return x, y, min(1.0, 2 * sum(comb(n, i) for i in range(min(x, y) + 1)) / 2 ** n) if n else 1.0

print("new commits", len(NEW), "in", len({repo[c] for c in NEW}), "repositories; replies with more than one turn:", sum(r["turns"] != 1 for r in new))
odd = [(r["commit"][:9], r["arm"]) for r in new if re.search(r"INTERNALERROR|[Oo]ut of memory|signal: killed|MemoryError|No module named|cannot find module", r.get("log", ""))]
print("failed runs whose log needs reading (tool fault or memory limit?):", odd or "none")
print("\n%-5s %7s %8s %9s %8s %8s %8s" % ("", "solved", "applied", "1st try", "context", "output", "seconds"))
for a in ("pull", "push"):
    R = [by[c, a] for c in NEW]; f = lambda k: sum(r[k] for r in R) / len(R)
    print("%-5s %6.1f%% %7.1f%% %8.1f%% %8.0f %8.0f %8.1f   %d solved" % (a, 100 * f("solved"), 100 * f("applied"), 100 * sum(r["applied"] and r["tries"] == 1 for r in R) / len(R),
          f("tokens"), f("out"), f("seconds"), sum(r["solved"] for r in R)))
print("why not:", {a: dict(Counter("solved" if (r := by[c, a])["solved"] else "edits rejected" if not r["applied"] else "tests still fail" if r["still_failing"] else "broke a test" for c in NEW)) for a in ("pull", "push")})
print("both solved", sum(by[c, "pull"]["solved"] and by[c, "push"]["solved"] for c in NEW), " neither", sum(not by[c, "pull"]["solved"] and not by[c, "push"]["solved"] for c in NEW))
py = {"zhayujie__CowAgent", "ManimCommunity__manim", "soxoj__maigret", "psf__black", "python-poetry__poetry", "assafelovic__gpt-researcher"}
print("\nsolved, pull − push, in points")
for name, cs, whole in (("PRIMARY: new commits", NEW, False), ("new, whole repositories", NEW, True), ("new, Python", [c for c in NEW if repo[c] in py], False), ("new, Go", [c for c in NEW if repo[c] not in py], False),
                        ("fourth run (check: −6.0)", OLD, False), ("pooled, not independent", ALL, False), ("pooled, whole repos", ALL, True)):
    print("%-25s n=%3d  %+5.1f [%+.1f, %+.1f]   only pull %d, only push %d, p = %.3f" % (name, len(cs), *solved(cs, whole), *mcnemar(cs)))

sel = {(r["commit"], r["method"]): r for f in sorted((HERE / "results/six").glob("*.jsonl")) for r in load(f)}
assert all((c, "model") in sel for c in NEW)
def choice(cs, b, whole=False):
    return interval([[(sel[c, "model"]["hits"] - sel[c, b]["hits"], sel[c, "model"]["reachable"]) for c in cs if repo[c] == p] for p in sorted({repo[c] for c in cs})], whole)
rate = lambda cs, m: 100 * sum(sel[c, m]["hits"] for c in cs) / sum(sel[c, m]["reachable"] for c in cs)
print("\n%-30s %5s %5s  %6s %6s" % ("repository", "pull", "push", "model", "ranker"))
for p in sorted({repo[c] for c in NEW}):
    cs = [c for c in NEW if repo[c] == p]
    print("%-30s %5d %5d  %5.1f%% %5.1f%%" % (p, *(sum(by[c, a]["solved"] for c in cs) for a in ("pull", "push")), rate(cs, "model"), rate(cs, "learned")))
print("\nchoice: " + ", ".join("%s %.1f%%" % (m, rate(NEW, m)) for m in ("ideal", "model", "learned", "graph", "bm25", "random")))
for b in ("learned", "random"):
    print("model − %-8s %+5.1f [%+.1f, %+.1f]   whole repositories [%+.1f, %+.1f]" % (b, *choice(NEW, b), *choice(NEW, b, True)[1:]))
print("replies with more than one turn or not valid:", sum(sel[c, "model"]["turns"] != 1 or not sel[c, "model"]["valid"] for c in NEW), " output tokens %.0f" % (sum(sel[c, "model"]["output_tokens"] for c in NEW) / len(NEW)))
_, lo, hi = solved(NEW)
print("\nREADING:", "pull gives more working changes" if lo > 0 else "push gives more working changes" if hi < 0 else "no difference shown")
