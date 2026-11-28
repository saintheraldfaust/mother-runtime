CREATE TABLE output_reviews (
 sequence INTEGER PRIMARY KEY AUTOINCREMENT,
 id TEXT NOT NULL UNIQUE,
 task_id TEXT NOT NULL REFERENCES tasks(id),
 project_id TEXT NOT NULL REFERENCES projects(id),
 execution_id TEXT NOT NULL REFERENCES worker_executions(id),
 task_revision INTEGER NOT NULL,
 worker_revision INTEGER NOT NULL,
 snapshot_digest TEXT NOT NULL,
 criterion_index INTEGER NOT NULL,
 criterion TEXT NOT NULL,
 decision TEXT NOT NULL CHECK(decision IN ('accept','reject')),
 reason TEXT NOT NULL,
 verification_ids TEXT NOT NULL,
 supersedes TEXT REFERENCES output_reviews(id),
 created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX output_review_criterion ON output_reviews(task_id,criterion_index,sequence);
CREATE TRIGGER output_reviews_no_update BEFORE UPDATE ON output_reviews BEGIN SELECT RAISE(ABORT,'reviews are immutable'); END;
CREATE TRIGGER output_reviews_no_delete BEFORE DELETE ON output_reviews BEGIN SELECT RAISE(ABORT,'reviews are immutable'); END;
PRAGMA user_version = 13;
