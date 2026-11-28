use super::{event, page, pagination, reviews, tasks, workers};
use crate::{
    Error, Result, config, evidence,
    integration::{self, IntegrationPlan},
    protocol::Request,
    verification,
};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(super) fn guard(tx: &Transaction<'_>, project: &str) -> Result<()> {
    let active:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM integrations WHERE project_id=?1 AND status IN ('prepared','applying','needs_recovery'))",[project],|r|r.get(0))?;
    if active {
        return Err(Error::Conflict(
            "project has an unfinished integration; inspect and recover it first".into(),
        ));
    }
    Ok(())
}
fn images(dir: &Path, id: &str) -> Result<PathBuf> {
    Uuid::parse_str(id).map_err(|_| Error::Invalid("invalid integration ID".into()))?;
    Ok(dir.join("integrations").join(id))
}
fn build(tx: &Transaction<'_>, dir: &Path, execution: &str) -> Result<IntegrationPlan> {
    let assessment = reviews::preview(tx, dir, execution)?;
    if assessment["output_assessed_accepted"] != true {
        return Err(Error::Conflict(
            "objective and all textual criteria need current explicit acceptances".into(),
        ));
    }
    let worker = workers::execution(tx, execution)?;
    let project = worker["project_id"].as_str().unwrap();
    let active:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM worker_executions e LEFT JOIN worker_processes p ON p.execution_id=e.id WHERE e.project_id=?1 AND (e.status IN ('leased','running') OR p.status IN ('running','lost'))) OR EXISTS(SELECT 1 FROM verification_runs WHERE project_id=?1 AND status='running')",[project],|r|r.get(0))?;
    if active {
        return Err(Error::Conflict(
            "finish or reconcile project workers/checks before integration".into(),
        ));
    }
    let repository: String = tx.query_row(
        "SELECT repository FROM projects WHERE id=?1",
        [project],
        |r| r.get(0),
    )?;
    let target = Path::new(&repository);
    let (head, branch) = integration::git_identity(target)?;
    if worker["workspace"]["base_commit"] != head {
        return Err(Error::Conflict("project HEAD moved from the worker base; regenerate output against the current project".into()));
    }
    let source = workers::worktree_path(dir, execution)?;
    let target_before = verification::snapshot(target)?;
    let source_snapshot = verification::snapshot(&source)?;
    if source_snapshot.digest != assessment["snapshot"]["digest"] {
        return Err(Error::Conflict(
            "source changed during integration preview".into(),
        ));
    }
    let changes = integration::changes(&source, target, &head, &source_snapshot, &target_before)?;
    Ok(IntegrationPlan {
        execution_id: execution.into(),
        task_id: worker["task_id"].as_str().unwrap().into(),
        project_id: project.into(),
        task_revision: worker["task_revision"].as_u64().unwrap(),
        worker_revision: worker["revision"].as_u64().unwrap(),
        source_digest: source_snapshot.digest,
        review_ids: assessment["criteria"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["latest_review_id"].as_str().unwrap().to_owned())
            .collect(),
        repository,
        head,
        branch,
        target_before,
        changes,
    })
}
pub(super) fn preview(tx: &Transaction<'_>, dir: &Path, execution: &str) -> Result<Value> {
    let plan = build(tx, dir, execution)?;
    guard(tx, &plan.project_id)?;
    if !integration::git(
        Path::new(&plan.repository),
        &["status", "--porcelain=v1", "--untracked-files=all", "-z"],
    )?
    .is_empty()
    {
        return Err(Error::Conflict(
            "project checkout must be clean before preparing integration".into(),
        ));
    }
    Ok(
        json!({"plan_digest":plan.digest()?,"plan":plan,"writes_project_files":false,"git_commit_created":false,"task_completed":false}),
    )
}
fn row(tx: &Transaction<'_>, id: &str) -> Result<Value> {
    tx.query_row("SELECT sequence,id,task_id,project_id,execution_id,plan,plan_digest,status,revision,created_at,updated_at FROM integrations WHERE id=?1",[id],|r|{
  let raw:String=r.get(5)?;let plan:Value=serde_json::from_str(&raw).map_err(|e|rusqlite::Error::FromSqlConversionFailure(5,rusqlite::types::Type::Text,Box::new(e)))?;
  Ok(json!({"sequence":r.get::<_,i64>(0)?,"id":r.get::<_,String>(1)?,"task_id":r.get::<_,String>(2)?,"project_id":r.get::<_,String>(3)?,"execution_id":r.get::<_,String>(4)?,"plan":plan,"plan_digest":r.get::<_,String>(6)?,"status":r.get::<_,String>(7)?,"revision":r.get::<_,i64>(8)?,"created_at":r.get::<_,String>(9)?,"updated_at":r.get::<_,String>(10)?,"freshness":"not_rechecked","git_commit_created":false,"git_index_written":false,"human_approval_verified":false,"independent_review_verified":false}))
 }).optional()?.ok_or_else(||Error::NotFound("integration not found".into()))
}
fn record(tx: &Transaction<'_>, request: &Request, value: &Value) -> Result<()> {
    tx.execute("INSERT INTO integration_events(integration_id,status,revision,request_id) VALUES(?1,?2,?3,?4)",params![value["id"].as_str().unwrap(),value["status"].as_str().unwrap(),value["revision"].as_i64().unwrap(),request.request_id])?;
    let project = value["project_id"].as_str().unwrap();
    tx.execute(
        "UPDATE projects SET revision=revision+1 WHERE id=?1",
        [project],
    )?;
    event(
        tx,
        request,
        project,
        value["id"].as_str().unwrap(),
        "integration.recorded",
        "local-operator-integration",
        super::revision(tx, project)?,
    )
}
fn change(tx: &Transaction<'_>, request: &Request, id: &str, status: &str) -> Result<Value> {
    tx.execute("UPDATE integrations SET status=?1,revision=revision+1,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?2",params![status,id])?;
    let value = row(tx, id)?;
    record(tx, request, &value)?;
    Ok(value)
}
fn expected(tx: &Transaction<'_>, id: &str, revision: u64) -> Result<(Value, IntegrationPlan)> {
    let value = row(tx, id)?;
    if value["revision"].as_u64() != Some(revision) {
        return Err(Error::Conflict(
            "integration revision changed; inspect before retrying".into(),
        ));
    }
    let plan = serde_json::from_value(value["plan"].clone())?;
    Ok((value, plan))
}
pub(super) fn prepare(
    tx: &Transaction<'_>,
    dir: &Path,
    request: &Request,
    execution: &str,
    digest: &str,
) -> Result<Value> {
    let proposed = preview(tx, dir, execution)?;
    if proposed["plan_digest"] != digest {
        return Err(Error::Conflict(
            "integration preview changed; review it again".into(),
        ));
    }
    let plan: IntegrationPlan = serde_json::from_value(proposed["plan"].clone())?;
    let id = Uuid::new_v4().to_string();
    let parent = dir.join("integrations");
    if !parent.exists() {
        std::fs::DirBuilder::new().mode(0o700).create(&parent)?;
    }
    config::check_private_dir(&parent)?;
    let root = images(dir, &id)?;
    std::fs::DirBuilder::new().mode(0o700).create(&root)?;
    let source = workers::worktree_path(dir, execution)?;
    for (index, c) in plan.changes.iter().enumerate() {
        for (suffix, entry, repo) in [
            ("before", &c.before, Path::new(&plan.repository)),
            ("after", &c.after, source.as_path()),
        ] {
            if let Some(entry) = entry {
                let bytes = integration::read(repo, entry)?;
                let mut file = config::private_file(&root.join(format!("{index}.{suffix}")))?;
                file.write_all(&bytes)?;
                file.sync_all()?;
            }
        }
    }
    File::open(&root)?.sync_all()?;
    File::open(&parent)?.sync_all()?;
    if preview(tx, dir, execution)?["plan_digest"] != digest {
        return Err(Error::Conflict(
            "inputs changed while integration images were retained".into(),
        ));
    }
    tx.execute("INSERT INTO integrations(id,task_id,project_id,execution_id,plan,plan_digest,status,revision) VALUES(?1,?2,?3,?4,?5,?6,'prepared',1)",params![id,plan.task_id,plan.project_id,execution,serde_json::to_string(&plan)?,digest])?;
    let value = row(tx, &id)?;
    record(tx, request, &value)?;
    Ok(value)
}
fn current(tx: &Transaction<'_>, dir: &Path, plan: &IntegrationPlan) -> Result<()> {
    let active:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM worker_executions e LEFT JOIN worker_processes p ON p.execution_id=e.id WHERE e.project_id=?1 AND (e.status IN ('leased','running') OR p.status IN ('running','lost'))) OR EXISTS(SELECT 1 FROM verification_runs WHERE project_id=?1 AND status='running')",[&plan.project_id],|r|r.get(0))?;
    if active {
        return Err(Error::Conflict(
            "project workers or checks still require reconciliation".into(),
        ));
    }
    let assessment = reviews::preview(tx, dir, &plan.execution_id)?;
    let worker = workers::execution(tx, &plan.execution_id)?;
    let ids: Vec<_> = assessment["criteria"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["latest_review_id"].as_str().map(str::to_owned))
        .collect();
    if assessment["output_assessed_accepted"] != true
        || worker["task_revision"].as_u64() != Some(plan.task_revision)
        || worker["revision"].as_u64() != Some(plan.worker_revision)
        || assessment["snapshot"]["digest"] != plan.source_digest
        || ids != plan.review_ids
    {
        return Err(Error::Conflict(
            "integration source, review or execution changed".into(),
        ));
    }
    Ok(())
}
pub(super) fn begin(
    tx: &Transaction<'_>,
    dir: &Path,
    request: &Request,
    id: &str,
    revision: u64,
) -> Result<Value> {
    let (value, plan) = expected(tx, id, revision)?;
    if value["status"] != "prepared" {
        return Err(Error::Conflict(
            "only a prepared integration can begin".into(),
        ));
    }
    current(tx, dir, &plan)?;
    if verification::snapshot(Path::new(&plan.repository))?.digest != plan.target_before.digest {
        return Err(Error::Conflict("project changed after preparation".into()));
    }
    if !integration::git(
        Path::new(&plan.repository),
        &["status", "--porcelain=v1", "--untracked-files=all", "-z"],
    )?
    .is_empty()
    {
        return Err(Error::Conflict(
            "project checkout is no longer clean".into(),
        ));
    }
    change(tx, request, id, "applying")
}
pub(super) fn apply(
    tx: &Transaction<'_>,
    dir: &Path,
    request: &Request,
    id: &str,
    revision: u64,
    rollback: bool,
) -> Result<Value> {
    let (value, plan) = expected(tx, id, revision)?;
    if !matches!(
        value["status"].as_str(),
        Some("applying" | "needs_recovery")
    ) && !(rollback && value["status"] == "prepared")
    {
        return Err(Error::Conflict(
            "integration must be applying or awaiting recovery".into(),
        ));
    }
    if rollback && value["status"] == "prepared" {
        return change(tx, request, id, "rolled_back");
    }
    let result = (|| -> Result<()> {
        let target = Path::new(&plan.repository);
        let (head, branch) = integration::git_identity(target)?;
        if head != plan.head || branch != plan.branch {
            return Err(Error::Conflict("project HEAD or branch changed".into()));
        }
        if !rollback {
            current(tx, dir, &plan)?;
        }
        integration::apply_images(&plan, &images(dir, id)?, rollback)?;
        let digest = verification::snapshot(target)?.digest;
        if !rollback && digest != plan.source_digest {
            return Err(Error::Conflict(
                "project differs from the expected integration result".into(),
            ));
        }
        Ok(())
    })();
    match result {
        Ok(()) => change(
            tx,
            request,
            id,
            if rollback { "rolled_back" } else { "applied" },
        ),
        Err(_) => {
            let mut value = change(tx, request, id, "needs_recovery")?;
            value["recovery_required"] = json!(true);
            value["detail"] = json!(
                "Inputs, destination or retained images did not match; inspect private state and recover explicitly. Recovery stops on detected conflicts; inspect destination edits before retrying."
            );
            Ok(value)
        }
    }
}
pub(super) fn get(tx: &Transaction<'_>, _dir: &Path, id: &str) -> Result<Value> {
    let mut value = row(tx, id)?;
    let plan: IntegrationPlan = serde_json::from_value(value["plan"].clone())?;
    let target = Path::new(&plan.repository);
    let same = integration::git_identity(target)
        .is_ok_and(|(h, b)| h == plan.head && b == plan.branch)
        && verification::snapshot(target).is_ok_and(|s| s.digest == plan.source_digest);
    value["project_result_current"] = json!(same);
    value["freshness"] = json!(if same {
        "current"
    } else {
        "different_or_unavailable"
    });
    value["history"]=json!(tx.prepare("SELECT status,revision,created_at FROM integration_events WHERE integration_id=?1 ORDER BY sequence DESC LIMIT 100")?.query_map([id],|r|Ok(json!({"status":r.get::<_,String>(0)?,"revision":r.get::<_,i64>(1)?,"created_at":r.get::<_,String>(2)?})))?.collect::<std::result::Result<Vec<_>,_>>()?);
    Ok(value)
}
pub(super) fn list(
    tx: &Transaction<'_>,
    project: Option<&str>,
    task: Option<&str>,
    after: u64,
    limit: u32,
) -> Result<Value> {
    pagination(after, limit)?;
    let mut stmt=tx.prepare("SELECT id FROM integrations WHERE (?1 IS NULL OR project_id=?1) AND (?2 IS NULL OR task_id=?2) AND sequence>?3 ORDER BY sequence LIMIT ?4")?;
    let ids = stmt
        .query_map(params![project, task, after as i64, limit + 1], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut values = Vec::new();
    for id in ids {
        let mut value = row(tx, &id)?;
        value.as_object_mut().unwrap().remove("plan");
        values.push(value);
    }
    Ok(page(values, limit))
}

pub(super) fn complete(
    tx: &Transaction<'_>,
    dir: &Path,
    request: &Request,
    id: &str,
    revision: u64,
) -> Result<Value> {
    let (value, plan) = expected(tx, id, revision)?;
    if value["status"] != "applied" {
        return Err(Error::Conflict(
            "only an applied integration can complete its task".into(),
        ));
    }
    guard(tx, &plan.project_id)?;
    current(tx, dir, &plan)?;
    let task = tasks::get(tx, &plan.task_id)?;
    if task["state"] != "awaiting_input" || task["review_required"] == true {
        return Err(Error::Conflict(
            "local integration completion requires awaiting_input and no independent-review gate"
                .into(),
        ));
    }
    let target = Path::new(&plan.repository);
    let (head, branch) = integration::git_identity(target)?;
    if head != plan.head
        || branch != plan.branch
        || verification::snapshot(target)?.digest != plan.source_digest
    {
        return Err(Error::Conflict(
            "project no longer matches the applied checked source".into(),
        ));
    }
    let pending:i64=tx.query_row("SELECT count(*) FROM task_dependencies d JOIN tasks t ON t.id=d.dependency_id WHERE d.task_id=?1 AND t.state<>'completed'",[&plan.task_id],|r|r.get(0))?;
    if pending != 0 {
        return Err(Error::Conflict("task dependencies are not complete".into()));
    }
    let files = evidence::observe(target, &crate::tasks::file_constraints(&task)?);
    if files
        .iter()
        .any(|a| !matches!(a.status.as_str(), "present" | "matched"))
    {
        return Err(Error::Conflict(
            "integrated files do not satisfy the task's optional file constraints".into(),
        ));
    }
    let evidence = json!({"scope":"explicit_local_operator_assessed_integration","integration_id":id,"execution_id":plan.execution_id,"source_digest":plan.source_digest,"review_ids":plan.review_ids,"artifact_observations":files,"command_evidence":"current_passing_checks_linked_by_assessments","behavioral_correctness_verified":false,"independent_review_verified":false,"human_approval_verified":false,"git_commit_created":false});
    let next = i64::try_from(plan.task_revision)
        .map_err(|_| Error::Conflict("invalid task revision".into()))?
        .checked_add(1)
        .ok_or_else(|| Error::Conflict("task revision exhausted".into()))?;
    tx.execute(
        "UPDATE projects SET revision=revision+1 WHERE id=?1",
        [&plan.project_id],
    )?;
    let project_revision = super::revision(tx, &plan.project_id)?;
    tx.execute("UPDATE tasks SET state='completed',revision=?1,project_revision=?2,completion_evidence=?3,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?4",params![next,project_revision,serde_json::to_string(&evidence)?,plan.task_id])?;
    tx.execute("INSERT INTO task_transitions(id,task_id,from_state,to_state,reason,source,task_revision,project_revision) VALUES(?1,?2,'awaiting_input','completed','Explicit local assessment, current command evidence and observed project integration','integration-owner',?3,?4)",params![Uuid::new_v4().to_string(),plan.task_id,next,project_revision])?;
    event(
        tx,
        request,
        &plan.project_id,
        &plan.task_id,
        "task.completed_from_integration",
        "integration-owner",
        project_revision,
    )?;
    let mut result = change(tx, request, id, "completed")?;
    result["task"] = tasks::get(tx, &plan.task_id)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        protocol::{Operation, PROTOCOL_VERSION},
        reviews::{ReviewDecision, ReviewInput},
        store::Store,
        verification::{
            CheckCommand, CheckOutcome, VerificationAttach, VerificationFinish, VerificationStart,
        },
    };
    use std::{os::unix::fs::PermissionsExt, process::Command};
    fn req(operation: Operation) -> Request {
        Request {
            version: PROTOCOL_VERSION,
            request_id: Uuid::new_v4().to_string(),
            operation,
        }
    }
    fn git_write(root: &Path, args: &[&str]) {
        let p = Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(p.status.success(), "{}", String::from_utf8_lossy(&p.stderr));
    }
    fn fixture() -> (tempfile::TempDir, File, Store, String, PathBuf, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        config::initialize(&data).unwrap();
        let lock = config::lock(&data).unwrap();
        let mut store = Store::open(&data).unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let repo = repo.canonicalize().unwrap();
        git_write(&repo, &["init", "--quiet"]);
        for (path, bytes) in [
            ("index.html", "before"),
            ("obsolete.txt", "old"),
            ("run.sh", "exit 0\n"),
        ] {
            std::fs::write(repo.join(path), bytes).unwrap();
        }
        git_write(&repo, &["add", "index.html", "obsolete.txt", "run.sh"]);
        git_write(
            &repo,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--quiet",
                "-m",
                "Initial fixture",
            ],
        );
        let project = store
            .execute(&req(Operation::ProjectAttach {
                name: "Integration fixture".into(),
                repository: repo.to_str().unwrap().into(),
            }))
            .unwrap();
        let task=store.execute(&req(Operation::TaskCreate(serde_json::from_value(json!({"project_id":project["id"],"title":"Landing page","objective":"Build the page","acceptance_criteria":["Has navigation"],"source":"fixture"})).unwrap()))).unwrap();
        store
            .connection
            .execute(
                "UPDATE tasks SET state='awaiting_input',owner_label='fixture'",
                [],
            )
            .unwrap();
        let execution = Uuid::new_v4().to_string();
        let root = config::worker_execution_dir(&data, &execution).unwrap();
        let worktree = root.join("worktree");
        let base = String::from_utf8(integration::git(&repo, &["rev-parse", "HEAD"]).unwrap())
            .unwrap()
            .trim()
            .to_owned();
        git_write(
            &repo,
            &[
                "worktree",
                "add",
                "--quiet",
                "--detach",
                worktree.to_str().unwrap(),
                &base,
            ],
        );
        let worktree = worktree.canonicalize().unwrap();
        std::fs::set_permissions(
            repo.join("index.html"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        std::fs::write(worktree.join("index.html"), "after").unwrap();
        std::fs::write(worktree.join("new.txt"), "new").unwrap();
        std::fs::remove_file(worktree.join("obsolete.txt")).unwrap();
        std::fs::set_permissions(
            worktree.join("run.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        store.connection.execute("INSERT INTO worker_executions(id,task_id,project_id,worker_label,adapter,status,revision,attempt,lease_seconds,lease_expires_at,heartbeat_at) VALUES(?1,?2,?3,'fixture','mock','released',4,1,120,'2026-01-01','2026-01-01')",params![execution,task["id"].as_str().unwrap(),project["id"].as_str().unwrap()]).unwrap();
        store.connection.execute("INSERT INTO worker_workspaces(id,execution_id,path,base_commit,status) VALUES(?1,?2,?3,?4,'ready')",params![Uuid::new_v4().to_string(),execution,worktree.to_str().unwrap(),base]).unwrap();
        let preview = store
            .execute(&req(Operation::VerificationPreview {
                execution_id: execution.clone(),
            }))
            .unwrap();
        let started = store
            .execute(&req(Operation::VerificationStart(VerificationStart {
                execution_id: execution.clone(),
                expected_task_revision: 1,
                expected_worker_revision: 4,
                expected_snapshot: preview["snapshot"]["digest"].as_str().unwrap().into(),
                command: CheckCommand {
                    name: "fixture".into(),
                    argv: vec!["true".into()],
                    timeout_seconds: 10,
                },
                supervisor_pid: std::process::id(),
            })))
            .unwrap();
        let check = started["id"].as_str().unwrap();
        let logs = config::verification_dir(&data, check).unwrap();
        for name in ["stdout.log", "stderr.log"] {
            config::private_file(&logs.join(name)).unwrap();
        }
        store
            .execute(&req(Operation::VerificationAttach(VerificationAttach {
                verification_id: check.into(),
                expected_revision: 1,
                pid: std::process::id(),
            })))
            .unwrap();
        store
            .execute(&req(Operation::VerificationFinish(VerificationFinish {
                verification_id: check.into(),
                expected_revision: 2,
                outcome: CheckOutcome::Exited,
                exit_code: Some(0),
                stdout_truncated: false,
                stderr_truncated: false,
            })))
            .unwrap();
        for index in 0..2 {
            store
                .execute(&req(Operation::ReviewRecord(ReviewInput {
                    execution_id: execution.clone(),
                    criterion_index: index,
                    decision: ReviewDecision::Accept,
                    reason: "Fixture assessment of this criterion; not browser certification."
                        .into(),
                    verification_ids: vec![check.into()],
                    expected_task_revision: 1,
                    expected_worker_revision: 4,
                    expected_snapshot: preview["snapshot"]["digest"].as_str().unwrap().into(),
                    expected_review_id: None,
                })))
                .unwrap();
        }
        (temp, lock, store, execution, repo, worktree)
    }
    fn prepare(store: &mut Store, execution: &str) -> Value {
        let preview = store
            .execute(&req(Operation::IntegrationPreview {
                execution_id: execution.into(),
            }))
            .unwrap();
        store
            .execute(&req(Operation::IntegrationPrepare {
                execution_id: execution.into(),
                expected_plan_digest: preview["plan_digest"].as_str().unwrap().into(),
            }))
            .unwrap()
    }
    fn begin(store: &mut Store, value: &Value) -> Value {
        store
            .execute(&req(Operation::IntegrationBegin {
                integration_id: value["id"].as_str().unwrap().into(),
                expected_revision: value["revision"].as_u64().unwrap(),
            }))
            .unwrap()
    }
    fn apply(store: &mut Store, value: &Value, rollback: bool) -> Value {
        store
            .execute(&req(Operation::IntegrationApply {
                integration_id: value["id"].as_str().unwrap().into(),
                expected_revision: value["revision"].as_u64().unwrap(),
                rollback,
            }))
            .unwrap()
    }
    #[test]
    fn integration_applies_only_assessed_images_and_requires_explicit_completion() {
        let (_temp, _lock, mut store, execution, repo, _source) = fixture();
        let identity = integration::git_identity(&repo).unwrap();
        let prepared = prepare(&mut store, &execution);
        assert_eq!(prepared["status"], "prepared");
        assert_eq!(
            std::fs::read_to_string(repo.join("index.html")).unwrap(),
            "before"
        );
        let worker = store
            .execute(&req(Operation::WorkerExecutionGet {
                execution_id: execution.clone(),
            }))
            .unwrap();
        assert_eq!(worker["integration_pending"], true);
        let check = store
            .execute(&req(Operation::VerificationPreview {
                execution_id: execution.clone(),
            }))
            .unwrap();
        let blocked = store.execute(&req(Operation::VerificationStart(VerificationStart {
            execution_id: execution.clone(),
            expected_task_revision: 1,
            expected_worker_revision: 4,
            expected_snapshot: check["snapshot"]["digest"].as_str().unwrap().into(),
            command: CheckCommand {
                name: "blocked".into(),
                argv: vec!["true".into()],
                timeout_seconds: 10,
            },
            supervisor_pid: std::process::id(),
        })));
        assert!(blocked.is_err());
        let begun = begin(&mut store, &prepared);
        let applied = apply(&mut store, &begun, false);
        assert_eq!(applied["status"], "applied");
        assert_eq!(
            std::fs::read_to_string(repo.join("index.html")).unwrap(),
            "after"
        );
        assert!(repo.join("new.txt").exists());
        assert_eq!(
            std::fs::metadata(repo.join("index.html"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert!(!repo.join("obsolete.txt").exists());
        assert!(
            std::fs::metadata(repo.join("run.sh"))
                .unwrap()
                .permissions()
                .mode()
                & 0o111
                != 0
        );
        assert_eq!(integration::git_identity(&repo).unwrap(), identity);
        let task = tasks::get(
            &store.connection.transaction().unwrap(),
            applied["task_id"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(task["state"], "awaiting_input");
        let complete = req(Operation::IntegrationComplete {
            integration_id: applied["id"].as_str().unwrap().into(),
            expected_revision: 3,
        });
        std::fs::write(repo.join("index.html"), "external edit").unwrap();
        assert!(store.execute(&complete).is_err());
        std::fs::write(repo.join("index.html"), "after").unwrap();
        store
            .connection
            .execute("UPDATE tasks SET review_required=1", [])
            .unwrap();
        assert!(store.execute(&complete).is_err());
        store
            .connection
            .execute("UPDATE tasks SET review_required=0", [])
            .unwrap();
        let done = store.execute(&complete).unwrap();
        assert_eq!(done["task"]["state"], "completed");
        assert_eq!(
            done["task"]["completion_evidence"]["human_approval_verified"],
            false
        );
        assert_eq!(
            done["task"]["completion_evidence"]["behavioral_correctness_verified"],
            false
        );
        assert_eq!(store.execute(&complete).unwrap(), done);
    }
    #[test]
    fn integration_refuses_dirty_moved_or_changed_inputs_and_can_cancel_preparation() {
        let (_temp, _lock, mut store, execution, repo, source) = fixture();
        std::fs::write(repo.join("personal.txt"), "keep").unwrap();
        assert!(
            store
                .execute(&req(Operation::IntegrationPreview {
                    execution_id: execution.clone()
                }))
                .is_err()
        );
        std::fs::remove_file(repo.join("personal.txt")).unwrap();
        let prepared = prepare(&mut store, &execution);
        std::fs::write(repo.join("index.html"), "personal edit").unwrap();
        let try_begin = req(Operation::IntegrationBegin {
            integration_id: prepared["id"].as_str().unwrap().into(),
            expected_revision: 1,
        });
        assert!(store.execute(&try_begin).is_err());
        assert_eq!(
            std::fs::read_to_string(repo.join("index.html")).unwrap(),
            "personal edit"
        );
        std::fs::write(repo.join("index.html"), "before").unwrap();
        std::fs::write(source.join("index.html"), "later agent edit").unwrap();
        assert!(store.execute(&try_begin).is_err());
        let cancelled = apply(&mut store, &prepared, true);
        assert_eq!(cancelled["status"], "rolled_back");
        assert_eq!(
            std::fs::read_to_string(repo.join("index.html")).unwrap(),
            "before"
        );
    }
    #[test]
    fn interrupted_integration_recovery_preserves_divergent_edits_and_survives_restart() {
        let (temp, _lock, mut store, execution, repo, _source) = fixture();
        let prepared = prepare(&mut store, &execution);
        let begun = begin(&mut store, &prepared);
        let plan: IntegrationPlan = serde_json::from_value(begun["plan"].clone()).unwrap();
        // Simulate a supervisor/service interruption after one correctly applied image.
        std::fs::write(repo.join("index.html"), "after").unwrap();
        drop(store);
        let mut store = Store::open(&temp.path().join("data")).unwrap();
        std::fs::write(repo.join("new.txt"), "unrelated user content").unwrap();
        let failed = apply(&mut store, &begun, false);
        assert_eq!(failed["status"], "needs_recovery");
        assert_eq!(
            std::fs::read_to_string(repo.join("new.txt")).unwrap(),
            "unrelated user content"
        );
        std::fs::remove_file(repo.join("new.txt")).unwrap();
        let recovered = apply(&mut store, &failed, false);
        assert_eq!(recovered["status"], "applied");
        assert_eq!(
            verification::snapshot(&repo).unwrap().digest,
            plan.source_digest
        );
    }
    #[test]
    fn failed_integration_audit_retains_durable_applying_state_for_recovery() {
        let (_temp, _lock, mut store, execution, repo, _source) = fixture();
        let prepared = prepare(&mut store, &execution);
        let begun = begin(&mut store, &prepared);
        let operation = req(Operation::IntegrationApply {
            integration_id: begun["id"].as_str().unwrap().into(),
            expected_revision: 2,
            rollback: false,
        });
        store.connection.execute_batch("CREATE TRIGGER fail_integration_audit BEFORE INSERT ON events BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
        assert!(store.execute(&operation).is_err());
        assert_eq!(
            std::fs::read_to_string(repo.join("index.html")).unwrap(),
            "after"
        );
        store
            .connection
            .execute_batch("DROP TRIGGER fail_integration_audit")
            .unwrap();
        let recovered = store.execute(&operation).unwrap();
        assert_eq!(recovered["status"], "applied");
        assert!(
            store
                .connection
                .execute("DELETE FROM integration_events", [])
                .is_err()
        );
    }
    #[test]
    fn rollback_restores_only_owned_images_and_preserves_unrelated_changes() {
        let (_temp, _lock, mut store, execution, repo, _source) = fixture();
        let prepared = prepare(&mut store, &execution);
        let begun = begin(&mut store, &prepared);
        std::fs::write(repo.join("index.html"), "after").unwrap();
        std::fs::write(repo.join("personal.txt"), "keep this unrelated edit").unwrap();
        let rolled = apply(&mut store, &begun, true);
        assert_eq!(rolled["status"], "rolled_back");
        assert_eq!(
            std::fs::read_to_string(repo.join("index.html")).unwrap(),
            "before"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("personal.txt")).unwrap(),
            "keep this unrelated edit"
        );
        assert_eq!(
            std::fs::metadata(repo.join("index.html"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}
