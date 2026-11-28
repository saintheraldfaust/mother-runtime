CREATE TABLE verification_runs (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    task_id TEXT NOT NULL REFERENCES tasks(id),
    project_id TEXT NOT NULL REFERENCES projects(id),
    execution_id TEXT NOT NULL REFERENCES worker_executions(id),
    task_revision INTEGER NOT NULL,
    worker_revision INTEGER NOT NULL,
    command TEXT NOT NULL CHECK(json_valid(command)),
    status TEXT NOT NULL CHECK(status IN ('running','passed','failed','timed_out','cancelled','stale','lost')),
    revision INTEGER NOT NULL CHECK(revision>=1),
    supervisor_pid INTEGER NOT NULL CHECK(supervisor_pid>1),
    pid INTEGER CHECK(pid IS NULL OR pid>1),
    snapshot_before TEXT NOT NULL CHECK(json_valid(snapshot_before)),
    snapshot_after TEXT CHECK(snapshot_after IS NULL OR json_valid(snapshot_after)),
    exit_code INTEGER,
    logs TEXT CHECK(logs IS NULL OR json_valid(logs)),
    detail TEXT,
    created_at TEXT NOT NULL DEFAULT(strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    ended_at TEXT
);
CREATE UNIQUE INDEX verification_active_task ON verification_runs(task_id) WHERE status='running';
CREATE INDEX verification_by_task ON verification_runs(task_id,sequence);
CREATE INDEX verification_by_execution ON verification_runs(execution_id,sequence);
CREATE TABLE verification_events (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    verification_id TEXT NOT NULL REFERENCES verification_runs(id),
    revision INTEGER NOT NULL,
    action TEXT NOT NULL,
    details TEXT NOT NULL CHECK(json_valid(details)),
    created_at TEXT NOT NULL DEFAULT(strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX verification_events_by_run ON verification_events(verification_id,sequence);
CREATE TRIGGER verification_events_no_update BEFORE UPDATE ON verification_events BEGIN
    SELECT RAISE(ABORT,'verification events are immutable');
END;
CREATE TRIGGER verification_events_no_delete BEFORE DELETE ON verification_events BEGIN
    SELECT RAISE(ABORT,'verification events are immutable');
END;
PRAGMA user_version=12;
