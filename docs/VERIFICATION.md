# Verification evidence

Mother stores revision-bound command-check records for retained worker output.
A record identifies the task, worker execution, command and arguments, timeout,
source snapshot, process observation and private log digests. A passing command
is separate from behavioral acceptance, independent review and task completion.

## Current implementation

Schema 12 adds verification runs and immutable lifecycle events. Canonical IPC
operations preview a source snapshot, start a check record, attach a process,
finalize its outcome and explicitly abandon lost supervision. These operations
share the runtime transaction, audit and retry-key boundary. The runtime itself
does not execute commands. CLI execution and user-facing controls follow in the
next implementation step; records alone do not prove that a command ran.

At most one check per task and four checks globally may remain running. Active
checks block a new worker lease and worktree cleanup. Start requires the task and
worker revisions and snapshot digest that were reviewed. Finish records passed,
failed, timed_out, cancelled or stale; abandonment records lost without signaling
an unverified PID. Historical results remain readable after later source changes.

## Source snapshots and freshness

The snapshot covers real, singly linked UTF-8 source files under the retained
worktree, with a maximum of 256 files, 2,048 directory entries and 16 levels.
Individual and aggregate reads retain the existing 4 MiB / 16 MiB file-observation
limits. Symlinks, hard links, special files and unstable directory traversal fail
closed. This is a bounded point-in-time observation, not hostile-process isolation
or an atomic filesystem snapshot.

The explicit excluded directory names are `.git`, `node_modules`, `target`, `dist`,
`build`, `.next`, `.nuxt`, `.venv`, `venv`, `__pycache__`, `.cache`, `.mother`,
`.codex`, `.claude`, `.idea` and `.vscode`. `.git` metadata and `.DS_Store` files are
also excluded. Dependencies, generated output and host tooling are not fingerprinted.
The snapshot records file paths, executable flags, sizes and hashes, never contents.

If covered inputs or relevant revisions differ after a zero exit, the result is
stale rather than passed. Inspecting a finalized record rechecks current source and
reports freshness separately from its historical outcome. Collection reads do not
rehash each historical record; their freshness is explicitly not_rechecked.

## Logs and trust

Each stream has a private 64 KiB retained log. The runtime reads those files and
records their size and SHA-256 at finalization; API reads expose metadata, not raw
output. Log text may contain sensitive operational information and must remain
under private runtime state. No transcript is published.

Current clients share local-operator authority. Process IDs and CLI result payloads
do not authenticate a person or establish independent review. No verification
record grants permissions or automatically satisfies natural-language criteria.
