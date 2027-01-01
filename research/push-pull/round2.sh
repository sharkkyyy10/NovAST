#!/bin/sh
# round2.sh <host:model> <results folder>. Safe to run again: replies are cached.
# With agy it stops, to be run again later, when the account's reserve is reached (see quota_left in solve.py).
pids=
alive() { for p in $pids; do kill -0 "$p" 2> /dev/null && return 0; done; return 1; }
for r in scrapy__scrapy junegunn__fzf; do
  ./target/release/push-pull repos/$r data/$r.tasks.json results/$2/$r.jsonl data/commits.txt 520 "$1" 2> cache/$2-$r.log &
  pids="$pids $!"
done
case "$1" in agy:*)
  while alive; do
    python3 -c 'import solve,sys; sys.exit(not solve.quota_left())' || { echo "quota reserve reached"; kill $pids 2> /dev/null; wait; exit 3; }
    sleep 45
  done ;;
esac
wait
