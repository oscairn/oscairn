<!-- trail:start -->
## Trail — repo context graph

This repo is indexed in `.trail/cache/`: small linked markdown nodes that explain each
system and carry exact file:line spans, kept in sync with the code through git.

For ANY task here — understanding how something works, finding where code lives,
or scoping a change — get context from the graph before grepping or opening
source files. Re-ask freely (it's cheap) and reuse literal identifiers you
already have (symbol, error string, file name) as the query. New to this repo?
Run `trail map` first — a token-budgeted orientation (dir clusters, hubs,
hotspots), no LLM, no key.

- Run `trail ask "<your question>" --source` → ranked nodes with the relevant
  code spans inlined (each hit's ≤8-line crux by default; `--full` for whole
  definitions when the crux isn't enough). Match the tool to the task shape:
  for understanding or editing, the top node IS the answer — cite its
  `covers:` file:line spans and edit straight from `--source`. For
  exhaustive tasks ("every occurrence / every caller of this pattern"), ranked
  results are top-N, not complete — run `trail grep "<literal>"` instead
  (exhaustive over indexed files, grouped by enclosing symbol), falling back
  to raw `grep -rn` only for unindexed files.
- `trail skeleton <file>` → every definition's signature + span, ~10× cheaper
  than reading the file; use it to skim an API surface.
- `trail callers <symbol>` gives precomputed, exact edges — who calls this.
  Add `--direction out` for what it calls, or `--depth N` to walk
  transitively for the full blast radius. For structural questions, skip
  ranking and use this directly.
- Or browse: `.trail/cache/INDEX.md` lists every node; follow the links.
- Monorepos and folders of multiple repos rank fairly across sub-projects —
  hits carry `[scope/]` labels naming which one they're from. Narrow with
  `trail ask "<task>" --in <scope>/` once you know where you're working.

If a returned span is truncated ("+N more lines"), open the file at that exact
range before finalizing. Only open source files when a node genuinely lacks a
needed detail, and then at the exact file:line the node points to — never
re-read whole files.

After big code changes, refresh the graph with `trail build` (deterministic,
no API key, $0).
<!-- trail:end -->

## Working rules

These hold for every agent and contributor in this repository and the plugin repositories. The
owner decided each one; do not work around them.

Git and pull requests:
- Every commit carries a plain issue reference such as `(#23)`, never a closing keyword. No
  attribution lines (Co-Authored-By, session trailers) in commits, pull requests or issues.
- Never `git stash` (the stash is shared by every worktree), never force-push, never
  `gh pr merge --admin`.
- Before committing and before merging, `git diff --stat origin/main...HEAD` shows only the
  task's files. Read every deleted line. A branch that reverts recently merged work is a stop.
- A change that reaches a device needs a passing device build before the merge counts. Read CI
  after every push.
- Merge reviewed work as one batch pull request with one CI run, not a chain of single pull
  requests. CI runs about 20 jobs at once, and each merge makes every later branch run again.
- Worktrees go under `.claude/worktrees`, not `/tmp` (recorded test vectors hold paths). Remove a
  worktree as soon as its pull request merges or its work is done.

Issues:
- An issue is kept up to date with its work, in the same job: what changed, what is left, the
  board Status, closed when its done-when is met. Work is not done until its issue says so.
- New work found along the way becomes an issue.
- A decision only the owner can make: ask in a comment, add `needs-owner` and assign the owner.
- #288 tracks the first public release. Edit the Status section of its description in place;
  do not add status comments.

Code, tests and docs:
- American spelling everywhere (JUCE's British API names excepted).
- Every plugin documents each parameter, model field and hidden setting, with a test that fails
  when the docs drift from the code.
- A plugin's version moves with every change to its binary. File formats may change freely
  until the first public release.
- Prove a new test can fail: break the code on purpose, watch the test fail, restore it. A test
  that replaces a deleted one runs where the old one ran (ctest, so CI).
- A differential compares every output at full precision against the real reference, not
  re-run pass or fail checks.
- Real-time code allocates nothing and takes no locks. Leave no debug prints.
- Input from outside (files, packages, device data) is hostile: no panic, limits enforced.
- Support for hardware a product lacks is compiled out, with a graceful fallback at run time.

Product principles:
- A performance instrument never glitches its audio: shed voices under load rather than drop
  audio, and keep audio and UI apart.
- Every action works without touch, by buttons, encoders and the dial.
- An expected wait shows a calm loading indicator; warnings are only for real faults.
- No DRM and no sharing restrictions; exports carry everything they need.
- New components are written in Rust.
