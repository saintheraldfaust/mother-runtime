CREATE TABLE integrations (
 sequence INTEGER PRIMARY KEY AUTOINCREMENT,
 id TEXT NOT NULL UNIQUE,
 task_id TEXT NOT NULL REFERENCES tasks(id),
 project_id TEXT NOT NULL REFERENCES projects(id),
 execution_id TEXT NOT NULL REFERENCES worker_executions(id),
 plan TEXT NOT NULL,
 plan_digest TEXT NOT NULL,
 status TEXT NOT NULL CHECK(status IN ('prepared','applying','applied','needs_recovery','rolled_back','completed')),
 revision INTEGER NOT NULL,
 created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
 updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE UNIQUE INDEX one_pending_integration_per_project ON integrations(project_id) WHERE status IN ('prepared','applying','needs_recovery');
CREATE TABLE integration_events (
 sequence INTEGER PRIMARY KEY AUTOINCREMENT,
 integration_id TEXT NOT NULL REFERENCES integrations(id),
 status TEXT NOT NULL,
 revision INTEGER NOT NULL,
 request_id TEXT NOT NULL,
 created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE TRIGGER integration_events_no_update BEFORE UPDATE ON integration_events BEGIN SELECT RAISE(ABORT,'integration history is immutable'); END;
CREATE TRIGGER integration_events_no_delete BEFORE DELETE ON integration_events BEGIN SELECT RAISE(ABORT,'integration history is immutable'); END;
PRAGMA user_version=14;
