#!/bin/sh
# The sixth run: choices, contexts, written changes, tables. Safe to run again: every reply is cached, and it waits for the quota by itself.
ok() { python3 -B -c 'import solve,sys; sys.exit(not solve.quota_left())'; }
mkdir -p results/six results/solve6
for r in $(python3 -B -c 'import choose6; print(*choose6.REPOS)'); do
  n=$(python3 -c "import json;print(len(json.load(open('data/six/$r.tasks.json'))))")
  until [ "$(grep -c '"method":"model"' results/six/$r.jsonl 2> /dev/null)" = "$n" ]; do
    ok && ./target/release/push-pull repos/$r data/six/$r.tasks.json results/six/$r.jsonl data/six/commits.txt 520 agy:gemini-helium-high plain 2> cache/six/choose-$r.log && continue
    echo "$(date '+%F %T') choices of $r incomplete, waiting 20 min"; sleep 1200
  done
  [ -s cache/six/contexts-$r.jsonl ] || ./target/release/push-pull repos/$r data/six/$r.tasks.json cache/six/contexts-$r.jsonl data/six/commits.txt 520 solve:results/six/$r.jsonl 2>> cache/six/choose-$r.log
  echo "$(date '+%F %T') $r: $n choices"
done
until ok && SIX=1 python3 -B solve.py 6 > cache/six/solve.out 2>&1; do echo "$(date '+%F %T') changes incomplete, waiting 20 min"; sleep 1200; done
echo done > cache/six/all.done; echo "$(date '+%F %T') finished"
