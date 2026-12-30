#!/bin/sh
# round2.sh <host:model> <results folder>. Safe to run again: replies are cached.
for r in scrapy__scrapy junegunn__fzf; do
  ./target/release/push-pull repos/$r data/$r.tasks.json results/$2/$r.jsonl data/commits.txt 520 "$1" 2> cache/$2-$r.log &
done
wait
