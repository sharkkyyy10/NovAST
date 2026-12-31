#!/bin/sh
# What is left of the fourth and fifth runs, one agy job at a time. Safe to run again: every reply is cached.
agy_run() { # retry after the quota window; anything still missing is asked again
  for try in $(seq 100); do
    python3 -c 'import solve,sys; sys.exit(not solve.quota_left())' && "$@" && return 0
    echo "$(date '+%F %T') incomplete, waiting 30 min"; sleep 1800
  done; return 1
}
while pgrep -f 'python3 solve.py' > /dev/null; do sleep 15; done
agy_run python3 solve.py 6 > cache/solve.out 2>&1 && python3 solve_report.py > results/solve/summary.txt && echo done > cache/solve.done
hydrogen() { ./round2.sh agy:gemini-4-hydrogen-high hydrogen; [ "$(wc -l < results/hydrogen/scrapy__scrapy.jsonl)" -gt 900 ] && [ "$(wc -l < results/hydrogen/junegunn__fzf.jsonl)" -gt 600 ]; }
agy_run hydrogen && python3 round2.py hydrogen > results/hydrogen/summary.txt && echo done > cache/hydrogen.done
while [ ! -f cache/devstral.done ]; do sleep 30; pgrep -f 'round2.sh ollama:devstral' > /dev/null || [ -f cache/devstral.done ] || { ./round2.sh ollama:devstral-small-2:24b devstral; python3 round2.py devstral > results/devstral/summary.txt && echo done > cache/devstral.done; }; done
mkdir -p results/llama; ./round2.sh ollama:llama3.1:8b llama && python3 round2.py llama > results/llama/summary.txt && echo done > cache/llama.done
echo "$(date '+%F %T') queue finished"
