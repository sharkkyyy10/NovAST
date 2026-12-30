# NovAST

**A context compiler for code LLMs.** Point it at a cursor and a token budget; it returns the code that matters for an edit there: the definition you are in, what it depends on, and what depends on it. Each piece is either shown in full or reduced to its signature, chosen so the whole fits the budget exactly. Edits come back as symbol-addressed operations that are syntax-checked before anything is written.

One static Rust binary. 12 languages. Works from the terminal, from any MCP client, from VS Code, and from a browser chat through a local bridge.

What is new here, as opposed to repo maps and AST skeletons (which already exist):

- **It measures itself on your git history.** `novast bench` replays past commits and reports how much of what each change needed the context actually contained.
- **It learns from that history.** A relevance model, trained on what past commits needed, estimates how much of the likely-needed code each context covers. `--coverage 0.8` then picks the smallest budget that reaches 80%. `--tune` switches packing to learned values only for repositories where that wins on held-out commits.
- **The budget is an exact, hard limit.** Selection is an exact knapsack over real token counts.
- **Sessions do not pay twice.** Definitions an agent already received unchanged are not resent, and the freed budget goes to new code.
- **Edits are checked for their blast radius.** If an edit changes a signature, callers it did not update are reported and sent back to the model.
- **Tokens are cut at both ends, and the cuts are measured.** Input is selected, then encoded: blank and comment rows are dropped, and long identifiers are aliased (`α=generateHeatmap`) and expanded back exactly. Output is written as scoped `edit_symbol` find/replace operations instead of rewritten functions.

```
$ novast context crates/novast-engine/src/knapsack.rs:129 --budget 700
## crates/novast-engine/src/knapsack.rs (target: solve)
⋮
pub const MAX_CELLS: u32 = 4096;
⋮
pub struct Item {
    /// Alternative renderings: (token cost, value). Omitting the item is always allowed.
    pub options: Vec<(u32, f64)>,
}
⋮
impl Solver<'_> {
⋮
    fn gate(&self, g: &Gate, base: &[f64]) -> (Vec<f64>, GateRec) {
⋮
    }
⋮
    fn rebuild(&self, rec: &GateRec, mut c: usize, sol: &mut Solution) -> usize {
⋮
    }
}
⋮
/// Maximize total value subject to total cost ≤ `capacity`.
pub fn solve(gates: &[Gate], items: &[Item], capacity: u32) -> Solution {
    let unit = capacity.div_ceil(MAX_CELLS).max(1);
    [… the full body of the target …]
}
⋮
#[cfg(test)]
mod tests {
⋮
    #[test]
    fn matches_brute_force_on_random_instances() {
⋮
    }
}
[novast] 666 / 700 tokens, 15 definitions, 8 ms
```

(Shortened here; the `[…]` line is an abbreviation for this README.) `⋮` marks code that exists but was left out. Everything shown is the original text, unmodified.

## Measured, not claimed

`novast bench` replays your repository's git history. For each past commit it rebuilds the tree as it was just before, puts the cursor where the change starts, and checks whether the context contained what the commit actually needed:

- **recall**: definitions the commit changed elsewhere, or newly started using, that the context showed in any form;
- **edit-recall**: definitions the commit changed that the context showed in full.

Results on 40 recent commits per repository, at a 4,000-token budget:

| Repository | Size | NovAST recall | Skeleton baseline | Cursor window baseline |
| :--- | :--- | ---: | ---: | ---: |
| ComfyUI (Python) | 1,006 files, 22k definitions | **54.2%** | 17.6% | 10.6% |
| text-generation-webui (Python) | 73 files, 1.1k definitions | **76.2%** | 37.6% | 18.2% |
| Rust / JS monorepo (private) | 953 files, 5k definitions | **52.4%** | 24.2% | 11.4% |
| JS / TS CLI (private) | 333 files, 2.3k definitions | **60.9%** | 11.5% | 7.6% |

- *Skeleton baseline:* signatures of the target file and its sibling files.
- *Cursor window baseline:* raw lines around the cursor, which is what copy-pasting gives you.

Across these queries, no output went over its budget.

These measurements also show a limit. On **edit-recall**, the raw window still does better on three of the four repositories (e.g. 32% vs 20% on ComfyUI): neighboring functions in the same file often change together, and a window shows them in full while NovAST shows most as signatures. A proximity prior narrows the gap, but does not close it. Run it on your own code:

```bash
novast bench                     # recall table at 1k/2k/4k/8k tokens
novast bench --sessions          # + multi-step sessions, with and without delta
novast bench --tune --write      # fit weights and a model to this repo → .novast.toml
```

`--tune` fits on half the commits and reports the score on the other half, so the improvement it prints was measured on commits it did not see. It keeps tuned settings only if they also hold up on those held-out commits.

### Learning from history: what works and what does not

A logistic model over 21 features predicts, for each candidate, P(needed) and P(edited by the same change). The features include rank score and position, same file and distance from the cursor, same directory, git co-change, direct uses in either direction, kind, size, name specificity, and test paths.

- **Coverage estimates and auto-budget: shipped by default.** The prior was trained on 240 commits from four repositories. On held-out commits after per-repo `--tune`, predicted coverage was within 5–12 points of measured recall (60.0% vs 52.9%, 80.7% vs 68.6%, 61.2% vs 65.9%, 79.3% vs 74.7%). Treat it as a guide, not a guarantee.
- **Packing by learned values: per repository, only when it wins.** Trained on three repositories and tested on the fourth, learned values did *not* beat PageRank values in general; they won on one repo and lost or tied on the others. Rank scores therefore remain the default. Per-repo tuning switched to learned values on the Rust/JS monorepo, where it raised the held-out objective from 0.710 to 0.761, and correctly stayed with rank scores on the other three.
- **Rejected after measuring:** treating `obj.name` as member-only (no links to free functions) cut recall by up to 8 points, because Python and JS call module functions as `module.fn()`. It remains a tunable weight (`member_to_free`), defaulting to 1.0.

### Sessions

An agent usually visits several places in one task. `novast bench --sessions` replays each multi-hunk commit as a sequence of requests, one per hunk, and measures the union of what was shown. With delta context, definitions already sent unchanged are skipped and the budget goes to new code:

| Repository | Re-send everything (4k per call) | Delta (4k per call) |
| :--- | ---: | ---: |
| ComfyUI | 59.5% | **62.7%** |
| text-generation-webui | 78.7% | **80.5%** |
| Rust / JS monorepo | 52.5% | **64.8%** |
| JS / TS CLI | 65.2% | **68.0%** |

Delta matched or beat re-sending everything on every repository at every budget tested (1k, 2k, 4k).

### Compression: input and output, measured on real commits

`novast bench --compression` replays the same commits at one budget for each encoding level. It also prices each commit's real change three ways: rewriting the files, `replace_symbol`, and `edit_symbol`.

**Input, at 4,000 tokens.** The reduction is measured against pasting the files the context drew on, and against the whole repository:

| Repository | Files it drew on | Sent | Reduction vs those files | vs whole repository |
| :--- | ---: | ---: | ---: | ---: |
| ComfyUI | ~280k tokens | ~3.9k | **98.6%** | 99.88% |
| text-generation-webui | ~140k tokens | ~3.9k | **97.2%** | 98.73% |
| Rust / JS monorepo | ~63k tokens | ~3.8k | **94.0%** | 98.82% |
| JS / TS CLI | ~185k tokens | ~3.9k | **97.9%** | 99.62% |

That reduction comes almost entirely from *selection*. Encoding can't add much on top: source code only compresses a few times even with gzip, and a model can't read gzip.

What encoding buys instead is recall at the same budget, because more definitions fit:

| Repository | `none` | `safe` (default) | `max` |
| :--- | ---: | ---: | ---: |
| ComfyUI | 54.7% | 55.0% | **56.6%** |
| text-generation-webui | 76.2% | 76.2% | **77.3%** |
| Rust / JS monorepo | 52.4% | 54.0% | **58.5%** |
| JS / TS CLI | 61.5% | 62.2% | **69.7%** |

- **`safe`** drops blank rows, and comment rows inside function bodies. Doc comments stay.
- **`max`** also drops non-doc comments, and replaces long identifiers with single-token aliases declared once: `## aliases: α=previousConfigurationDescriptor β=…`. An alias is kept only if a recount with the real tokenizer proves it saves tokens. The saved budget is spent on more code (the knapsack is re-solved with the freed capacity). Aliases stay stable across a session. Every edit path (`edit`, MCP `novast_apply`, `apply --session`) expands them back losslessly before anything is applied.

**Output.** These are the tokens needed to write the changes those commits made, priced as a model would write them:

| Repository | Definitions changed | Rewrite whole files | `replace_symbol` | `edit_symbol` |
| :--- | ---: | ---: | ---: | ---: |
| ComfyUI | 167 | 978k | 202k (−79.4%) | **46k (−95.3%)** |
| text-generation-webui | 78 | 482k | 84k (−82.7%) | **12k (−97.6%)** |
| Rust / JS monorepo | 101 | 425k | 248k (−41.6%) | **52k (−87.7%)** |
| JS / TS CLI | 72 | 670k | 168k (−75.0%) | **11k (−98.4%)** |

`edit_symbol` is a find/replace scoped to one definition; the find text only has to be unique inside that definition. Matching tolerates blank lines, comment-only lines and indentation that compression hid from the model.

Limits: `max` changes what the model reads. Whether a given model edits as well from aliased code as from plain code is not something this benchmark can measure without calling the model, which is why `safe` is the default.

### Pull instead of push: measured

Every context so far *pushes* code at the model. `novast pointer` (and MCP `novast_pointer`) sends something different: a small base context, plus a table of contents where each line costs a few tokens and carries the price of expanding it:

```
## more, on request (expand with file::Symbol; number = tokens it costs):
src/heatmap.ts: generateHeatmap(64) unrelated(58)
src/types.ts: Payload(22) Mode(14)
```

The model then calls `novast_expand` for only the entries it decides it needs. `novast bench --pager` replays 40 commits per repository. The table below uses a 1,000-token base and a 1,000-token table of contents:

| Repository | Push, packed 4,000 | Pull, agent expands what it needs | Pull, learned model picks | Pull, blind top-8 |
| :--- | :--- | :--- | :--- | :--- |
| ComfyUI | 55.0% / 20.7% @ 3,907 | 47.2% / **41.0%** @ 3,599 | 22.7% @ 2,281 | 27.3% @ 4,754 |
| text-generation-webui | 76.2% / 20.3% @ 3,888 | **78.5% / 59.5% @ 2,995** | 42.0% @ 2,045 | 51.4% @ 7,127 |
| Rust / JS monorepo | 54.0% / 28.9% @ 3,700 | **63.6% / 46.5% @ 3,555** | 31.4% @ 1,606 | 39.9% @ 10,438 |
| JS / TS CLI | 62.2% / 12.2% @ 3,891 | **67.8% / 47.3% @ 3,467** | 38.8% @ 1,955 | 47.0% @ 6,252 |

(recall / edit-recall @ mean tokens sent). With a 2,500-token table of contents, the needs-aware agent beats *8,000* pushed tokens on three repositories, using 4,500–5,400 tokens.

What this shows, and what it does not:
- **The table of contents is the cheapest form of context there is.** It tells the model *what exists* for a few tokens per definition. When the agent expands exactly what the change needs, it beats pushing on recall in three of four repositories, at fewer tokens, and multiplies edit-recall by 2 to 4.
- **That agent is an upper bound.** It knows the answer (what the commit touched). A pulling agent is only as good as its own judgment of the task.
- **Nothing NovAST knows can stand in for that judgment.** Expanding by the learned model's P(need), or blindly taking the top entries, does far worse than pushing: whatever ranking knows, pushing already used. Pull pays off only when the model reading the request decides. That can't be measured here without calling a model, so `context` (push) stays the default and `pointer` is there for agents that plan.

### Zero-token changes: measured

`novast rename OLD NEW` (and MCP `novast_rename`) renames a definition everywhere it is used, from the syntax tree, with no model: 0 output tokens. It leaves strings and comments alone, refuses to rename onto an existing name, and rejects the batch if any file would gain a syntax error.

`novast bench --mechanical` checks how much of real history such a tool covers. Across the four repositories, 8 of 768 commits (1.0%) changed nothing but identifiers. **None** of them was a rename of a definition. They were value choices: `False→True`, `png→svg`, one config key swapped for another. Those need a decision, not mechanics. So the rename tool reproduced 0 of them, and the honest conclusion is that zero-token codemods do not remove a measurable share of the token bill in these histories. The tool stays because it is useful and safe, not because it saves much.

### Start from the task, not the cursor: measured

Everything above needs a cursor. An agent starts with a sentence. `novast locate` answers "where do I begin?" without calling a model, from two signals:

- **Words:** the task's words against the subwords of names, paths and references (`HeyGenVoiceNode` contains hey, gen, voice, node).
- **Memory:** past commits with a similar subject line, and the files *they* changed. History works as an index from intent to code, and finds files whose code never mentions the words you used.

```
$ novast locate "add a price badge to the HeyGen voice node"
comfy_api_nodes/nodes_heygen.py  HeyGenVoiceCloneNode.define_schema:1098 HeyGenVoiceTextToSpeechNode.define_schema:1228 …
```

`novast bench --locate` gives it nothing but each past commit's subject line, on the tree as it was before that commit and with only older history. The numbers are how often the first file / one of the first three / one of the first ten was really changed (80 commits per repository):

| Repository | words + memory | words only | another commit's subject | busiest files |
| :--- | :--- | :--- | :--- | :--- |
| ComfyUI (tuning) | **55 / 79 / 90%** | 50 / 62 / 75% | 4 / 5 / 12% | 4 / 9 / 29% |
| Rust / JS monorepo (tuning) | **69 / 82 / 91%** | 62 / 75 / 90% | 28 / 45 / 60% | 30 / 59 / 81% |
| text-generation-webui (held out) | **50 / 76 / 92%** | 41 / 64 / 81% | 9 / 21 / 44% | 24 / 38 / 64% |
| JS / TS CLI (held out) | **52 / 70 / 84%** | 51 / 59 / 79% | 8 / 20 / 42% | 20 / 49 / 75% |

Settings were chosen on the first two repositories only. The "another commit's subject" column is the control: the same machinery with the wrong task.

The same signals steer ranking when you pass `--task` to `context` or `pointer`; `novast edit` always passes your request. At 4,000 tokens, recall moved from 55.0% to 55.3%, 54.0% to 60.1%, 76.2% to 80.1% and 62.2% to 64.5% (same order as the table). The wrong-task control stayed within about half a point of having no task.

Limits: a commit subject is written *after* the work, by someone who knows the answer, so a vague request will do worse. Showing strong word matches in full was also tried; it raised edit-recall but cost more recall than it gained, so it is off by default (`task_bonus`).

### What did you forget?

`novast missing` looks at your uncommitted change and lists files that past commits usually changed along with it: the migration that goes with the schema, the second copy of a constant. Mining co-changes for this is an established research idea; what is added here is a confidence bound and an honest test on your own repository (`novast bench --missing`), which hides one file at a time from 400 past commits:

| Repository | Hidden file is the first suggestion | in the first three | Guessing the busiest three |
| :--- | ---: | ---: | ---: |
| ComfyUI | 31.9% | 41.4% | 7.5% |
| Rust / JS monorepo | 21.1% | 32.1% | 4.2% |
| text-generation-webui | 48.2% | 59.8% | 4.6% |
| JS / TS CLI | 21.8% | 36.4% | 7.2% |

It speaks up only at 60% confidence. Even there it also warns on 6–25% of commits that were complete, and catches 7–37% of the hidden files. Treat it as a reminder, not a gate.

## How it works

1. **Index.** Tree-sitter parses every file not excluded by `.gitignore`, in parallel across all cores, into definitions: qualified names (`Server.handle`, `ns::Foo::run` → `ns.Foo.run`, Go receivers), spans that include `export`, decorators and doc comments, the body rows a signature view hides, and the names each definition references. The index is cached per file by size and modification time, so later runs only re-parse what changed.
2. **Rank.** A personalized PageRank runs over the reference graph, starting from the definition under the cursor. Edges go both ways: what the target uses, and what uses the target, which is where a change can break things. Part of the restart weight goes to files that historically change together with the target, mined from `git log`.
3. **Pack.** Each candidate can be shown in full or as a signature, and a method is only visible if its class header and file header are visible too. Choosing what to show is a multiple-choice knapsack with tree-shaped dependencies, solved **exactly** by dynamic programming over a real BPE token count (o200k). Above 4,096 tokens the budget is divided into cells and every cost is rounded up, so the result can never overflow. The solver is checked against brute force on random instances.
4. **Render.** Rows are masked line by line, never rewritten, so what you see is always the real source. Files are sorted by path with the target file last. With `--map-ratio`, a repository map that does not depend on the cursor goes first and is byte-identical between requests, so provider prompt caches hit.
5. **Estimate.** The learned model gives every candidate P(needed). Expected coverage is the calibrated share of that probability mass the context contains. `--coverage` searches for the smallest budget that reaches a target.
6. **Edit.** Models answer with operations such as `replace_symbol`, `insert_after`, `delete_symbol`, `replace` (which must match exactly once) and `create_file`. Each touched file is re-parsed; if an edit adds a syntax error, the whole batch is rejected with line/column and source, and nothing is written. `novast edit` feeds those rejections back to the model until the edits apply. If an edit changes a signature, or removes a definition, that other files still use, those callers are listed and the model gets one turn to update them. Writes are atomic, and paths cannot escape the workspace.

More detail in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Install

```bash
cargo install --git https://github.com/sharkkyyy10/NovAST novast
```

Or download a prebuilt binary (Linux x64/arm64, macOS arm64/x64, Windows x64) from [Releases](https://github.com/sharkkyyy10/NovAST/releases).

## Use

```bash
novast context src/app.ts:42 --budget 4000         # context for a cursor
novast context src/app.ts:42 --json                # + list of included definitions
novast context src/app.ts:42 --map-ratio 0.25      # cache-friendly repo map first
novast context src/app.ts:42 -b 8000 --coverage 0.8  # smallest budget reaching ~80%
novast locate "retry failed uploads"               # where to start, no cursor needed
novast context src/app.ts:42 --task "retry uploads"  # let the task steer the choice
novast missing                                     # files you may have forgotten to change
novast context src/app.ts:42 --explain             # P(need)/P(edit) per definition
novast context src/app.ts:42 --session s.json      # skip what s.json says was sent
novast --compress max context src/app.ts:42        # aliases; `apply --session` expands them
novast bench --compression                         # measure input/output token reduction
novast pointer src/app.ts:42 --toc 1000            # small base + priced table of contents
novast expand src/types.ts::Payload                # pull one entry
novast rename oldName newName --dry-run            # syntax-aware rename, 0 model tokens
novast bench --task --locate --missing             # measure the task features on your history
novast bench --pager --mechanical                  # measure pull vs push, zero-token share
novast map --budget 2000                           # most central definitions
novast skeleton src/app.ts                         # bodies hidden
novast symbol Server.handle                        # full source of a definition
novast references handle                           # who uses it
novast apply edits.json --dry-run                  # validate + diff edits
novast edit src/app.ts:42 "retry on timeout"       # ask a model, validate, apply
novast bench                                       # measure on your history
novast train ~/repo-a ~/repo-b --out team.toml     # one model across repositories
novast bench --model team.toml                     # evaluate it on another repo
novast index                                       # build/refresh the index
```

`novast edit` speaks the OpenAI-compatible chat API (hosted or local servers) and the Anthropic messages API:

```bash
export NOVAST_MODEL=<model id>
export NOVAST_API_KEY=<key>          # not needed for a local server
export NOVAST_BASE_URL=<url>         # optional, e.g. http://localhost:11434/v1
export NOVAST_PROVIDER=anthropic     # optional, default: openai
```

`novast protocol` prints the edit format given to models.

### MCP

```json
{ "mcpServers": { "novast": { "command": "novast", "args": ["mcp"] } } }
```

Tools: `novast_context` (with `coverage` and per-session delta, on by default), `novast_pointer`, `novast_expand`, `novast_rename`, `novast_locate`, `novast_missing`, `novast_reset`, `novast_map`, `novast_skeleton`, `novast_symbol`, `novast_references`, `novast_apply` (reports signature drift). The server starts in the client's working directory; pass `--root <dir>` to choose another.

### VS Code

`editors/vscode` adds three commands: **Copy Context at Cursor** (`Ctrl+Alt+N`), **Show Context at Cursor**, and **Copy File Skeleton**. It calls the `novast` binary (setting `novast.path`).

```bash
cd editors/vscode && npm install && npm run compile   # then "Install from VSIX" or F5 to run
```

### Browser chats

Run `novast serve`, enable `novast.bridge.enabled` in VS Code, and install [`userscript/novast-bridge.user.js`](userscript/novast-bridge.user.js) in a userscript manager. A button inserts context for your current editor cursor into the chat box. The bridge only listens on `127.0.0.1`. It requires the token printed by `novast token`, sends no CORS headers, and checks the `Host` header, so other web pages cannot read your code through it.

## Languages

TypeScript, TSX, JavaScript (JSX/MJS/CJS), Python, Rust, Go, Java, C#, C, C++, Ruby, Dart.

## Configuration

`.novast.toml` at the repository root (written by `novast bench --tune --write`):

```toml
tokenizer = "o200k"        # o200k | cl100k | chars
compress = "safe"          # none | safe | max

[rank]
teleport = 0.3             # restart probability
reverse = 0.5              # weight of "used by" edges
same_file = 1.5
file_share = 0.15          # restart mass on the target's file
cochange_share = 0.15      # restart mass on files that change with it
max_defs = 12              # names defined more often are too ambiguous to link
member_to_free = 1.0       # weight of `obj.name` → free function `name`
task_share = 0.05          # restart mass from the task's words (with --task)
memory_share = 0.05        # restart mass from similar past commits (with --task)

[pack]
sig_value = 0.85           # value of a signature relative to a full body (rank mode)
header_value = 0.5
proximity = 0.5            # bonus for full bodies near the cursor (rank mode)
proximity_rows = 40.0
target_share = 0.6         # past this share of the budget, the target is windowed
candidates = 400

[model]                    # written by --tune; omitted = the shipped prior
values = false             # pack by learned values (set only if it wins held-out)
# need = [...], edit = [...], edit_weight, coverage_scale, coverage_bias, outside
```

`NOVAST_CONFIG=<file>` uses another configuration file without touching the repository.

Add a `.novastignore` (gitignore syntax) to exclude more paths.

## Safety

Model output is treated as untrusted input:

- **Writes stay in the workspace.** Absolute paths, `..`, and symbolic links that lead outside are refused, and so is anything inside `.git` in any spelling, because a planted hook would run commands.
- **All or nothing.** A batch is checked and staged first. If any write fails, files already replaced are restored.
- **Your edits win.** If a file changed on disk after the edit was planned, nothing is written. Files that are not UTF-8 text are never overwritten. CRLF files stay CRLF.
- **Renames refuse to guess.** Shadowing locals and name collisions stop the rename. Object keys and unrelated members are left alone and listed.
- **Fuzzed.** The test suite feeds 1,800 corrupted source files and 3,000 corrupted model replies through the engine.

## Limits

- Name resolution is syntactic: a call to `get` links to every definition named `get`, weighted by how ambiguous the name is. It is not type-aware.
- Coverage is an estimate from a small logistic model. Check it against `novast bench` on your own repository before relying on it.
- Token counts use o200k. Other vendors' tokenizers differ by a few percent, so leave some headroom if a budget is hard.
- Files over 1 MB and minified files are skipped.

## Development

```bash
cargo test --all && cargo clippy --all-targets -- -D warnings
```

- `crates/novast-engine`: index, rank, pack, render, weave, bench (library)
- `crates/novast`: CLI, MCP server, bridge, model client
- `editors/vscode`, `userscript`

Version 2 replaces the 1.x npm package (TypeScript CLI with a native addon) with this Rust workspace.

## License

MIT
