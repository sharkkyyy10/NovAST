#!/usr/bin/env python3
"""Sixth run: go on down the two star lists of prepare.py and count what each repository offers. Writes data/extend.tsv and data/extend/*.json.

Counted: commits of April 2026 or later (after the writer's published knowledge cutoff) that pass the rules of prepare.py, are linked to an
issue, and change both source and test files. No model, no test run."""
import json, re, subprocess, sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
src = (Path(__file__).parent / "prepare.py").read_text().split("chosen = []")[0]  # its functions, without its run
exec(compile(src, "prepare.py", "exec"))
SINCE = "2026-04-01"
SEEN = {"scrapy/scrapy", "junegunn/fzf", "sherlock-project/sherlock", "abi/screenshot-to-code", "hiyouga/LlamaFactory", "fatedier/frp", "gin-gonic/gin"}

def is_test(p):
    return p.endswith("_test.go") if p.endswith(".go") else bool(re.search(r"(^|/)(tests?|testing)/", p) or re.search(r"(^|/)(test_[^/]*|[^/]*_test|conftest)\.py$", p))

def is_source(p):
    return p.endswith((".py", ".go")) and not is_test(p) and not re.search(r"(^|/)(docs?|examples?|scripts|benchmarks?)/", p)

def both(path, commit):
    fs = run("git", "-C", str(path), "diff", "--no-renames", "--name-only", "--diff-filter=d", commit + "^", commit).split("\n")
    return any(map(is_source, fs)) and any(is_test(f) and f.endswith((".py", ".go")) for f in fs)

def one(a):
    lang, repo, stars, why = a
    if repo in SEEN: return f"{lang}\t{repo}\t{stars}\tseen before"
    if why: return f"{lang}\t{repo}\t{stars}\tskipped: {why}"
    path = HERE / "repos" / repo.replace("/", "__")
    try:
        if not path.exists():
            subprocess.run(["timeout", "400", "git", "clone", "-q", f"https://github.com/{repo}.git", str(path)], check=True, capture_output=True)
        cs = list(commits(path, lang))
        tasks = link(repo, cs)
        good = {h: t for h, t in tasks.items() if both(path, h)}
    except Exception as e:
        return f"{lang}\t{repo}\t{stars}\terror: {type(e).__name__}"
    (HERE / "data/extend" / f"{path.name}.json").write_text(json.dumps(good, indent=1, ensure_ascii=False))
    r = f"{lang}\t{repo}\t{stars}\t{len(cs)} code commits, {len(tasks)} linked to an issue, {len(good)} of them with source and tests"
    print(r, flush=True)
    return r

if __name__ == "__main__":
    (HERE / "data/extend").mkdir(exist_ok=True)
    todo = [(l, *c) for l in ("Python", "Go") for c in candidates(l)]
    with ThreadPoolExecutor(6) as ex:
        rows = list(ex.map(one, todo))
    (HERE / "data/extend.tsv").write_text("\n".join(rows) + "\n")
    print("done")
