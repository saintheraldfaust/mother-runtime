# Terminal interface

Project registration, task forms and Codex start/stop controls pass the current
regression suite and scripted terminal workflows using a fake Codex executable
and real local check commands.
The real landing-page workflow in VS Code remains to be exercised.

From the repository root:

```sh
cargo build --locked
./target/debug/motherctl ui
```

The command initializes private state and starts the canonical service when needed.
The default data directory is `~/.mother`; `--data-dir PATH` selects another private
directory. Quitting leaves the service running. `motherctl serve` remains available
for foreground operation. There is no login-time service installation.

## Register a project

Press **a**, enter a name and the absolute path to an existing project directory,
then press **Ctrl-S**. Registration preserves the directory's files and Git history.
The new project becomes selected after the service refreshes.

Use **p** to cycle registered projects. Registration does not initialize Git or
configure the project's Codex MCP connection. Use `motherctl setup-codex` from that
project directory when you also want to access Mother through Codex in VS Code.

## Create and prepare a task

Press **n** in the selected project. Supply a title and implementation objective.
Optional acceptance criteria describe desired behavior, one per line: for example,
"Works on mobile" or "Includes a contact section." The agent inspects the repository
and chooses the implementation files. No filenames are required.

Press **Ctrl-O** to reveal optional advanced fields. File constraints specify known
repository-relative paths only when needed. Dependencies are existing task IDs, one
per line. Both fields can remain empty. Hidden advanced settings retain any values
you have explicitly entered; toggling their visibility does not clear them.

Use Tab / Shift-Tab to move between fields. Enter inserts a newline in multiline
fields and advances other fields. Arrow keys, Home, End, Backspace and Delete edit
text; Ctrl-U clears the current field. Bracketed paste accepts multiline content.
Ctrl-S submits; Esc closes an unsubmitted form.

Tasks start in `created`. Select the task in Tasks and press **t** to review and
confirm its readiness transitions. The runtime enforces dependencies and current
task revisions. Preparing a task neither starts execution nor approves its result.
Failed or blocked tasks can be triaged through this control before retrying.

New task submissions retain their retry key until edited. Editing creates a new
key. A failed or uncertain submission leaves the form available for retry. Readiness
transitions also retain per-step keys, so a retry does not repeat a successful first
transition. State conflicts require reviewing the current task before proceeding.

## Start and stop Codex

Select a `ready` task in Tasks and press **r**. Review the timeout, step limit and
optional model, then press Ctrl-S. This explicitly starts a Codex supervisor using
the existing host login and subscription. No new login is performed.

The repository must already contain an initial Git commit. Codex starts from that
committed HEAD in a separate worktree; uncommitted files are not copied. The task
objective, behavioral criteria and any optional file constraints form the worker brief. The worker does not automatically
receive every stored project context item or persona policy.

Workers shows process status, usage metadata, the retained worktree and observed
files, including artifacts discovered after the agent chooses its paths. A successful run leaves its task `awaiting_input`. Inspect and integrate
changes separately. After checks and explicit assessments, i can apply reviewed
files as unstaged edits; it does not certify software correctness.

To stop a running worker launched by this dashboard session, select it in Workers
and press **s**, then confirm. The dashboard signals its owned supervisor child;
it never signals a PID taken from a stored execution record. The supervisor stops
its worker process group and records the outcome. A stopped process is `killed`,
its task becomes `failed`, and the worktree is retained. A stop request is not
presented as completed termination before that result is observed.

Workers started elsewhere or detached by an earlier dashboard session remain
readable but cannot be stopped from a new session through this control. Existing
CLI abandonment and cleanup procedures still apply to crashed supervisors.

Press q and confirm to leave the dashboard. Running supervisors continue in separate
process groups with private file output. Stop them first if you intend to end their
execution. The runtime also remains running.

## Controls and state

| Key | Action |
| --- | --- |
| a | Register an existing project directory |
| n | Create a task in the selected project |
| t | Confirm readiness transitions for the selected task |
| r | Configure and start Codex for a ready task |
| s | Stop an owned worker or cancel an owned check, depending on the view |
| v | Discover and review checks for retained worker output |
| e | Assess a criterion against retained output and current check evidence |
| i | Preview and apply assessed output as unstaged project changes |
| c (Integrations) | Confirm evidence-gated task completion |
| u (Integrations) | Resume or roll back an interrupted integration |
| Ctrl-O (task form) | Show / hide advanced file constraints and dependency fields |
| Tab / Right, Shift-Tab / Left | Next / previous view |
| 1–9, 0 | Select a view (8 Checks; 9 Reviews; 0 Integrations) |
| Up / Down | Select a record |
| j / k | Scroll details |
| p | Cycle projects |
| q / Esc / Ctrl-C | Open the quit confirmation |

Views show project overview, tasks, workers, personas, handoff metadata, global
GitHub account metadata, activity, command checks, output assessments and integration records. Task details include the selected task's
objective. Lists follow service cursors up to 1,000 records per collection.

Reads and mutations run outside the terminal event loop. The TUI uses canonical
IPC operations and the existing CLI supervisor, never a separate database writer.
If reads fail, the last successful snapshot is marked OFFLINE / STALE and project,
task and launch actions are disabled. Individual reads do not form an atomic snapshot.
Submitted control characters are removed before display; raw model transcripts and
authentication values are not shown.

`motherctl ui --once` prints one live overview without a TTY or mutation controls.

Arbitrary behavioral criteria are not automatically verified.
Worker output and discovered file hashes do not satisfy them automatically. A task
with no file constraints cannot complete through an empty file-evidence check.

## Check worker output

Select a task with retained output, a worker in Workers, or an existing record in
Checks, then press **v**. Discovery reads the project's check declarations without
executing them. A pending discovery dialog prevents its asynchronous result from
replacing another form you are editing. If no checks exist, the dialog says so;
there is no fabricated successful result. Ask the coding agent to provide appropriate
project scripts or `mother-checks.json` when needed.

Choose a discovered check name and timeout. The command review shows each exact
argument as a JSON string. Ctrl-Up / Ctrl-Down scrolls long commands. Press Ctrl-S
only after reviewing the command; it runs project code under your OS-user authority,
not in an OS sandbox. Source, command-digest and task-revision checks reject a plan
that changed after you reviewed it.

The **Checks** view (8) shows persisted process results. Selecting a finalized
record rechecks covered source freshness. A historical passed command may now be
stale; status and freshness remain distinct. Log paths, hashes and truncation
metadata are shown, while raw output stays in private runtime files. No result is
presented as behavioral acceptance, independent review or task completion.

Select a running check and press s to request cancellation of a supervisor owned
by the current dashboard session. Cancellation is reported only after the process
exits and its result is recorded. Quitting detaches active check supervisors; they
continue. A new dashboard can read those results but cannot cancel detached checks
by trusting a stored PID. Use the documented lost-supervision procedure if required.


## Assess output

Press **e** on a task with retained output, a worker, check or review. Assess the
objective (index 0) and textual criteria individually, attach a listed current
passing check and give an explicit reason. Rejecting can omit check evidence.
Ctrl-S records a revision/source-bound local operator decision. **Reviews (9)**
shows decisions, replacements and freshness. Recording an assessment does not
complete the task or integrate files. See [output assessments](REVIEWS.md).


## Integrate and complete

Press **i** to review the destination and file changes, then Enter or Ctrl-S to
apply them. **Integrations (0)** shows durable status/history and result freshness.
Files remain unstaged. **c** explicitly completes an applied task after rechecking
current assessments, command evidence, source, target and optional file constraints.
Independent-review gates remain enforced. **u** opens recovery for unfinished
operations. See [integration and recovery](INTEGRATION.md) for preconditions,
conflict handling and journal limits.
