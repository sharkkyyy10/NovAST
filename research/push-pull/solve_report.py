"""Tables for the fourth run. Standard library only."""
import json, random
from collections import Counter
from math import comb
from pathlib import Path
rows = [json.loads(l) for l in open(Path(__file__).parent / "results/solve/records.jsonl")]
by = {(r["commit"], r["arm"]): r for r in rows}
repo = {r["commit"]: r["repo"] for r in rows}
ALL = sorted(repo)
ARMS = ("pull", "push", "ranker")

def diff(cs, a, b, key="solved", n=10000):
    rng = random.Random(7)
    groups = [[by[c, a][key] - by[c, b][key] for c in cs if repo[c] == p] for p in sorted({repo[c] for c in cs})]
    out = sorted(100 * sum(sum(rng.choices(g, k=len(g))) for g in groups) / len(cs) for _ in range(n))
    return 100 * sum(map(sum, groups)) / len(cs), out[int(.025 * n)], out[int(.975 * n)]

def mcnemar(cs, a, b):
    x = sum(by[c, a]["solved"] and not by[c, b]["solved"] for c in cs)
    y = sum(by[c, b]["solved"] and not by[c, a]["solved"] for c in cs)
    n = x + y
    return x, y, min(1.0, 2 * sum(comb(n, i) for i in range(min(x, y) + 1)) / 2 ** n) if n else 1.0

print("commits", len(ALL), dict(Counter(repo.values())), "multi-turn replies", sum(r["turns"] > r["tries"] and r["turns"] != 1 for r in rows))
print("%-8s %7s %8s %8s %8s %9s %8s %8s %8s" % ("", "solved", "scrapy", "fzf", "applied", "first try", "context", "output", "seconds"))
for a in ARMS:
    R = [by[c, a] for c in ALL]
    f = lambda k, rs=R: 100 * sum(r[k] for r in rs) / max(1, len(rs))
    s = [f("solved", [r for r in R if p in r["repo"]]) for p in ("scrapy", "fzf")]
    print("%-8s %6.1f%% %7.1f%% %7.1f%% %7.1f%% %8.1f%% %8.0f %8.0f %8.1f" % (a, f("solved"), *s, f("applied"), 100 * sum(r["applied"] and r["tries"] == 1 for r in R) / len(R),
          f("tokens") / 100, f("out") / 100, f("seconds") / 100))
for a, b in (("pull", "push"), ("pull", "ranker"), ("ranker", "push")):
    for name, cs in (("all", ALL), ("scrapy", [c for c in ALL if "scrapy" in repo[c]]), ("fzf", [c for c in ALL if "fzf" in repo[c]])):
        if cs:
            print("%-6s − %-6s %-7s %+5.1f [%+.1f, %+.1f]   only %s %d, only %s %d, p = %.3f" % (a, b, name, *diff(cs, a, b), a, (m := mcnemar(cs, a, b))[0], b, m[1], m[2]))
print("solved by every context", sum(all(by[c, a]["solved"] for a in ARMS) for c in ALL), " by none", sum(not any(by[c, a]["solved"] for a in ARMS) for c in ALL))
print("why not:", {a: dict(Counter("solved" if (r := by[c, a])["solved"] else "edits rejected" if not r["applied"] else "tests still fail" if r["still_failing"] else "broke a test" for c in ALL)) for a in ARMS})
lo, hi = diff(ALL, "pull", "push")[1:]
print("\nREADING:", "pull gives more working changes" if lo > 0 else "push gives more working changes" if hi < 0 else "no difference shown")
