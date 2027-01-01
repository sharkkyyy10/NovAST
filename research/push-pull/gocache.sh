#!/bin/sh
# Build once, outside the sandbox, the libraries behind the tests of each candidate's newest commit. gocache.sh <repo>...
E=$HOME/.cache/novast-bench; export GOMODCACHE=$E/gomod GOCACHE=$E/gocache GOTOOLCHAIN=local GOFLAGS=-mod=mod GOPROXY=off PATH=$E/go/bin:$PATH
for r in "$@"; do
  t=$(mktemp -d); c=$(python3 -c "import json;print(json.load(open('cache/six/$r.reach.json'))[0]['commit'])"); git -C repos/$r archive $c | tar -x -C "$t"
  [ $r = binwiederhier__ntfy ] && mkdir -p $t/server/docs $t/server/site && touch $t/server/docs/index.html $t/server/site/app.html
  python3 -B -c "
import json
from sandbox import *
s=set()
for x in json.load(open('cache/six/$r.reach.json'))[:45]:
    s|={'./'+str(Path(p).parent) for st,p in changed('$r',x['commit']) if st!='D' and is_test('$r',p) and p.endswith('_test.go')}
print('\n'.join(p for p in sorted(s) if (Path('$t')/p).is_dir()))" > cache/six/$r.pkgs
  (cd "$t"; nice go test -vet=off -p 6 -run '^$' $(cat "$OLDPWD/cache/six/$r.pkgs") 2>&1 | grep -vE "^(ok|\?|testing:)" | tail -3); echo "$r $(wc -l < cache/six/$r.pkgs) packages built"; rm -rf "$t"
done
