#!/usr/bin/env python3
"""Pick repositories by the written rule, clone them, and link commits to issues."""
import json, re, subprocess, sys
from pathlib import Path
HERE = Path(__file__).parent
SINCE = "2025-01-01"
EXT = {"Python": (".py",), "Go": (".go",)}
LIC = {"MIT", "Apache-2.0", "BSD-3-Clause", "BSD-2-Clause", "ISC", "MPL-2.0"}
# Judged by hand from name and description; everything else is mechanical.
NOT_A_TOOL = re.compile(r"awesome|public-apis|free-programming|algorithms|hellogithub|curated|collection of|tutorial|course|learn|interview|examples|from scratch|payloads|roadmap|cookbook", re.I)
SKIP = re.compile(r"^(chore\(deps|build\(deps|bump |deps|style\b|format|fmt|lint|release|prepare release|version )", re.I)
FIX = re.compile(r"\b(?:fix(?:es|ed)?|close[sd]?|resolve[sd]?):?\s+(?:https://github\.com/[\w.-]+/[\w.-]+/issues/|#)(\d+)", re.I)

def run(*a, **k): return subprocess.run(a, capture_output=True, text=True, check=True, **k).stdout

def candidates(lang):
    q = f"language:{lang} stars:>10000 archived:false size:2000..60000 pushed:>2026-11-01 created:<2024-01-01"
    d = json.loads(run("gh", "api", "-X", "GET", "search/repositories", "-f", f"q={q}", "-f", "sort=stars", "-f", "per_page=50"))
    for r in d["items"]:
        text = f"{r['full_name']} {r['description'] or ''}"
        why = None
        if (r["license"] or {}).get("spdx_id") not in LIC: why = "licence"
        elif not r["has_issues"]: why = "no issues"
        elif NOT_A_TOOL.search(text): why = "not a tool"
        yield r["full_name"], r["stargazers_count"], why

def commits(path, lang):
    log = run("git", "-C", str(path), "log", "--no-merges", f"--since={SINCE}", "--name-only", "--format=%x1e%H%x1f%cs%x1f%s%x1f%b%x1f")
    for c in log.split("\x1e")[1:]:
        h, date, subj, body, files = c.split("\x1f", 4)
        code = [f for f in files.split("\n") if f.endswith(EXT[lang])]
        if 1 <= len(code) <= 12 and not SKIP.search(subj): yield h, date, subj, body

def link(repo, cs):
    owner, name = repo.split("/"); out = {}
    for i in range(0, len(cs), 25):
        parts = []
        for k, (h, _, s, b) in enumerate(cs[i:i+25]):
            parts.append(f'c{k}: object(oid:"{h}"){{... on Commit{{associatedPullRequests(first:1){{nodes{{closingIssuesReferences(first:1){{nodes{{number title body}}}}}}}}}}}}')
            m = FIX.search(s + "\n" + b)
            if m: parts.append(f'i{k}: issueOrPullRequest(number:{m[1]}){{__typename ... on Issue{{number title body}}}}')
        p = subprocess.run(["gh", "api", "graphql", "-f", f'query={{repository(owner:"{owner}",name:"{name}"){{{" ".join(parts)}}}}}'], capture_output=True, text=True)
        d = (json.loads(p.stdout or "{}").get("data") or {}).get("repository") or {}
        for k, (h, date, s, _) in enumerate(cs[i:i+25]):
            prs = ((d.get(f"c{k}") or {}).get("associatedPullRequests") or {}).get("nodes") or []
            iss = (prs[0]["closingIssuesReferences"]["nodes"] if prs else []) or []
            one = iss[0] if iss else d.get(f"i{k}")
            if one and one.get("title"):
                out[h] = dict(date=date, subject=s, issue=one["number"], title=one["title"], body=(one["body"] or "")[:3000])
    return out

chosen = []
log = []
for lang in ("Python", "Go"):
    for repo, stars, why in candidates(lang):
        if why: log.append(f"{lang}\t{repo}\t{stars}\tskipped: {why}"); continue
        path = HERE / "repos" / repo.replace("/", "__")
        if not path.exists():
            path.parent.mkdir(exist_ok=True)
            subprocess.run(["git", "clone", "-q", f"https://github.com/{repo}.git", str(path)], check=True)
        cs = list(commits(path, lang))[:900]
        tasks = link(repo, cs) if len(cs) >= 60 else {}
        ok = len(tasks) >= 60
        log.append(f"{lang}\t{repo}\t{stars}\t{len(cs)} code commits, {len(tasks)} linked to an issue: {'TAKEN' if ok else 'too few'}")
        print(log[-1], flush=True)
        if ok:
            f = HERE / "data" / f"{path.name}.tasks.json"
            f.write_text(json.dumps(tasks, indent=1, ensure_ascii=False)); chosen.append(path.name); break
(HERE / "data" / "selection.tsv").write_text("\n".join(log) + "\n")
