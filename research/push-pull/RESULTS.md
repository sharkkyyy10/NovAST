# Push or pull: pilot results, 30 December 2026

**Outcome: go, with a strong model.** Given the same table of contents and the same tokens, Gemini Helium chose
almost twice as many of the needed definitions as the learned ranker, and kept most of that lead when it thought less. None of four
local models (7B to 24B) beat the ranker.

**Still running:** whether the resulting change passes the tests (fourth run in the protocol), and Gemini Hydrogen (fifth run).
No result of either is reported here yet.

Rules and every change to them are in [PROTOCOL.md](PROTOCOL.md).

## Second round (fixed measure, retrained ranker)

scrapy and fzf; the same 200 commits, of which 140 have a needed definition on the list and not already in the base (603 such
needs). 1,000-token base, 1,000-token table of contents, equal tokens for every chooser. Each model has its own ranker column because
the ranker is given what that model spent.

| Share of reachable needs chosen | Gemini Helium (high) | `qwen2.5-coder:7b` |
|:--|--:|--:|
| **Model** | **43.4%** | **8.0%** |
| Learned ranker | 24.0% | 13.4% |
| Graph rank | 25.5% | 13.8% |
| BM25 on the issue | 20.4% | 10.1% |
| Random | 16.7% | 8.8% |
| **Model − ranker** | **+19.4** (+13.9, +25.0) | −5.5 (−9.7, −1.7) |
| after the cutoff, April 2026 on (111 commits) | **+23.1** (+16.9, +29.6) | −4.8 (−9.5, −0.4) |
| modified definitions only | +29.6 (+22.1, +37.5) | −1.9 (−7.1, +3.0) |
| Mean tokens spent on expansions | 2,062 | 947 |

- **Not memory.** Gemini's published knowledge cutoff is March 2026. Its lead is larger after it than before (+9.3, −1.2 to +19.9, 29 commits, all fzf).
- **It reads the task.** With another commit's issue (36 commits) its rate falls from 52.3% to 6.8%.
- **Both repositories.** scrapy +25.9 (+18.2, +33.9), fzf +12.9 (+5.3, +20.4).

At equal context tokens, on the same 140 commits (Gemini's totals):

| | Recall (any form) | Edit-recall (in full) | Tokens |
|:--|--:|--:|--:|
| Ideal agent | 56.5% | 36.3% | 4,826 |
| Pull, Gemini | 42.1% | 26.4% | 4,025 |
| Pull, learned ranker | 35.4% | 13.9% | 4,021 |
| Push, packed | **54.6%** | 18.1% | 3,934 |
| Push, cursor window | 21.2% | **27.3%** | 3,287 |

Pull with a strong model beats packed push on edit-recall (+8.3, +3.7 to +12.8) and loses on recall (−12.4, −15.6 to −9.3).
It ties the cursor window on edit-recall and doubles its recall.

**The list is now the bottleneck.** Of 1,169 modified definitions, 371 were in the base, 436 were not on the list, and 362 were:
Gemini chose 207 of those 362 (57%).

## Third run: a local 9B model

`qwen3.5-9b-abliterated` (Q4_K_M, thinking off, run 31 December), a community build with refusals removed. Same 140 commits, list and
measure. **Stop, for this model:** it beats random and reads the task, but it is not shown to choose better than the free rankers.

| Share of reachable needs chosen | | Model − this chooser |
|:--|--:|--:|
| **Model** | **19.2%** | |
| Learned ranker | 18.4% | **+0.8** (−4.7, +6.3) |
| Graph rank | 20.6% | −1.3 (−7.4, +4.5) |
| BM25 on the issue | 18.6% | +0.7 (−4.7, +6.1) |
| Random | 13.5% | +5.7 (+1.5, +10.0) |

- **Modified definitions only:** +3.6 over the ranker (−4.4, +11.9).
- **It reads the task.** With another commit's issue (36 commits) its rate falls from 21.2% to 8.3% (+12.9, +2.2 to +24.3).
- **The two repositories disagree on BM25.** The model is behind it on scrapy (−9.6, −17.2 to −2.7) and ahead on fzf (+10.9, +3.8 to +17.7).
- **It asks badly.** Of 1,682 requests, 251 named nothing that exists, 245 were real but not on the list, 99 were already in the base
  and 345 did not fit the cap. Gemini, on the same lists: 0, 0, 0 and 45 of 1,285.
- **Against push**, at equal tokens: recall −16.7 (−19.1, −14.4) and edit-recall +4.4 (−0.1, +8.8) against the packed context;
  edit-recall −3.3 (−8.1, +1.6) against the cursor window.

The intervals still allow a difference of about 5 points either way, so this is "no lead found", not "equal". Its training cutoff is
unknown, so the date split cannot rule memory in or out. Nor can this say whether size, thinking or the changed weights
separate it from Gemini.

## Fifth run: other models

Same 140 commits, list, measure and rule, run 31 December. No wrong-issue control. The ranker's column differs by model because it is
given what that model spent.

| Share of reachable needs chosen | Model | Learned ranker | Model − ranker | Model − random | |
|:--|--:|--:|--:|--:|:--|
| Gemini Helium, low effort | **36.3%** | 21.7% | **+14.6** (+8.6, +20.3) | +22.3 (+17.6, +26.8) | go |
| `devstral-small-2:24b` (Mistral) | 15.4% | 16.7% | −1.3 (−6.7, +4.2) | +4.0 (−0.3, +8.7) | stop |
| `llama3.1:8b` (Meta) | 17.9% | 20.9% | −3.0 (−7.9, +2.1) | +2.3 (−2.4, +7.2) | stop |

- **Less thinking still wins.** At low effort Gemini wrote 633 output tokens per commit instead of 4,871 and kept most of its lead: +19.5
  (+12.8, +25.8) on commits after its cutoff. By repository: scrapy +23.3 (+15.5, +30.7), fzf +6.0 (−2.9, +14.5), so fzf alone does not show it.
- **None of the four local models beat the ranker,** 7B to 24B, from three companies (one a community build). Neither Devstral nor Llama is shown to beat random picks.
- **The same on code newer than the model.** On the 124 commits from January 2026 on, after Devstral's weights were published, it is at −1.7 (−7.0, +3.8).
- **Llama splits by repository:** behind the ranker on scrapy (−11.0, −17.5 to −4.2), not shown to differ on fzf (+5.0, −2.3 to +12.4).
- **They ask badly.** Requests for names that do not exist: 43 of 945 for Devstral, 163 of 1,835 for Llama. Real but not on the list: 187 and 286.

Devstral ran at its default quantisation. These are stops for these models as run here, not for every model of their size. Llama was
added after the low-effort result was known, as the protocol says.

## Can the list be better?

What an ideal agent could reach with a 1,000-token base, on 193 commits, no model involved (`results/list-*`):

| Recall / edit-recall | List 1,000 tokens | List 2,500 tokens |
|:--|--:|--:|
| Ranked without the issue | 55.5% / 34.8% | 67.1% / 45.1% |
| Ranked with the issue text (`--task`) | 57.1% / 35.9% | 69.8% / 47.7% |

The issue text helps a little (recall +1.6, +0.9 to +2.4; and +2.7, +1.4 to +4.2). Length helps far more: 1,500 more tokens
of list add 12 points. Whether a model still chooses well from the longer list has only been tested on the 7B model.

## Limits

- The list was not fully repeatable in these runs. Totals were added up in hash-map order, so scores moved in the last digit and near-ties
  could swap. Built 20 times, the list changed for 2 of 193 commits (`198e19995`, `5b7604d3a`, both scrapy). In the 9B run the model
  was asked again for the first. Each score uses the reply to the list it was scored on, so the figures stand. Fixed since: 20 builds
  of every commit now agree to the last bit (`cargo run --release --bin repeat -- <repo> data/commits.txt 520 20`). A rerun may
  list those two commits in a slightly different order from the recorded one.
- Two repositories, so no resampling by repository. One strong model at two effort levels, one run per model, one round of requests.
- The learned and graph rankers never see the issue. BM25 does. A task-aware ranker (`--task`) was not compared.
- Context tokens leave out the cost of deciding: Gemini wrote 4,871 tokens per commit, mostly thinking, in 15.8 seconds.
  Its 15,777 input tokens include about 13,000 of `agy`'s own instructions.
- Uses that need type inference are not counted, so needs reached through `obj.method()` are under-represented.
- The resolver was checked by reading samples, not by two people as the plan asks.
- Choosing the right definitions is not the same as a passing change. That is the next test.

## Rerun

`python3 prepare.py`, `cargo build --release`, `./round2.sh <ollama:NAME|agy:NAME> <folder>`, `python3 round2.py <folder>`.
`cargo run --release --bin audit -- <repo> <commits>` prints what the measure counts and leaves out.

## First round (old measure)

200 commits from scrapy (Python) and fzf (Go), model `qwen2.5-coder:7b`. Rules in [PROTOCOL.md](PROTOCOL.md),
one JSON record per commit, method and contents size in `results/`.

**Outcome: stop, for this model.** It did not choose better than the learned ranker. The one hint that it might
(strict measure, pilot) did not repeat on new commits.

Selection recall, 1,000-token table of contents, equal tokens for every chooser:

| | Pilot, primary | Pilot, strict | Replication, primary | Replication, strict |
|:--|--:|--:|--:|--:|
| Model | 5.9% | 14.1% | 5.4% | 8.8% |
| Model, wrong issue | 4.2% | 8.4% | 5.6% | 7.0% |
| Learned ranker | 15.6% | 9.4% | 18.6% | 11.1% |
| Graph rank | 12.7% | 11.0% | 16.2% | 15.2% |
| BM25 on the issue | 10.1% | 12.0% | 9.1% | 8.2% |
| Random | 14.9% | 6.6% | 15.2% | 8.9% |
| **Model − ranker** | **−9.6** (−13.6, −6.1) | +4.7 (−1.4, +11.8) | −13.2 (−18.1, −8.6) | **−2.3** (−10.9, +5.1) |

Bold differences are the ones each run was set up to test. Intervals are 95%, resampling commits within a repository.

### What was learned

1. **The primary measure is faulty.** Random ties the ranker on it. "Used" needs match a bare name, so any `url` or
   `get` counts. `novast bench` recall uses the same rule. Edit-recall does not. Fix before the full benchmark.
2. **No detectable use of the issue.** Swapping in another commit's issue changed which definitions were asked for but
   not the hit rate by a detectable amount (strict: +5.8 and +1.8 points, both intervals include zero).
3. **The list loses more than the choice can.** Of 1,263 modified definitions, 415 were already in the base, 486 were
   not listed, 362 were listed. The model chose 42 of the 362. A perfect chooser could not reach the 486.
4. **Pull did not beat push.** At equal tokens: recall 15.5 and 17.4 points below NovAST's packed context (loose measure);
   edit-recall level with it (+0.3, +0.4). Against the cursor window, edit-recall was 11 points lower in the
   pilot and level in the replication.

### Limits

One small quantised model, one round of requests, two repositories. The strict intervals are wide enough to hide a difference
of several points either way. Needs have not been checked by people. The random and ranked fills skip items that do not fit, which
favours small definitions. The mean-per-commit figures in `diagnosis.txt` were chosen after seeing the pilot; the
pilot's favoured the model (+12.4) and the replication's did not (−0.5).

The first-round records are kept; the program that made them has since moved to the fixed measure.
`analyse.py` and `diagnose.py` still read them.
