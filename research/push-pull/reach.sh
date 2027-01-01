#!/bin/sh
# Which commits of each candidate pose a choice (sixth run). No model.
mkdir -p cache/six
for r in "$@"; do
  python3 -c "import json,sys; print('\n'.join(json.load(open(sys.argv[1]))))" data/extend/$r.json > cache/six/$r.keep
  ./target/release/push-pull repos/$r data/extend/$r.json cache/six/$r.reach.json cache/six/$r.keep 520 reach 2>&1 | tr '\n' ' '; echo
done
