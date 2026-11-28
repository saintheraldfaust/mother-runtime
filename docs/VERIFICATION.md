# Verification evidence

Mother stores revision-bound command-check records for retained worker output.
A record identifies the task, worker execution, command and arguments, timeout,
source snapshot, process observation and private log digests. A passing command
is separate from behavioral acceptance, independent review and task completion.

## Run a project check

Use a retained worker execution ID:

```sh
motherctl checks discover --execution EXECUTION_ID
motherctl checks run --execution EXECUTION_ID --name test
motherctl checks inspect --check VERIFICATION_ID
motherctl checks list --execution EXECUTION_ID
```

Discovery executes no project code. It reads `mother-checks.json` when present;
otherwise it detects actual test/build/lint/typecheck scripts in `package.json`, or
`cargo test --locked` for a Cargo project. JavaScript package-manager selection uses
the project lockfile, falling back to npm. The selected tools must be installed.
No dependency installation is performed automatically.

The coding agent can declare checks using normal project scripts or the
[optional manifest](../examples/mother-checks.json). Users need not predict commands
or filenames. Projects without declared checks receive an empty discovery result,
never a synthetic success. Read the proposed command before explicitly running it:
project scripts run code under the local OS user's authority.

Advanced callers can supply a program and arguments after `--`:

```sh
motherctl checks run --execution EXECUTION_ID --timeout-seconds 120 -- python3 -m unittest discover
```

Mother passes argument vectors directly rather than constructing a shell string.
A deliberately selected shell or package script may itself interpret code; this
is not a sandbox. Check execution uses the CLI supervisor, including when launched
from the TUI. MCP exposes
`mother_verifications_list`, `mother_verification_get` and the
`mother://verifications/{verification_id}` resource as reads, with no command runner.

The CLI runs each check in a separate process group in the retained worktree,
limits its elapsed time, drains bounded stdout/stderr and handles SIGTERM/SIGINT.
It terminates lingering group members before reading final logs. Zero exits pass
only when the covered source and relevant revisions remain unchanged. Failed,
stale, cancelled, timed-out or unstarted checks return CLI exit status 1.
Canonical records are written only through service IPC, retaining atomic audit
and retry semantics. A command pass never completes the task.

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

## Execution environment and recovery

The runner clears inherited environment variables, including token and SSH-agent
overrides. It supplies a private HOME, PATH, locale/temp settings, CI=1, disabled
Git prompting and disabled npm audit/fund prompts. Rust toolchain/cache paths remain
host resources so Cargo can operate. This does not isolate account credentials,
network access or the filesystem from code running as the same user. Do not put
credentials in command arguments or scripts; command metadata is persisted.

If the supervisor is lost, inspect the record and use
`motherctl checks abandon --check ID`. Existing recorded PIDs cause refusal unless
`--force` explicitly marks the record lost. Abandonment never signals stored PIDs
and does not prove the processes dead. It releases the pending check guard for
operator reconciliation. No automatic orphan reaper or cross-session cancel service
is implemented. In the TUI, v discovers and reviews checks; Checks (8) shows results and freshness.
Its cancellation controls use owned Child handles, never authority inferred from
stored PIDs. See [TUI controls](TUI.md).


Current passing checks can be attached to an explicit [criterion assessment](REVIEWS.md).
The service validates scope and freshness; the operator supplies the relevance
judgment. Recording an acceptance does not expand the check's verified scope.
