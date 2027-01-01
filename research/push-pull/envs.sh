#!/bin/sh
# One Python environment per repository of the sixth run, from its newest revision and its own test requirements. envs.sh <repo>...
E=$HOME/.cache/novast-bench
one() {
  r=$1; shift
  t=$(mktemp -d); git -C repos/$r archive HEAD | tar -x -C "$t"
  uv venv -q --allow-existing --python 3.12 $E/$r
  export CPATH=$($E/$r/bin/python -c 'import sysconfig; print(sysconfig.get_path("include"))')
  export SETUPTOOLS_SCM_PRETEND_VERSION=99.0 UV_LINK_MODE=copy VIRTUAL_ENV=$E/$r
  ( cd "$t" && uv pip install -q --python $E/$r/bin/python pytest pytest-timeout pytest-xdist pytest-rerunfailures "$@" ) > cache/six/env-$r.log 2>&1 && echo "$r ok" || { echo "$r FAILED"; tail -12 cache/six/env-$r.log; }
  rm -rf "$t"
}
for r in "$@"; do
  case $r in
    zhayujie__CowAgent) one $r -r requirements.txt pytest-asyncio ;;
    ManimCommunity__manim) one $r . pytest-cov psutil requests matplotlib 'typst>=0.14' pydub ;;
    soxoj__maigret) one $r . pytest-asyncio pytest-cov pytest-httpserver 'reportlab<6' xhtml2pdf arabic-reshaper 'python-bidi<0.7' pypdf2 stem cloudscraper future future-annotations mock requests-toolbelt requests-futures async-timeout torrequest ;;
    psf__black) one $r '.[d]' pytest-cov coverage 'pytest<9' ;;
    python-poetry__poetry) one $r . 'dulwich>=1.2.1' 'responses>=0.25.8' jaraco-classes 'pytest>=9.0' pytest-cov pytest-mock pytest-randomly psutil coverage tomlkit tomli ;;
    assafelovic__gpt-researcher) one $r '.[test]' md2pdf markdown2 docopt pymupdf ;;
    locustio__locust) one $r . 'cryptography<51' 'pyquery<3' 'retry<1' ;;
  esac &
done
wait
