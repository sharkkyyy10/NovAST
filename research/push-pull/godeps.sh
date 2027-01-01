#!/bin/sh
# Download the modules every candidate commit needs, before and after it, so the tests can run offline. godeps.sh <repo>...
E=$HOME/.cache/novast-bench; export GOMODCACHE=$E/gomod GOTOOLCHAIN=local GOFLAGS=-mod=mod PATH=$E/go/bin:$PATH
for r in "$@"; do (
  t=$(mktemp -d); n=0; bad=0
  python3 -c "
import json,subprocess,sys
r=sys.argv[1]; seen=set()
for x in json.load(open(f'cache/six/{r}.reach.json'))[:45]:
    for c in (x['commit']+'^',x['commit']):
        h=subprocess.run(['git','-C',f'repos/{r}','rev-parse',c+':go.sum'],capture_output=True,text=True).stdout.strip()
        if h and h not in seen: seen.add(h); print(c)" $r > cache/six/$r.sums
  while read -r c; do
    git -C repos/$r show "$c:go.mod" > "$t/go.mod"; git -C repos/$r show "$c:go.sum" > "$t/go.sum"
    (cd "$t" && timeout 300 go mod download) >> cache/six/godeps-$r.log 2>&1 || bad=$((bad+1)); n=$((n+1))
  done < cache/six/$r.sums
  rm -rf "$t"; echo "$r: $n module sets, $bad failed" ) &
done; wait
