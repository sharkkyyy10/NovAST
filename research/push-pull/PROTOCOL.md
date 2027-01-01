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

## Fourth run: do the changes work? Written before any call for it

Choosing the right definitions is only worth something if the change that follows is better.

**Commits.** Of the 140 commits with a reachable need, those whose own tests show the change: the commit touches source and
test files, and with its tests put on the tree before it, at least one test fails (twice) that passes (twice) once its
source is added (`validate.py`). scrapy: `tests/`; fzf: `_test.go` files (its Ruby tests need a terminal). Commits whose test diff is
over 24,000 characters are left out.

**Task.** The issue text, plus the commit's test diff with the request to make those tests pass. Without the tests the
names they expect could only be guessed. Every context gets the same task.

**Contexts, equal tokens.** All start at the same cursor.
- *Pull:* 1,000-token base, table of contents, and what Gemini asked for in the second round (its recorded choices, no new call).
- *Push:* NovAST packed context with the token count of the pull context.
- *Ranker:* as pull, but the learned ranker spends the tokens.

**Writer.** `gemini-helium-high` through `agy`, no tools, a fresh conversation each time, answering in NovAST's edit format. If the
edits do not apply, it is shown the error once and may answer again. Edits to the commit's test files are ignored: the commit's
versions are put back before testing.

**Primary measure.** Solved: every failing test passes and none that passed (twice) before and after the real change breaks. Tests run
offline in a sandbox; if any wanted test fails they are all run once more, and a test counts as passed if it passed either time (the machine is
shared, so a slow moment must not decide). Compared: pull minus push, paired by commit, 95% interval from 10,000 resamples within repository,
and an exact McNemar test.

**Reading it.** Interval wholly above zero: pull gives more working changes. Wholly below: push does. Otherwise: no difference shown,
with the interval saying how large a difference could be hidden. Pull minus ranker is secondary: does choosing better matter?

**Known limits.** One writer, one answer per context, two repositories. A few dozen commits can only show large differences.
The cursor comes from the real change, and both contexts profit from it.

**Found while the run was under way (31 December), before comparing the contexts.** Of the 140 commits, 85 passed the check above, and 79 are left after
the size limit. 36 have no source or no test file and 19 were recorded as having no test that goes from failing to passing. For 7 of those 19, all
scrapy, the parallel test runner (`pytest-xdist`) had crashed, so they were left out by the tool and not by the rule. The cause
was ours: the test environment lacked `pytest-rerunfailures`, which scrapy's own setup asks for.

**Corrected on 1 January 2027, before comparing the contexts and before any call for the commits concerned.** With the package added, the same
check passes 5 of the 7 (`48590c105`, `c7ec9ea91`, `d2810adf6`, `dac858475`, `fc9a59c43`); the other two still have no test that goes from
failing to passing. The five join the sample: 90 commits pass the check, 84 are within the size limit, 252 runs. By then all 158 pull and push
runs of the first 79 commits were done. Replayed from their saved replies, none had met this crash. Single outcomes had scrolled past in
the log, but no totals by context had been made. The result is also reported on the original 79.

## Fifth run: is it only Gemini Helium at high effort? Written before any call for it

The selection test of the second round, same 140 commits, list, measure and rule, with:
- `gemini-helium-low`: the same model thinking less. If its lead over the ranker is much smaller, thinking matters.
- `gemini-4-hydrogen-high`: a second strong model.
No wrong-issue control, to save quota. Go for a model if model minus ranker is wholly above zero.

**Added before any call to it: a model from another company.** `devstral-small-2:24b` (Mistral, open weights, published December 2025),
run locally through Ollama at its default quantisation, temperature 0. Same 140 commits, list, measure and rule, no wrong-issue control. Commits dated
January 2026 or later are newer than its weights, so for those memory is ruled out; that split is reported. It is a mid-sized model:
a stop would not show that pull needs Gemini, only that this model is not enough.

**Added later, on 31 December 2026, after the Gemini Helium low result was known and before any call to it: a small model from a fourth company.**
`llama3.1:8b` (Meta, open weights), run locally in the same way with a 12,288-token window. Its training data ends in December 2023, so every
commit it is tested on after that date is new to it. Expected result: a stop, like the two other small local models. It is here to show whether small
models fail in general or only the two Qwen models do, and it does not count towards the claim that pull works.

## Sixth run: more repositories. Written on 1 January 2027, after the fourth run's result and before any test or model run on these repositories

The fourth run showed no difference between pull and push (−6.0, −15.5 to +3.6) on two repositories. Does that hold elsewhere?

**Repositories.** `extend.py` goes on down the same two star lists, with the same rules for licence, size, age and kind, and counts commits that are
linked to an issue, change source and test files, and are dated April 2026 or later, so newer than the writer's published knowledge cutoff. What it
found is in `data/extend.tsv`; that count was known when this was written. In star order, a repository is taken when it has at least 25 such commits
and at least 8 that pass every check below, until there are six Python and six Go ones. Those passed over are listed with the reason.

**Commits.** Newest first within the 520 newest the replay accepts, up to 10 per repository, that
1. have a needed definition on the 1,000-token list that is not in the base, as in the second round;
2. have at least one test that fails twice before and passes twice after the real change, as in the fourth run, with the repository's tests run offline;
3. have a test diff of at most 24,000 characters.
One environment is built per repository. A test that cannot run offline or in it counts for nothing. A crash of the test tool itself is
looked into and repaired before the commit is left out, which the fourth run got wrong at first.

**Runs.** As the fourth run: `gemini-helium-high` chooses from the list, then writes the change from its own choices (pull) or from packed push at the
same token count; same prompts, same one retry, same scoring. The ranker's context is left out to save quota. Repositories take turns, so that a pause
does not leave some of them out. Up to 240 written changes, more than one week of the account's quota, so there will be a pause.

**Primary.** Solved, pull minus push, on the new commits only; 95% interval from 10,000 resamples of commits within repository; exact McNemar test.
Read by the fourth run's rule. **Also reported:** the same with whole repositories resampled; the same pooled with the fourth run's 84 commits, which is
not independent of the result that prompted this run; each repository; and model minus learned ranker on the choice itself.

**What it can show.** With the spread seen in the fourth run, 120 commits detect a difference of about 12 points four times out of five, and all 204 about
9 points. "No difference shown" will again not mean "equal".

**One look.** Results by context are compared once, when every run is in. No repository or commit is added or dropped after the first written change,
except for a fault of the test tool, which is then reported.

**Set up on 1 January, before the first model call.** The rules above gave, in star order, CowAgent, manim, maigret, black, poetry and gpt-researcher
(Python), and caddy, memos, bubbletea, Xray-core, compose and ntfy (Go), 10 commits each: 120. The commits tried, kept and passed over are in
`data/solve6.json`. Faults of our own setup were found by reading the logs of rejected commits, and repaired before choosing:
- older commits of manim, poetry, maigret and gpt-researcher need packages that their newest versions have dropped;
- older commits of black need pytest 8, and its formatting tests are example files read by `tests/test_format.py`, which is now run when one changes;
- ntfy embeds two files that its Makefile creates empty before testing.

Every test run, in all repositories, is now limited to 8 GB of memory: one caddy commit repairs a loop that fills it, and testing the code before that
commit brought the machine down. Two recorded commits of the fourth run were checked again and gave the same result with the changed script.
Here the wrong-issue control is left out, and a verdict, once reached, is kept and not tested again after a pause.
