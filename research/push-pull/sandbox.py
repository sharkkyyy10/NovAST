"""Run a repository's tests on a tree, offline and unable to write anywhere else."""
import json, os, re, shutil, subprocess, tempfile, xml.etree.ElementTree as ET
from pathlib import Path

ENV = Path.home() / ".cache/novast-bench"
HERE = Path(__file__).resolve().parent
WORK = ENV / "work"

def git(repo, *a):
    return subprocess.run(["git", "-C", str(HERE / "repos" / repo), *a], capture_output=True, check=True).stdout

def export(repo, commit, into, paths=()):
    into.mkdir(parents=True, exist_ok=True)
    subprocess.run(["tar", "-x", "-C", str(into)], input=git(repo, "archive", commit, *paths), check=True)

def changed(repo, commit):
    """(status, path) for every file of the commit; renames are a delete and an add."""
    out = git(repo, "diff", "--no-renames", "--name-status", "-z", commit + "^", commit).decode().split("\0")
    return list(zip(out[0::2], out[1::2]))

def is_test(repo, path):
    return path.startswith("tests/") if repo.startswith("scrapy") else path.endswith("_test.go")

def is_source(repo, path):
    return path.endswith(".py") and path.startswith("scrapy/") if repo.startswith("scrapy") else path.endswith(".go") and not path.endswith("_test.go")

def overlay(repo, commit, tree, files):
    for st, p in files:
        if st == "D":
            (tree / p).unlink(missing_ok=True)
    keep = [p for st, p in files if st != "D"]
    if keep:
        export(repo, commit, tree, keep)

def box(tree, cmd, env, seconds, extra=(), more=()):
    """No network but loopback, home hidden, only the tree and a private /tmp writable."""
    b = ["bwrap", "--die-with-parent", "--unshare-all", "--new-session", "--clearenv", "--ro-bind", "/usr", "/usr", "--ro-bind", "/etc", "/etc",
         "--symlink", "usr/bin", "/bin", "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64", "--symlink", "usr/sbin", "/sbin",
         "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--tmpfs", "/home", "--dir", "/home/u"]
    for p in extra:
        b += ["--ro-bind", str(p), str(p)]
    b += [*more, "--bind", str(tree), "/home/u/src", "--chdir", "/home/u/src"]
    for k, v in env.items():
        b += ["--setenv", k, v]
    try:
        p = subprocess.run(["timeout", "-k", "5", str(seconds), *b, "--", *cmd], capture_output=True, stdin=subprocess.DEVNULL, timeout=seconds + 30)
        return p.returncode, p.stdout.decode(errors="replace"), p.stderr.decode(errors="replace")
    except subprocess.TimeoutExpired:
        return 124, "", "timeout"

def run_tests(repo, tree, tests, seconds=600):
    """{test id: passed} for the given test files."""
    tests = [t for t in tests if (tree / t).exists()]
    if repo.startswith("scrapy"):
        files = [t for t in tests if re.search(r"(^|/)test_[^/]*\.py$", t)]
        if not files:
            return {}, "no test files"
        py = ENV / "scrapy"
        code, out, err = box(tree, [str(py / "bin/python"), "-m", "pytest", "-q", "-p", "no:cacheprovider", "--timeout=25", "-n", "4", "--continue-on-collection-errors",
                                    "--junitxml=/home/u/src/.junit.xml", *files],
                             {"HOME": "/home/u", "PATH": f"{py}/bin:/usr/bin:/bin", "PYTHONPATH": "/home/u/src", "LANG": "C.UTF-8", "PYTHONHASHSEED": "0"}, seconds,
                             [py, Path.home() / ".local/share/uv/python"])
        got = {}
        x = tree / ".junit.xml"
        if x.exists():
            for c in ET.parse(x).getroot().iter("testcase"):
                if c.find("skipped") is None:
                    ok = c.find("failure") is None and c.find("error") is None
                    k = f"{c.get('classname')}::{c.get('name')}"
                    got[k] = got.get(k, True) and ok
            x.unlink()
        return got, (out + err)[-3000:]
    pk = sorted({"./" + str(Path(t).parent) for t in tests})
    if not pk:
        return {}, "no test files"
    code, out, err = box(tree, [str(ENV / "go/bin/go"), "test", "-json", "-vet=off", "-count=1", *pk],
                         {"HOME": "/home/u", "PATH": f"{ENV}/go/bin:/usr/bin:/bin", "GOPATH": "/tmp/gopath", "GOMODCACHE": str(ENV / "gomod"), "GOCACHE": "/tmp/gocache",
                          "GOFLAGS": "-mod=mod", "GOPROXY": "off", "GOTOOLCHAIN": "local", "TERM": "xterm"}, seconds, [ENV / "go", ENV / "gomod"],
                         # Prebuilt libraries underneath; anything a run adds is thrown away with it.
                         ["--dir", "/tmp/gocache", "--overlay-src", str(ENV / "gocache"), "--tmp-overlay", "/tmp/gocache"])
    got = {}
    for l in out.splitlines():
        try:
            e = json.loads(l)
        except ValueError:
            continue
        if e.get("Test") and e["Action"] in ("pass", "fail"):
            got[f"{e['Package']}::{e['Test']}"] = e["Action"] == "pass"
    return got, (out + err)[-3000:]

class Tree:
    """The state before the commit, plus the commit's tests."""
    def __init__(self, repo, commit, tests=True):
        self.repo, self.commit = repo, commit
        WORK.mkdir(parents=True, exist_ok=True)
        self.path = Path(tempfile.mkdtemp(prefix=commit[:9] + "-", dir=WORK))
        export(repo, commit + "^", self.path)
        self.files = changed(repo, commit)
        self.tests = [p for st, p in self.files if is_test(repo, p) and st != "D"]
        if tests:
            overlay(repo, commit, self.path, [f for f in self.files if is_test(repo, f[1])])
    def __enter__(self):
        return self
    def __exit__(self, *a):
        shutil.rmtree(self.path, ignore_errors=True)
