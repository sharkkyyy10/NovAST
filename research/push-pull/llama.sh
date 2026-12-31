#!/bin/sh
# The Llama part of the fifth run, once the Mistral part is done. Safe to run again: replies are cached.
while [ ! -f cache/devstral.done ]; do sleep 30; done
mkdir -p results/llama
./round2.sh ollama:llama3.1:8b llama
[ "$(wc -l < results/llama/scrapy__scrapy.jsonl)" -gt 900 ] && [ "$(wc -l < results/llama/junegunn__fzf.jsonl)" -gt 600 ] &&
  python3 round2.py llama > results/llama/summary.txt && echo done > cache/llama.done
