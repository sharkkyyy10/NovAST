"""Sixth run: take the first 10 usable commits of each of the 12 repositories. Writes data/solve6.json, data/six/*.tasks.json and data/six/commits.txt."""
import json
from pathlib import Path
from sandbox import HERE

REPOS = ["zhayujie__CowAgent", "ManimCommunity__manim", "soxoj__maigret", "psf__black", "python-poetry__poetry", "assafelovic__gpt-researcher",
         "caddyserver__caddy", "usememos__memos", "charmbracelet__bubbletea", "XTLS__Xray-core", "docker__compose", "binwiederhier__ntfy"]
if __name__ == "__main__":
    (HERE / "data/six").mkdir(exist_ok=True)
    out, commits = [], []
    for r in REPOS:
        rows = json.loads((HERE / f"cache/six/{r}.valid.json").read_text())
        keep = [i for i, x in enumerate(rows) if not x.get("why")][:10]
        assert len(keep) >= 8, (r, len(keep))
        out += rows[:keep[-1] + 1]  # with the ones passed over on the way, and why
        tasks = json.loads((HERE / f"data/extend/{r}.json").read_text())
        mine = [rows[i]["commit"] for i in keep]
        commits += mine
        (HERE / f"data/six/{r}.tasks.json").write_text(json.dumps({c: tasks[c] for c in mine}, indent=1, ensure_ascii=False) + "\n")
        print(r, len(keep), "of", keep[-1] + 1, tasks[mine[-1]]["date"], "to", tasks[mine[0]]["date"])
    (HERE / "data/solve6.json").write_text(json.dumps(out, indent=1).replace(str(Path.home()) + "/", "~/") + "\n")
    (HERE / "data/six/commits.txt").write_text("\n".join(commits) + "\n")
    print(len(commits), "commits")
