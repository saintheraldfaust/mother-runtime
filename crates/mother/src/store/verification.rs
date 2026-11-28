use super::{event, page, pagination, revision, text, workers};
use crate::{
    Error, Result, config, evidence,
    protocol::Request,
    verification::{
        self, CheckOutcome, VerificationAbandon, VerificationAttach, VerificationFinish,
        VerificationStart,
    },
};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use std::{
    io::Read,
    path::{Path, PathBuf},
};
use uuid::Uuid;

fn context(tx: &Transaction<'_>, dir: &Path, execution_id: &str) -> Result<(Value, PathBuf)> {
    let worker = workers::execution(tx, execution_id)?;
    let expected = workers::worktree_path(dir, execution_id)?;
    if worker["workspace"]["status"] != "ready"
        || worker["workspace"]["path"].as_str() != expected.to_str()
    {
        return Err(Error::Conflict(
            "verification requires the retained ready worker workspace".into(),
        ));
    }
    if worker["active"] == true
        || matches!(
            worker["process"]["status"].as_str(),
            Some("running" | "lost")
        )
    {
        return Err(Error::Conflict(
            "finish or reconcile the worker before checking its output".into(),
        ));
    }
    let active_task:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM worker_executions e LEFT JOIN worker_processes p ON p.execution_id=e.id WHERE e.task_id=?1 AND (e.status IN ('leased','running') OR p.status='running'))",[worker["task_id"].as_str().unwrap()],|r|r.get(0))?;
    if active_task {
        return Err(Error::Conflict(
            "finish or reconcile active worker attempts for this task before verification".into(),
        ));
    }
    Ok((worker, expected))
}

pub(super) fn preview(tx: &Transaction<'_>, dir: &Path, execution_id: &str) -> Result<Value> {
    let (worker, path) = context(tx, dir, execution_id)?;
    let snapshot = verification::snapshot(&path)?;
    Ok(
        json!({"execution_id":execution_id,"task_id":worker["task_id"],"project_id":worker["project_id"],"task_revision":worker["task_revision"],"worker_revision":worker["revision"],"worktree":path,"snapshot":snapshot,"excluded_directories":verification::EXCLUDED_DIRECTORIES,"authority":"local_operator","task_completion":false}),
    )
}

fn row(tx: &Transaction<'_>, id: &str) -> Result<Value> {
    tx.query_row("SELECT sequence,id,task_id,project_id,execution_id,task_revision,worker_revision,command,status,revision,supervisor_pid,pid,snapshot_before,snapshot_after,exit_code,logs,detail,created_at,ended_at FROM verification_runs WHERE id=?1",[id],|r|{
        let parse=|s:String|serde_json::from_str::<Value>(&s).map_err(|error|rusqlite::Error::FromSqlConversionFailure(0,rusqlite::types::Type::Text,Box::new(error)));
        Ok(json!({"sequence":r.get::<_,i64>(0)?,"id":r.get::<_,String>(1)?,"task_id":r.get::<_,String>(2)?,"project_id":r.get::<_,String>(3)?,"execution_id":r.get::<_,String>(4)?,"task_revision":r.get::<_,i64>(5)?,"worker_revision":r.get::<_,i64>(6)?,"command":parse(r.get(7)?)?,"status":r.get::<_,String>(8)?,"revision":r.get::<_,i64>(9)?,"supervisor_pid":r.get::<_,i64>(10)?,"pid":r.get::<_,Option<i64>>(11)?,"snapshot_before":parse(r.get(12)?)?,"snapshot_after":r.get::<_,Option<String>>(13)?.map(parse).transpose()?,"exit_code":r.get::<_,Option<i64>>(14)?,"logs":r.get::<_,Option<String>>(15)?.map(parse).transpose()?,"detail":r.get::<_,Option<String>>(16)?,"created_at":r.get::<_,String>(17)?,"ended_at":r.get::<_,Option<String>>(18)?,"evidence_current":null,"freshness":"not_rechecked","trust":"owner_run_cli_process_observation","behavioral_criteria_verified":false,"independent_review_verified":false,"task_completed":false}))
    }).optional()?.ok_or_else(||Error::NotFound("verification run not found".into()))
}

fn record(tx: &Transaction<'_>, request: &Request, value: &Value, action: &str) -> Result<()> {
    tx.execute("INSERT INTO verification_events(id,verification_id,revision,action,details) VALUES(?1,?2,?3,?4,?5)",params![Uuid::new_v4().to_string(),value["id"].as_str().unwrap(),value["revision"].as_i64().unwrap(),action,serde_json::to_string(&json!({"request_id":request.request_id,"status":value["status"],"exit_code":value["exit_code"]}))?])?;
    let project = value["project_id"].as_str().unwrap();
    event(
        tx,
        request,
        project,
        value["id"].as_str().unwrap(),
        action,
        "verification-supervisor",
        revision(tx, project)?,
    )
}
fn running(tx: &Transaction<'_>, id: &str, expected: u64) -> Result<Value> {
    let value = row(tx, id)?;
    if value["revision"].as_u64() != Some(expected) {
        return Err(Error::Conflict(
            "verification revision changed; refresh before retrying".into(),
        ));
    }
    if value["status"] != "running" {
        return Err(Error::Conflict("verification is already finalized".into()));
    }
    Ok(value)
}

pub(super) fn get(tx: &Transaction<'_>, dir: &Path, id: &str, recheck: bool) -> Result<Value> {
    let mut value = row(tx, id)?;
    if recheck && value["status"] != "running" {
        let current = context(tx, dir, value["execution_id"].as_str().unwrap())
            .and_then(|(worker, path)| Ok((worker, verification::snapshot(&path)?)));
        match current {
            Ok((worker, snapshot)) => {
                let same = value["task_revision"] == worker["task_revision"]
                    && value["worker_revision"] == worker["revision"]
                    && value["snapshot_before"]["digest"] == snapshot.digest
                    && value["snapshot_after"]["digest"] == snapshot.digest;
                value["evidence_current"] = json!(same);
                value["freshness"] = json!(if same { "current" } else { "stale" });
            }
            Err(_) => {
                value["evidence_current"] = json!(false);
                value["freshness"] = json!("workspace_unavailable");
            }
        }
    }
    Ok(value)
}

pub(super) fn list(
    tx: &Transaction<'_>,
    task: Option<&str>,
    project: Option<&str>,
    execution: Option<&str>,
    after: u64,
    limit: u32,
) -> Result<Value> {
    pagination(after, limit)?;
    let mut stmt=tx.prepare("SELECT id FROM verification_runs WHERE (?1 IS NULL OR task_id=?1) AND (?2 IS NULL OR project_id=?2) AND (?3 IS NULL OR execution_id=?3) AND sequence>?4 ORDER BY sequence LIMIT ?5")?;
    let ids = stmt
        .query_map(
            params![task, project, execution, after as i64, limit + 1],
            |r| r.get::<_, String>(0),
        )?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let items = ids
        .iter()
        .map(|id| {
            let mut value = row(tx, id)?;
            value.as_object_mut().unwrap().remove("snapshot_after");
            if let Some(snapshot) = value["snapshot_before"].as_object_mut() {
                snapshot.remove("files");
            }
            Ok(value)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(page(items, limit))
}

pub(super) fn start(
    tx: &Transaction<'_>,
    dir: &Path,
    request: &Request,
    input: &VerificationStart,
) -> Result<Value> {
    input.command.validate()?;
    if input.supervisor_pid < 2 {
        return Err(Error::Invalid(
            "supervisor PID must be greater than one".into(),
        ));
    }
    let (worker, path) = context(tx, dir, &input.execution_id)?;
    if worker["task_revision"].as_u64() != Some(input.expected_task_revision)
        || worker["revision"].as_u64() != Some(input.expected_worker_revision)
    {
        return Err(Error::Conflict(
            "task or execution changed since verification was reviewed".into(),
        ));
    }
    let task = worker["task_id"].as_str().unwrap();
    let active: i64 = tx.query_row(
        "SELECT count(*) FROM verification_runs WHERE status='running'",
        [],
        |r| r.get(0),
    )?;
    let task_active: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM verification_runs WHERE task_id=?1 AND status='running')",
        [task],
        |r| r.get(0),
    )?;
    if task_active || active >= 4 {
        return Err(Error::Conflict(
            "another check is active for this task or the four-check concurrency limit is reached"
                .into(),
        ));
    }
    let snapshot = verification::snapshot(&path)?;
    if snapshot.digest != input.expected_snapshot {
        return Err(Error::Conflict(
            "source changed since the check plan was reviewed; discover the checks again".into(),
        ));
    }
    let id = Uuid::new_v4().to_string();
    config::verification_dir(dir, &id)?;
    tx.execute("INSERT INTO verification_runs(id,task_id,project_id,execution_id,task_revision,worker_revision,command,status,revision,supervisor_pid,snapshot_before) VALUES(?1,?2,?3,?4,?5,?6,?7,'running',1,?8,?9)",params![id,task,worker["project_id"].as_str().unwrap(),input.execution_id,input.expected_task_revision as i64,input.expected_worker_revision as i64,serde_json::to_string(&input.command)?,input.supervisor_pid,serde_json::to_string(&snapshot)?])?;
    let value = row(tx, &id)?;
    record(tx, request, &value, "verification.started")?;
    Ok(value)
}

pub(super) fn attach(
    tx: &Transaction<'_>,
    request: &Request,
    input: &VerificationAttach,
) -> Result<Value> {
    let value = running(tx, &input.verification_id, input.expected_revision)?;
    if !value["pid"].is_null() || input.pid < 2 {
        return Err(Error::Invalid(
            "check process is already attached or its PID is invalid".into(),
        ));
    }
    tx.execute(
        "UPDATE verification_runs SET pid=?1,revision=revision+1 WHERE id=?2",
        params![input.pid, input.verification_id],
    )?;
    let value = row(tx, &input.verification_id)?;
    record(tx, request, &value, "verification.process_attached")?;
    Ok(value)
}

pub(super) fn finish(
    tx: &Transaction<'_>,
    dir: &Path,
    request: &Request,
    input: &VerificationFinish,
) -> Result<Value> {
    let value = running(tx, &input.verification_id, input.expected_revision)?;
    if value["pid"].is_null() && input.outcome != CheckOutcome::SpawnFailed {
        return Err(Error::Conflict(
            "a check process must be attached before recording its exit".into(),
        ));
    }
    if input
        .exit_code
        .is_some_and(|code| !(0..=255).contains(&code))
    {
        return Err(Error::Invalid("invalid check exit code".into()));
    }
    let current = context(tx, dir, value["execution_id"].as_str().unwrap())
        .and_then(|(worker, path)| Ok((worker, verification::snapshot(&path)?)));
    let (after, unchanged) = match current {
        Ok((worker, snapshot)) => {
            let unchanged = value["task_revision"] == worker["task_revision"]
                && value["worker_revision"] == worker["revision"]
                && value["snapshot_before"]["digest"] == snapshot.digest;
            (serde_json::to_value(snapshot)?, unchanged)
        }
        Err(_) => (Value::Null, false),
    };
    let status = match input.outcome {
        CheckOutcome::TimedOut => "timed_out",
        CheckOutcome::Cancelled => "cancelled",
        CheckOutcome::SpawnFailed => "failed",
        CheckOutcome::Exited if input.exit_code == Some(0) && unchanged => "passed",
        CheckOutcome::Exited if input.exit_code == Some(0) => "stale",
        CheckOutcome::Exited => "failed",
    };
    let root = config::verification_dir(dir, &input.verification_id)?;
    let mut logs = json!({});
    for (stream, truncated) in [
        ("stdout", input.stdout_truncated),
        ("stderr", input.stderr_truncated),
    ] {
        let path = root.join(format!("{stream}.log"));
        let mut bytes = Vec::new();
        config::read_private_file(&path)?
            .take(verification::LOG_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > verification::LOG_LIMIT {
            return Err(Error::Invalid("verification log exceeds 64 KiB".into()));
        }
        logs[stream] = json!({"path":path,"bytes":bytes.len(),"sha256":evidence::sha256(&bytes),"truncated":truncated});
    }
    tx.execute("UPDATE verification_runs SET status=?1,revision=revision+1,snapshot_after=?2,exit_code=?3,logs=?4,detail=?5,ended_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?6",params![status,serde_json::to_string(&after)?,input.exit_code,serde_json::to_string(&logs)?,if input.outcome==CheckOutcome::SpawnFailed{"process did not start; check the executable and installed tools"}else if unchanged{"source snapshot and revisions unchanged"}else{"source snapshot or revisions changed; evidence is stale"},input.verification_id])?;
    let value = get(tx, dir, &input.verification_id, false)?;
    record(tx, request, &value, "verification.finished")?;
    Ok(value)
}

pub(super) fn abandon(
    tx: &Transaction<'_>,
    request: &Request,
    input: &VerificationAbandon,
) -> Result<Value> {
    running(tx, &input.verification_id, input.expected_revision)?;
    text(&input.verification_id, "verification_id", 128)?;
    tx.execute("UPDATE verification_runs SET status='lost',revision=revision+1,detail='explicit operator abandonment; no signal sent and process death not certified',ended_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",[&input.verification_id])?;
    let value = row(tx, &input.verification_id)?;
    record(tx, request, &value, "verification.abandoned")?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config,
        protocol::{Operation, PROTOCOL_VERSION},
        store::Store,
        tasks::TaskInput,
        verification::{
            CheckCommand, CheckOutcome, VerificationAttach, VerificationFinish, VerificationStart,
        },
    };
    use std::os::unix::fs::PermissionsExt;
    fn request(operation: Operation) -> Request {
        Request {
            version: PROTOCOL_VERSION,
            request_id: Uuid::new_v4().to_string(),
            operation,
        }
    }
    fn fixture() -> (tempfile::TempDir, std::fs::File, Store, String, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        config::initialize(dir.path()).unwrap();
        let lock = config::lock(dir.path()).unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let project = store
            .execute(&request(Operation::ProjectAttach {
                name: "Check fixture".into(),
                repository: dir.path().to_str().unwrap().into(),
            }))
            .unwrap();
        let input:TaskInput=serde_json::from_value(json!({"project_id":project["id"],"title":"Landing page","objective":"Build a page","source":"fixture","acceptance_criteria":["Works on mobile"]})).unwrap();
        let task = store
            .execute(&request(Operation::TaskCreate(input)))
            .unwrap();
        let execution = Uuid::new_v4().to_string();
        let worktree = config::worker_execution_dir(dir.path(), &execution)
            .unwrap()
            .join("worktree");
        std::fs::create_dir(&worktree).unwrap();
        std::fs::write(worktree.join("index.html"), "page").unwrap();
        let worktree = worktree.canonicalize().unwrap();
        store
            .connection
            .execute(
                "UPDATE tasks SET state='awaiting_input',owner_label='fixture' WHERE id=?1",
                [task["id"].as_str().unwrap()],
            )
            .unwrap();
        store.connection.execute("INSERT INTO worker_executions(id,task_id,project_id,worker_label,adapter,status,revision,attempt,lease_seconds,lease_expires_at,heartbeat_at) VALUES(?1,?2,?3,'fixture','mock','released',4,1,120,'2026-01-01','2026-01-01')",params![execution,task["id"].as_str().unwrap(),project["id"].as_str().unwrap()]).unwrap();
        store.connection.execute("INSERT INTO worker_workspaces(id,execution_id,path,base_commit,status) VALUES(?1,?2,?3,?4,'ready')",params![Uuid::new_v4().to_string(),execution,worktree.to_str().unwrap(),"a".repeat(40)]).unwrap();
        (dir, lock, store, execution, worktree)
    }
    fn start_input(store: &mut Store, execution: &str) -> VerificationStart {
        let preview = store
            .execute(&request(Operation::VerificationPreview {
                execution_id: execution.into(),
            }))
            .unwrap();
        VerificationStart {
            execution_id: execution.into(),
            expected_task_revision: preview["task_revision"].as_u64().unwrap(),
            expected_worker_revision: preview["worker_revision"].as_u64().unwrap(),
            expected_snapshot: preview["snapshot"]["digest"].as_str().unwrap().into(),
            command: CheckCommand {
                name: "fixture check".into(),
                argv: vec!["true".into()],
                timeout_seconds: 30,
            },
            supervisor_pid: std::process::id(),
        }
    }
    fn finish_check(dir: &Path, store: &mut Store, run: &Value) -> Value {
        let id = run["id"].as_str().unwrap();
        let root = config::verification_dir(dir, id).unwrap();
        for stream in ["stdout", "stderr"] {
            config::private_file(&root.join(format!("{stream}.log"))).unwrap();
        }
        store
            .execute(&request(Operation::VerificationAttach(
                VerificationAttach {
                    verification_id: id.into(),
                    expected_revision: 1,
                    pid: std::process::id(),
                },
            )))
            .unwrap();
        store
            .execute(&request(Operation::VerificationFinish(
                VerificationFinish {
                    verification_id: id.into(),
                    expected_revision: 2,
                    outcome: CheckOutcome::Exited,
                    exit_code: Some(0),
                    stdout_truncated: false,
                    stderr_truncated: false,
                },
            )))
            .unwrap()
    }
    #[test]
    fn verification_records_are_revisioned_idempotent_and_rechecked_after_changes() {
        let (dir, _lock, mut store, execution, worktree) = fixture();
        let input = start_input(&mut store, &execution);
        let start = request(Operation::VerificationStart(input.clone()));
        let run = store.execute(&start).unwrap();
        assert_eq!(store.execute(&start).unwrap(), run);
        assert!(
            store
                .execute(&request(Operation::VerificationStart(input)))
                .is_err()
        );
        assert!(
            store
                .execute(&request(Operation::WorkerWorkspaceCleanup(
                    crate::workers::WorkerWorkspaceCleanupInput {
                        execution_id: execution.clone(),
                        expected_revision: 4
                    }
                )))
                .is_err()
        );
        let passed = finish_check(dir.path(), &mut store, &run);
        assert_eq!(passed["status"], "passed");
        assert_eq!(passed["task_completed"], false);
        assert_eq!(passed["behavioral_criteria_verified"], false);
        let get = request(Operation::VerificationGet {
            verification_id: run["id"].as_str().unwrap().into(),
        });
        assert_eq!(store.execute(&get).unwrap()["evidence_current"], true);
        std::fs::write(worktree.join("new-source"), "changed").unwrap();
        let stale = store.execute(&get).unwrap();
        assert_eq!(stale["status"], "passed");
        assert_eq!(stale["evidence_current"], false);
        let task = store
            .execute(&request(Operation::TaskGet {
                task_id: run["task_id"].as_str().unwrap().into(),
            }))
            .unwrap();
        assert_eq!(task["state"], "awaiting_input");
        assert!(
            store
                .connection
                .execute("DELETE FROM verification_events", [])
                .is_err()
        );
    }
    #[test]
    fn verification_rejects_stale_plans_and_marks_source_mutating_checks_stale() {
        let (dir, _lock, mut store, execution, worktree) = fixture();
        let mut input = start_input(&mut store, &execution);
        input.expected_task_revision += 1;
        assert!(
            store
                .execute(&request(Operation::VerificationStart(input)))
                .is_err()
        );
        let input = start_input(&mut store, &execution);
        std::fs::write(worktree.join("index.html"), "edited after preview").unwrap();
        assert!(
            store
                .execute(&request(Operation::VerificationStart(input)))
                .is_err()
        );
        let input = start_input(&mut store, &execution);
        let run = store
            .execute(&request(Operation::VerificationStart(input)))
            .unwrap();
        std::fs::write(worktree.join("index.html"), "mutated by check").unwrap();
        assert_eq!(
            finish_check(dir.path(), &mut store, &run)["status"],
            "stale"
        );
    }
    #[test]
    fn verification_audit_failure_rolls_back_the_pending_record() {
        let (_dir, _lock, mut store, execution, _worktree) = fixture();
        let input = start_input(&mut store, &execution);
        store.connection.execute_batch("CREATE TRIGGER fail_verification_audit BEFORE INSERT ON events BEGIN SELECT RAISE(ABORT,'fixture failure'); END;").unwrap();
        assert!(
            store
                .execute(&request(Operation::VerificationStart(input)))
                .is_err()
        );
        let count: i64 = store
            .connection
            .query_row("SELECT count(*) FROM verification_runs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }
}
