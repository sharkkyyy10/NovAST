#!/bin/sh
# The Mistral half of the fifth run. Safe to run again: replies are cached.
./round2.sh ollama:devstral-small-2:24b devstral
[ "$(wc -l < results/devstral/scrapy__scrapy.jsonl)" -gt 900 ] && [ "$(wc -l < results/devstral/junegunn__fzf.jsonl)" -gt 600 ] &&
  python3 round2.py devstral > results/devstral/summary.txt && echo done > cache/devstral.done
