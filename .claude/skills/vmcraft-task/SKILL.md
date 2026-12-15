---
name: vmcraft-task
description: The routine for finishing one vmcraft task (an id such as M7.3 or HW.2 from plan/execution-plan.md) - quality gate, real tests, plan docs, one commit, CI. Use when implementing, finishing or committing a vmcraft task, or when the user says "go" for the next task.
---

# Finishing a vmcraft task

One task id per commit. The task list is `plan/execution-plan.md`; work the next task that
isn't marked done unless the user names another. CLAUDE.md's rules apply throughout (no
`unsafe`, no `unwrap`/`expect`/`panic!`/indexing outside tests, secrets only in the
keyring, everything is a command, hostile input).

## 1. Build it

- Every user-visible action is an engine command (id, label, parameters, enabled check,
  tests) in `crates/engine/src/commands/`. The UI only runs commands through its
  `Backend`; it never does the work itself.
- Commands that change a VM must be refused while a job runs on it (the `busy()` guard in
  `commands/mod.rs`); read-only commands go in `READS_ONLY`. Long work runs as a job
  (`engine::jobs`): progress through `Ticket::progress` (stop when it returns false), and
  anything that touches the engine afterwards in an `Outcome::Finish` closure.
- Tests never touch the user's real library, config, keyring or image cache: use a
  `TempDir`, `Host::empty(..)`, `host.library` in the temp folder and
  `Secrets::Folder(..)`. Namespace tests never touch the host's network.
- Test files start with
  `#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]`.
- Anything that needs QEMU, images or a real guest is an `#[ignore = "needs ..."]` test
  that skips (with a message) when its `VMCRAFT_TEST_*` setting is unset. See the
  `vmcraft-real-tests` skill.

## 2. Quality gate

```bash
cargo fmt --all
cargo xtask ci
```

`cargo xtask ci` runs formatting check, clippy (`-D warnings`, all targets), all tests,
the asset check, the layering check, cargo-deny and the wasm build. It must pass before
committing. Don't widen `deny.toml` to make it pass without asking the user.

Clippy denies `indexing_slicing`: use `.get()`, `.first()`, `.last()`, iterators.

## 3. Real tests

Run the ignored tests in the background (they take several minutes) and sum the
results, as described in the `vmcraft-real-tests` skill. All must pass; a known flaky
network check may be rerun once, and say so in the report.

## 4. Docs

Update, in the same commit:

- `plan/execution-plan.md`: the task's row gets "Done <d Mon yyyy> (...)" with a short
  note of what was verified.
- `plan/status.md`: the header line and a row for the task.
- `plan/architecture.md`: when the task adds a crate, module, command family or
  on-disk format.
- `CLAUDE.md`: the **Status** line, and a row in "Decisions so far" when the user made a
  decision during the task (with the date).
- `ROADMAP.md`: when a milestone finishes.

Write dates as "13 Dec 2026". Use the user's decisions verbatim in spirit; don't
invent decisions.

## 5. Commit and push

Work is committed directly on `main` ("merge" means push).

```bash
git add -A
git commit -F - <<'EOF'
M7.3: <what the task does, in plain words>

<why and what changed, wrapped at 72 columns>

Co-Authored-By: <the attribution line the session gives>
EOF
git push
```

Check `git status` first: nothing outside the task, no secrets, no local paths.
gitleaks runs in CI: never put identifiers containing "key" on the same line as a long
literal value.

## 6. CI

Watch the run for the pushed commit in the background:

```bash
sha=$(git rev-parse --short HEAD)
for i in $(seq 30); do
  id=$(gh run list --limit 5 --json databaseId,headSha \
       -q ".[]|select(.headSha|startswith(\"$sha\"))|.databaseId" | head -1)
  [ -n "$id" ] && break; sleep 10
done
gh run watch "$id" --exit-status >/dev/null 2>&1
gh run view "$id" --json conclusion,jobs -q '.conclusion, (.jobs[]|.name+": "+.conclusion)'
```

Jobs: `ci`, `qemu`, `secrets`. If one fails, read its log (`gh run view <id> --log-failed`),
fix it as its own commit, and say so.

## 7. Report

Tell the user what the task does in user terms, what was verified (gate, counts of
real tests passed and failed, CI result) and what is next. Don't start the next task
until the user says go.
