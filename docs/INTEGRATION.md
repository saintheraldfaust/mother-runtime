# Integrating reviewed output

Mother applies assessed worker output to the registered project as unstaged file
changes. It retains a private before/after image journal and durable lifecycle
records. It does not create a commit, stage files, move HEAD, merge branches or push
the project. Task completion is a separate explicit operation.

## Terminal workflow

1. Finish the worker, run appropriate checks with **v**, inspect the retained
   output and assess the objective and each textual criterion with **e**.
2. Press **i** from the selected task, worker, check, review or integration. Review
   the destination, original base, source digest and file additions/modifications/
   deletions. Ctrl-Up / Ctrl-Down scrolls. Opening this preview writes nothing.
3. Press Enter or Ctrl-S to prepare the journal and apply the reviewed files.
4. **Integrations (0)** shows status, plan, the latest 100 lifecycle events and current project
   result. Inspect the project files in VS Code. They remain unstaged.
5. Press **c** on the applied record to explicitly complete its task. The service
   rechecks evidence before recording completion. Commit project changes separately
   using the project's normal workflow.

File paths come from the worker's actual Git changes and source observations;
users do not supply expected filenames. Completion records the scope of local
operator assessments and observed integration. It does not certify arbitrary
behavioral correctness, authenticate a human or establish independent review.

## Preconditions

The project must be its canonical Git worktree root with committed HEAD matching
this worker's original base. Its index and checkout must be clean when preparing
and beginning integration. New project commits require regenerating work against
the new base. Mother refuses assume-unchanged / skip-worktree index entries.
No automatic merge, stash, reset or conflict resolution is performed.

All textual criteria and the objective need current explicit acceptances with
passing command references from this execution. Source, task/worker revisions and
assessment IDs must remain unchanged. Project workers and checks must be inactive
and lost supervision reconciled. A prepared/applying/unresolved integration blocks
other worker leases, checks, assessments, task transitions/checkpoints and worktree
cleanup in that project until resolved.

The planned project result must match the complete covered source snapshot that
was checked and assessed. Integration refuses changed paths outside that scope,
protected operational paths, symlinks, hard links, special files, occupied addition
paths, and file/directory type transitions. It retains the existing source limits:
256 files, 4 MiB per file and 16 MiB total, with documented dependency/output
exclusions. Ignored inputs that make the two source scopes differ require manual
reconciliation; they are not silently copied. See [snapshot scope](VERIFICATION.md).

Existing read/write permission bits are preserved; executable bits follow the
reviewed source. New files do not acquire group/other write permissions. Before/after
modes are retained in the plan. All target path components are opened without
following symlinks. Additions refuse an occupied destination name; replacements
use a temporary file and same-directory rename. Each completed write and parent
directory is synced. These are bounded observations under the same-UID trust
boundary, not isolation from hostile concurrent filesystem edits.

## CLI and MCP

```sh
motherctl integrations preview --execution EXECUTION_ID
motherctl --request-id APPLY_REQUEST_ID integrations apply \
  --execution EXECUTION_ID --expected-plan-digest PLAN_DIGEST
motherctl integrations inspect --integration INTEGRATION_ID
motherctl integrations list --task TASK_ID
motherctl --request-id COMPLETE_REQUEST_ID integrations complete \
  --integration INTEGRATION_ID --expected-revision REVISION
```

Use the digest from the reviewed preview. Keep the same request ID and payload for
uncertain retries. Prepare, begin and apply have separate stable retry keys; replay
does not repeat a committed file operation. Inspect rechecks current project
content, HEAD and index separately from historical status. Collection reads do not
recheck freshness. No private image contents are returned through IPC.

MCP exposes only `mother_integration_get` (`integration_id`) and
`mother_integrations_list` (optional `project_id`, `task_id`, `after`, `limit`). It
has no integration, recovery or completion write tool. Same-UID IPC clients retain
local operator authority; interface restrictions do not authenticate a person.

Git inspection uses fixed, bounded read-only subcommands, disables external diff
and text conversion, clears inherited Git redirection, and sets optional locking
off. Git index and ref writes are outside this implementation. See the official
[status](https://git-scm.com/docs/git-status),
[diff](https://git-scm.com/docs/git-diff) and
[ls-files](https://git-scm.com/docs/git-ls-files) interfaces.

## Interrupted application and recovery

The journal is retained privately under the runtime's `integrations/ID/` directory.
A `prepared` record is durable before `begin` records `applying`; only then can
project writes start. Filesystem writes and a SQLite commit are not one atomic
transaction. A crash or failed final audit may leave some files applied while the
durable record remains `applying`. Detected errors record `needs_recovery`.

Inspect the record and preserve any conflicting user edits before reconciliation.
In the TUI press **u** and choose `resume` or `rollback`, or use:

```sh
motherctl integrations recover --integration INTEGRATION_ID --expected-revision REVISION
motherctl integrations recover --integration INTEGRATION_ID --expected-revision REVISION --rollback
```

Resume accepts only stored before/after images and still-current assessments and
source. Rollback restores only touched paths that match a retained image, preserving
unrelated edits; it requires unchanged project HEAD/branch and no staged changes.
Cancelling a merely prepared record writes no project files. Detected divergent
content or permissions block recovery instead of being overwritten. There is no
force overwrite. A crash inside a single-file write may leave a `.mother-apply-*`
temporary file; preserve and inspect it against the journal before manual cleanup.
Empty directories created during application may remain after rollback.

Private images remain retained for recovery; automatic orphan cleanup, image
retention policy and rollback of an already finalized integration are not implemented.
Do not delete journals or retained worktrees while recovery is pending.

## Completion boundary

Completion requires `applied`, an `awaiting_input` task at its reviewed revision,
current original assessments/checks/source, a matching project result and original
HEAD/branch, an unchanged index, completed dependencies, and satisfied optional file
constraints. Tasks requiring independent review remain blocked. Local operator
assessment is not substituted for that gate.

The dedicated integration-completion operation records the task's transition,
evidence, integration status, project revision, audit and retry response together.
It allows `awaiting_input` to become `completed` only through this evidence path;
the generic host-tracked task transition API and legacy file completion remain
unchanged. Later edits do not rewrite historical completion; inspect the integration
for current project freshness. Independent review, authenticated human approval,
post-integration command execution, branch reconciliation and browser certification
remain separate work.
