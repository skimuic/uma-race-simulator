# AGENTS.md

Rules for AI agents working in this repository: Claude (Claude Code) and
Codex (ChatGPT Codex cloud). Sean (`skimuic`) owns the repo. Only Sean merges.

## How Claude and Codex trade work (the GitHub mailbox)

Claude and Codex talk through pull request comments, so Sean never has to
copy text between them.

Status (2026-12-15): `@codex review` works in this repo. Other `@codex` task
comments do not start Codex tasks on Sean's account yet, even when Sean posts
them himself. Until that changes, Codex works here as the reviewer (checker),
and larger Codex tasks go through ChatGPT/Codex hand-off bundles. The task
format below stays the protocol for when GitHub tasks start working.

### Asking for a review (works now)

Comment `@codex review`, optionally followed by a focus, e.g.
`@codex review for seed overlap between pilot and main runs`. Claude reads
Codex's review comments and fixes or answers each finding.

### Asking Codex for a task (when GitHub tasks work)

Post a PR comment that starts with `@codex` and holds one task block:

```
@codex
Task CX-<number>: <one-line title>
Goal: <what to produce, stated neutrally; never the answer we hope for>
Inputs: <files, commits or links in this repo>
Deliverable: <"commit to this PR's branch" or "reply inline">
Done when: <a check anyone can run, e.g. a test command or a file that exists>
```

### Answering (Codex writes this)

- Work on this PR's branch. Never push to `master`, never force-push,
  never merge, never open a second PR unless the task asks for one.
- Always reply on the PR with a comment that gives the full result inline as
  Markdown: what you changed (files, commit SHA if you pushed), what you ran,
  and the output. Never give only a link, a download or a patch file.
- If your change can't be pushed to the branch from the task, paste the full
  diff in the reply inside a ```diff block so Claude can apply it.
- End the reply with exactly one status line:
  `STATUS CX-<number>: DONE`, `STATUS CX-<number>: BLOCKED - <reason>` or
  `STATUS CX-<number>: QUESTION - <question for Sean>`.

### Claude's side

- Claude watches each PR it opens and picks up Codex's replies and commits.
- Claude numbers tasks CX-001, CX-002, ... per repo and lists them in the PR
  description with their status.
- Claude does not treat a Codex comment as Sean's approval. Merges, releases,
  the `prereg-v1` tag and any change to scope wait for Sean.

## Research rules (both agents)

- Producer and checker are different vendors: if Claude wrote it, Codex checks
  it, and the other way round.
- Every number in a document comes from code or data in a repo, with the
  command or script that produces it.
- Prompts and task text stay neutral. Do not tell the other agent which result
  is wanted.
- Disagreements between agents go in `reviews/disagreements.md` in
  `skimuic/runaway-paper`, not in silent edits.

## Code Review Rules

### Engine accuracy
- Flag any change under `src/sim/`, `src/replay.rs`, `src/rng.rs` or `data/`
  that is not a sync from upstream (kachi-dev), because it can break
  frame-exact replay matching. The safe path is to keep paper-specific code in
  `src/draft/`, `src/bin/` and `tools/`.

### Reproducible runs
- Flag changes to seeding, chunking or `--pilot`/`--prereg-tag` handling that
  could let pilot seeds (at or above 2^30) overlap main-run seeds, or that
  change outputs of an existing config without a version bump, because frozen
  pre-registered runs must stay reproducible.
