# NovAST

**A context compiler for code LLMs.** Point it at a cursor and a token budget; it returns the code that matters for an edit there: the definition you are in, what it depends on, and what depends on it. Each piece is either shown in full or reduced to its signature, chosen so the whole fits the budget exactly. Edits come back as symbol-addressed operations that are syntax-checked before anything is written.

One static Rust binary. 12 languages. Works from the terminal, from any MCP client, from VS Code, and from a browser chat through a local bridge.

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
| ComfyUI (Python) | 1,006 files, 22k definitions | **54.8%** | 17.6% | 10.6% |
| text-generation-webui (Python) | 73 files, 1.1k definitions | **76.2%** | 37.6% | 18.2% |
| Rust / JS monorepo (private) | 953 files, 5k definitions | **52.4%** | 24.2% | 11.4% |
| JS / TS CLI (private) | 333 files, 2.3k definitions | **61.5%** | 11.5% | 7.6% |

- *Skeleton baseline:* signatures of the target file and its sibling files.
- *Cursor window baseline:* raw lines around the cursor, which is what copy-pasting gives you.

Across these 640 queries, no output went over its budget.

These measurements also show a limit. On **edit-recall**, the raw window still does better on three of the four repositories (e.g. 32% vs 20% on ComfyUI): neighboring functions in the same file often change together, and a window shows them in full while NovAST shows most as signatures. A proximity prior narrows the gap, but does not close it. Run it on your own code:

```bash
novast bench                     # recall table at 1k/2k/4k/8k tokens
novast bench --tune --write      # fit weights to this repo's history → .novast.toml
```

`--tune` fits on half the commits and reports the score on the other half, so the improvement it prints was measured on commits it did not see.

## How it works

1. **Index.** Tree-sitter parses every file not excluded by `.gitignore`, in parallel across all cores, into definitions: qualified names (`Server.handle`, `ns::Foo::run` → `ns.Foo.run`, Go receivers), spans that include `export`, decorators and doc comments, the body rows a signature view hides, and the names each definition references. The index is cached per file by size and modification time, so later runs only re-parse what changed.
2. **Rank.** A personalized PageRank runs over the reference graph, starting from the definition under the cursor. Edges go both ways: what the target uses, and what uses the target, which is where a change can break things. Part of the restart weight goes to files that historically change together with the target, mined from `git log`.
3. **Pack.** Each candidate can be shown in full or as a signature, and a method is only visible if its class header and file header are visible too. Choosing what to show is a multiple-choice knapsack with tree-shaped dependencies, solved **exactly** by dynamic programming over a real BPE token count (o200k). Above 4,096 tokens the budget is divided into cells and every cost is rounded up, so the result can never overflow. The solver is checked against brute force on random instances.
4. **Render.** Rows are masked line by line, never rewritten, so what you see is always the real source. Files are sorted by path with the target file last. With `--map-ratio`, a repository map that does not depend on the cursor goes first and is byte-identical between requests, so provider prompt caches hit.
5. **Edit.** Models answer with operations such as `replace_symbol`, `insert_after`, `delete_symbol`, `replace` (which must match exactly once) and `create_file`. Each touched file is re-parsed; if an edit adds a syntax error, the whole batch is rejected with line/column and source, and nothing is written. `novast edit` feeds those rejections back to the model until the edits apply. Writes are atomic, and paths cannot escape the workspace.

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
novast map --budget 2000                           # most central definitions
novast skeleton src/app.ts                         # bodies hidden
novast symbol Server.handle                        # full source of a definition
novast references handle                           # who uses it
novast apply edits.json --dry-run                  # validate + diff edits
novast edit src/app.ts:42 "retry on timeout"       # ask a model, validate, apply
novast bench                                       # measure on your history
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

Tools: `novast_context`, `novast_map`, `novast_skeleton`, `novast_symbol`, `novast_references`, `novast_apply`. The server starts in the client's working directory; pass `--root <dir>` to choose another.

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

[rank]
teleport = 0.3             # restart probability
reverse = 1.0              # weight of "used by" edges
same_file = 1.5
file_share = 0.45          # restart mass on the target's file
cochange_share = 0.1       # restart mass on files that change with it
max_defs = 12              # names defined more often are too ambiguous to link

[pack]
sig_value = 0.85           # value of a signature relative to a full body
header_value = 0.5
proximity = 0.5            # bonus for full bodies near the cursor
proximity_rows = 40.0
target_share = 0.6         # past this share of the budget, the target is windowed
candidates = 400
```

Add a `.novastignore` (gitignore syntax) to exclude more paths.

## Limits

- Name resolution is syntactic: a call to `get` links to every definition named `get`, weighted by how ambiguous the name is. It is not type-aware.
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
