# Pilot protocol (written before any model was run)

Question: given the same table of contents and the same number of tokens to spend, does a real
model choose better definitions than the learned ranker?

**Repositories.** GitHub search per language, most stars first: created before 2024, not archived,
2–60 MB, pushed since 2026-11-01, permissive licence (MIT, Apache-2.0, BSD, ISC, MPL-2.0), a library or tool
(not a list, course or collection of examples). Take the first with at least 60 candidate commits.
One Python (a language the ranker's prior was trained on) and one Go (one it was not).
Neither repository was used to train the prior.

**Commits.** Newest first, up to 50 per repository, dated 2025-01-01 or later (the model's weights were
published in September 2024). Not a merge; touches 1–12 supported source files; linked to an
issue. Dropped: dependency, formatting and release commits by subject; commits whose code diff is empty
when whitespace is ignored; vendored and generated files (the engine skips them).

**Task text.** Title and body of the linked issue, first 3,000 characters. Never the commit subject.

**Needs.** As in `novast bench`: definitions the commit modified outside the target, and existing
definitions whose names its added lines introduce.

**Model.** `qwen2.5-coder:7b` (Q4_K_M, Ollama), temperature 0, seed 1, one selection round.

**Conditions.** Base 1,000 tokens; table of contents 1,000 tokens (primary, the shipped setting) and
2,500 (secondary). The model may spend up to 3,000 tokens on expansions; what goes over is cut in the order asked.

**Compared on the same table of contents, each allowed the tokens the model spent on that commit:**
learned ranker (`p_need`), graph rank, BM25 with the issue text, random (200 draws), and the same
model given another commit's issue (does it read the task at all?; it spends its own amount).
Upper bound: the ideal agent.
**Push, given the pull total (base + contents + expansions):** NovAST packed, cursor window,
BM25 over all definitions, random definitions.

**Primary measure.** Selection recall: of the needs that are listed and not already in the base, the share chosen.
Pooled over needs; 95% interval from 10,000 paired resamples of commits within each repository.

**Decision.** Go if model minus learned ranker, 1,000-token contents, both repositories pooled, has an
interval wholly above zero. Otherwise stop, and write the short paper on why pull fails.

**Known limits.** Two repositories cannot support resampling by repository. One small quantised model
cannot speak for larger ones. An Aider-style map, an embedding model and test-passing edits are left out
of the pilot. Needs are derived from diffs and have not been checked by people.

## Amendments after a smoke test on 4 commits, before the full run

1. Requests for real definitions that are not in the table of contents (often a whole class) are honoured and
   charged, because `novast expand` serves them. A class brings its members. The rankers get the same total to spend.
   Definitions the base already shows in full are not charged again, only counted.
2. A strict measure is reported next to the primary one: only definitions the commit modified, matched by
   file and full name. The looser "used" needs match on the bare name, so any definition called `url` satisfies `url`.
   The decision still uses the primary measure; if the two disagree, that is reported.

## Replication, written after the pilot result and before any replication run

The pilot's rule said STOP (model minus ranker −9.6 points, −13.6 to −6.1). Its primary measure turned out to be faulty:
random choice scored 14.9% against the ranker's 15.6%, because "used" needs match bare names such as `url`, `get` and
`append`. The strict measure pointed the other way (+4.7, −1.4 to +11.8). Seeing that is not a reason to switch
on the same data, so the strict measure is tested on new commits.

- The next 50 qualifying commits in each repository, older than the pilot's, still 2025 or later. Nothing else changes.
- Contents 1,000 tokens only.
- Primary: strict selection recall, pooled, model minus learned ranker. Supported if the 95% interval is wholly above zero.
- Secondary: the same as a mean per commit; model minus the same model with the wrong issue; edit-recall against the cursor window.
- The pilot's STOP stands as the result of the pilot whatever comes out.

## Second round, written before any call to the strong model

**Measure fixed.** "Used" needs are now tied to one definition from the syntax (`resolve.rs`: same file, import,
package, `self`, imported module, named type). Names that would need type inference are left out, not guessed. The learned
ranker had been trained on the old labels, so it was retrained on the same four repositories (not these two).
Earlier numbers in `results/pilot` and `results/replication` use the old measure and the old ranker and are kept as they were.

**Model.** `gemini-helium-high` through the `agy` CLI, no tools, one turn. Published knowledge cutoff March 2026.
Any reply that took more than one turn is thrown out and reported.
`qwen2.5-coder:7b` is rescored from its cached replies.

**Commits.** The same 200, minus any that have no needs left under the fixed measure. 150 are dated April 2026 or later,
after the cutoff. The other 50 (all fzf) may have been seen in training.

**Conditions.** 1,000-token contents only, plus the wrong-issue control. Everything else as before.

**Primary.** Selection recall under the fixed measure, pooled, Gemini minus the retrained ranker at equal tokens.
Go if the 95% interval is wholly above zero on all commits **and** on the commits after the cutoff.
**Secondary.** Against the wrong issue; recall and edit-recall against packed push and the cursor window at equal tokens.

**Changed for quota after a smoke test on 4 commits, before the full run.** Commits where no need is reachable from the list
are left out for every method: they add 0 of 0 to the primary measure. The wrong-issue control runs on every fourth
commit. So recall against push is measured on commits with a reachable need only.

The 7B model gets no wrong-issue control this time: the GPU was busy, and the first two runs already tested it.

## Third run, written before it started

**A local model on Gemini's job.** `qwen3.5-9b-abliterated` (Q4_K_M, Ollama, thinking off, temperature 0), a community
build with refusals removed. Same 140 commits, same list, same wrong-issue control on every fourth commit. Same primary
measure. It is a third model, not a stand-in for Gemini: results are reported separately. Its training cutoff is not
known to us, so the date split says nothing about memory here.

**Issue text in the list.** Without any model: does ranking with the issue text (`--task`) raise what an ideal agent could
reach at the same base and list size? Measured on all commits kept, as covered needs over all needs.
