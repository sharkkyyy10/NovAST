# Architecture

```
files ──► index ──► rank ──► pack ──► render ──► context
            │         ▲         ▲
            │    git co-change  real tokenizer
            ▼
          weave ◄── edits (CLI / MCP / model loop)
            │
          bench ── replays history through the same pipeline
```

## Index (`parse.rs`, `lang.rs`, `index.rs`)

Each language has a table of node kinds: functions, containers (classes, impls, namespaces, modules), types, module-level variables, wrappers, and imports. The indexer walks the tree once:

- **Definitions** get a qualified name built from their enclosing containers, plus language-specific qualifiers (Go receivers, C++ `Foo::bar`).
- **Spans** grow outward through wrappers that belong only to the definition (`export`, decorators, `template<…>`, Dart `class_member`), then backward over doc comments and attributes that touch it. So showing, replacing or deleting a definition never leaves `export ` dangling, and never drops its docs.
- **Hidden rows**: the interior of a body, which the signature view replaces with `⋮`. Brace bodies keep their closing row; indentation bodies (Python) hide to the end. Types of 30 rows or fewer have no hidden rows, because for a type the members are the useful part.
- **References**: identifier-like nodes, attributed to the innermost definition (locals inside function bodies are never definitions).

Files are discovered with the `ignore` crate (`.gitignore`, `.ignore`, `.novastignore`, plus `node_modules`, `target`, `dist`, … by default) and parsed in parallel with rayon. There are no shared locks: each file produces its own index, and the results are merged afterwards. The cache lives in the user cache directory, keyed by the workspace path, and is reused per file by size and mtime.

## Rank (`rank.rs`)

The graph has one node per definition. Edges:

- `A → B` when A references a name that B defines, weight `1/|defs(name)|`, multiplied by `same_file` when both are in one file;
- `B → A` (reverse, "used by") with weight `reverse/|defs(name)|`;
- member → container, weight 0.5.

Names with more than `max_defs` definitions are not linked.

The restart distribution puts `1 − file_share − cochange_share` on the target, `file_share` on the target's file, and `cochange_share` on files that changed with it in past commits. Co-change between files is `n / √(changes(a)·changes(b))`, ignoring commits that touch more than 40 files. Power iteration runs over the neighborhood reachable within three hops (at most 10,000 nodes) and stops early once it converges.

The repo map uses plain PageRank with a uniform restart, so it does not depend on the cursor.

## Pack (`knapsack.rs`, `context.rs`)

Each candidate is an *item* with up to two options: signature (cost of its visible rows plus the `⋮` line) and full. Values are `score × sig_value` and `score + proximity_bonus`. Items sit inside *gates*: file headers and container headers, which must be paid once before any item inside them is visible. Opening a container gate also earns its own value (seeing that a referenced class exists).

The solver processes gates recursively. For each gate it shifts the incoming DP table by the header cost, folds in its items (a multiple-choice step per item), then its child gates, and finally keeps the better of opened and closed. Every stage records its decisions, so the selection can be rebuilt exactly. Cost is `O(items × cells × options)` with `cells ≤ 4096`. Larger budgets are quantized by rounding every cost up, so the solution never exceeds the budget. Unit tests compare the solver against exhaustive search on random gate trees.

Forced content is paid first:

- the target, in full, or windowed around the cursor if it is larger than `target_share` of the budget;
- the headers of its ancestors;
- the imports it actually uses.

After rendering, the real output is tokenized. If estimates were optimistic, capacity shrinks and the solve repeats. If the forced content alone does not fit, it degrades step by step: smaller window, then no headers, then no imports. The budget is a hard guarantee.

## Render

Line masks over the original text; each hidden run becomes a single `⋮` line. Files appear in path order, with the target file last. The output is deterministic, so identical inputs give byte-identical prompts.

## Compression (`workspace.rs`, `alias.rs`)

The compression level is part of the text cache key. Each file's `Text` carries a dropped-row mask:
- `safe`: blank rows, and whole-line comments inside function bodies;
- `max`: blank rows, and every whole-line comment except the first row of a doc block that starts a definition.

Dropped rows cost zero in the knapsack and are skipped without a `⋮` marker, so costs and output always agree.

Under `max`, the rendered context is aliased. Identifiers that are long enough and repeat are candidates, ordered by estimated saving. Each is tried with a single-token symbol absent from the text, and kept only if the exact token count of text plus legend falls. Session aliases are reused first. If aliasing leaves slack, the knapsack is re-solved with that much more capacity (up to three times), keeping the fullest result that fits. `expand` replaces aliases with names; since alias symbols never occur in the source, this is exact.

## Weave (`weave.rs`)

`edit_symbol` and `replace` first look for an exact, unique match (inside the definition's span for `edit_symbol`). Failing that, they match on trimmed significant lines, skipping blank and comment-only lines in the file, so text copied from compressed context still applies. Edits resolve symbols by qualified name, or by bare name when unique, against a fresh parse of the current file. They become byte splices, which are checked for overlap and applied in reverse order. The result is re-parsed: if the ERROR/MISSING node count rises, the batch is rejected with locations and source lines, and nothing is written. Indentation is re-applied from the target's line. Paths are checked for `.git` and symbolic links when planning and again when writing. `write` re-reads every file and refuses if one no longer matches what the edit was planned on, stages all new contents in temp files beside their targets, renames them into place keeping permissions, and restores everything if a rename fails.

## Model (`model.rs`, `prior.rs`)

`prepare` computes 21 features per candidate. Logistic regression (L2, full-batch Adam, unweighted so outputs stay probabilities) fits two heads on labeled candidates from history replay: *need* (the commit changed it, or started to use it) and *edit* (the commit changed it). Training then:

1. picks `edit_weight` (full-body value = P(need) + w·P(edit)) by the benchmark objective;
2. sets `values` only if learned values beat rank scores by more than 0.005 on the training commits;
3. fits a linear calibration of expected coverage against per-case recall at 1k/2k/4k/8k.

Expected coverage = calibrate( Σ P(need) over shown or already-seen candidates / (Σ P(need) over all candidates + `outside`) ), where `outside` is the mean count of needs that had no candidate. `prior.rs` holds the weights trained by `novast train` on four repositories.

## Sessions

Each `Included` carries an FNV hash of the definition's text. A session (MCP server state, or `--session` file) remembers full-body items. Later requests drop candidates whose hash matches, count their probability mass as covered, reserve room for a one-line note listing them, and repack the freed budget.

## Task (`task.rs`)

Text is split into subwords (camelCase, snake_case, punctuation), lowercased, lightly stemmed, and filtered by a small stop list.

`by_words` splits each *distinct* name once, then fans matches out to the definitions that carry or reference it. A word's weight is its inverse frequency over definitions; names count 1, paths 0.5, references 0.3, and an identifier quoted verbatim in the task outweighs everything. `by_memory` compares the task with past commit subjects by shared inverse-frequency mass, normalized by both lengths. Task words that history has never seen are ignored, because real requests are wordier than subjects. The 15 nearest commits vote for the files they changed.

`locate` adds the two, each scaled to 1, per file. With `--task`, both also seed the random walk with a small share of the restart mass (0.05 each).

`missing` scores a file by the Wilson lower bound of P(file changed | a touched file changed), so four coincidences out of four count for less than forty out of forty.

## Drift (`weave::drift`)

For each changed file, functions and types are compared before and after by qualified name. The signature is the rows from the declaration up to the body, with whitespace normalized. A changed or missing signature with callers (`Index::callers`) in files outside the batch becomes a `Drift`. The edit loop sends it back once, asking for the complete array including caller updates, or `[]`.

## Bench (`bench.rs`)

For each recent commit that touches at most 12 source files:

1. List the parent tree with `git ls-tree` and read blobs through a single `git cat-file --batch` process. Parsed files are cached by blob id and language, so unchanged files are parsed once across all snapshots.
2. The target is the modified file with the most changed lines, and the cursor is the first changed line.
3. Ground truth:
   - *modified*: innermost definitions overlapping changed old-side rows, outside the target;
   - *used*: existing definitions the added lines start to use and that the target's own text does not already show. `resolve.rs` ties each name to a definition from the syntax: same file, import (relative paths exactly), same package, `self` and inherited members, imported module, or named type. Locals hide definitions. One use may accept several definitions (one per platform, or overloads). A name that needs type inference (`obj.name`) is counted as unresolved, not guessed.
4. Co-change is computed only from commits older than the one being replayed, so the future never leaks in.

`--tune` runs coordinate descent over seven weights on even-numbered cases, keeping them only if odd-numbered (held-out) cases do not get worse. It then trains the model on the even cases and keeps it only if it is at least as good as the prior on held-out cases. `--sessions` replays multi-hunk commits as one request per hunk, with and without delta. `novast train` pools cases from several repositories into one model.
