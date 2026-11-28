use super::{event, page, pagination, tasks, text, verification};
use crate::{
    Error, Result,
    protocol::Request,
    reviews::{ReviewDecision, ReviewInput},
};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path};
use uuid::Uuid;

fn row(tx: &Transaction<'_>, id: &str) -> Result<Value> {
    tx.query_row("SELECT sequence,id,task_id,project_id,execution_id,task_revision,worker_revision,snapshot_digest,criterion_index,criterion,decision,reason,verification_ids,supersedes,created_at FROM output_reviews WHERE id=?1",[id],|r| {
        let ids:String=r.get(12)?;
        let ids=serde_json::from_str::<Vec<String>>(&ids).map_err(|e|rusqlite::Error::FromSqlConversionFailure(12,rusqlite::types::Type::Text,Box::new(e)))?;
        Ok(json!({"sequence":r.get::<_,i64>(0)?,"id":r.get::<_,String>(1)?,"task_id":r.get::<_,String>(2)?,"project_id":r.get::<_,String>(3)?,"execution_id":r.get::<_,String>(4)?,"task_revision":r.get::<_,i64>(5)?,"worker_revision":r.get::<_,i64>(6)?,"snapshot_digest":r.get::<_,String>(7)?,"criterion_index":r.get::<_,i64>(8)?,"criterion":r.get::<_,String>(9)?,"decision":r.get::<_,String>(10)?,"reason":r.get::<_,String>(11)?,"verification_ids":ids,"supersedes":r.get::<_,Option<String>>(13)?,"created_at":r.get::<_,String>(14)?,"freshness":"not_rechecked","trust":"local_operator_assessment","human_identity_verified":false,"independent_review_verified":false,"behavioral_correctness_verified":false,"task_completed":false,"project_changes_applied":false}))
    }).optional()?.ok_or_else(||Error::NotFound("output review not found".into()))
}
fn latest(tx: &Transaction<'_>, task: &str, index: u32) -> Result<Option<String>> {
    Ok(tx.query_row("SELECT id FROM output_reviews WHERE task_id=?1 AND criterion_index=?2 ORDER BY sequence DESC LIMIT 1",params![task,index],|r|r.get(0)).optional()?)
}
fn fresh(value: &Value, plan: &Value) -> bool {
    value["execution_id"] == plan["execution_id"]
        && value["task_revision"] == plan["task_revision"]
        && value["worker_revision"] == plan["worker_revision"]
        && value["snapshot_digest"] == plan["snapshot"]["digest"]
}
fn idle(tx: &Transaction<'_>, task: &str) -> Result<()> {
    let running: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM verification_runs WHERE task_id=?1 AND status='running')",
        [task],
        |r| r.get(0),
    )?;
    if running {
        return Err(Error::Conflict(
            "wait for active checks before reviewing output".into(),
        ));
    }
    Ok(())
}
pub(super) fn preview(tx: &Transaction<'_>, dir: &Path, execution: &str) -> Result<Value> {
    let mut plan = verification::preview(tx, dir, execution)?;
    let task_id = plan["task_id"].as_str().unwrap();
    idle(tx, task_id)?;
    let task = tasks::get(tx, task_id)?;
    if matches!(
        task["state"].as_str(),
        Some("completed" | "cancelled" | "failed")
    ) {
        return Err(Error::Conflict("terminal tasks cannot be reviewed".into()));
    }
    let mut criteria = vec![task["objective"].as_str().unwrap().to_owned()];
    criteria.extend(crate::tasks::outcome_criteria(&task)?);
    let mut items = Vec::new();
    for (index, criterion) in criteria.into_iter().enumerate() {
        let id = latest(tx, task_id, index as u32)?;
        let review = id.as_deref().map(|id| row(tx, id)).transpose()?;
        let current = review.as_ref().is_some_and(|r| fresh(r, &plan));
        items.push(json!({"index":index,"text":criterion,"latest_review_id":id,"decision":review.as_ref().map(|v|v["decision"].clone()),"current":current}));
    }
    plan["output_assessed_accepted"] = json!(
        items
            .iter()
            .all(|c| c["current"] == true && c["decision"] == "accept")
    );
    let mut stmt=tx.prepare("SELECT id,command FROM verification_runs WHERE execution_id=?1 AND task_revision=?2 AND worker_revision=?3 AND status='passed' AND json_extract(snapshot_before,'$.digest')=?4 AND json_extract(snapshot_after,'$.digest')=?4 ORDER BY sequence DESC LIMIT 8")?;
    let checks=stmt.query_map(params![execution,plan["task_revision"].as_i64().unwrap(),plan["worker_revision"].as_i64().unwrap(),plan["snapshot"]["digest"].as_str().unwrap()],|r| {let command:String=r.get(1)?;Ok(json!({"id":r.get::<_,String>(0)?,"command":serde_json::from_str::<Value>(&command).map_err(|e|rusqlite::Error::FromSqlConversionFailure(1,rusqlite::types::Type::Text,Box::new(e)))?}))})?.collect::<std::result::Result<Vec<_>,_>>()?;
    plan["checks"] = json!(checks);
    plan["criteria"] = json!(items);
    plan["trust"] = json!("local_operator_assessment");
    // Keep preview bounded; review clients need the digest, not each source entry.
    plan["snapshot"].as_object_mut().unwrap().remove("files");
    Ok(plan)
}
pub(super) fn record(
    tx: &Transaction<'_>,
    dir: &Path,
    request: &Request,
    input: &ReviewInput,
) -> Result<Value> {
    text(&input.reason, "review reason", 2048)?;
    if input.verification_ids.len() > 8
        || input.verification_ids.iter().collect::<HashSet<_>>().len()
            != input.verification_ids.len()
    {
        return Err(Error::Invalid(
            "provide at most eight distinct check IDs".into(),
        ));
    }
    if input.decision == ReviewDecision::Accept && input.verification_ids.is_empty() {
        return Err(Error::Invalid(
            "acceptance requires current passing check evidence and an explicit assessment reason"
                .into(),
        ));
    }
    let plan = preview(tx, dir, &input.execution_id)?;
    super::integration::guard(tx, plan["project_id"].as_str().unwrap())?;
    if plan["task_revision"].as_u64() != Some(input.expected_task_revision)
        || plan["worker_revision"].as_u64() != Some(input.expected_worker_revision)
        || plan["snapshot"]["digest"] != input.expected_snapshot
    {
        return Err(Error::Conflict(
            "task, execution or source changed since review; refresh the preview".into(),
        ));
    }
    let criterion = plan["criteria"]
        .as_array()
        .unwrap()
        .get(input.criterion_index as usize)
        .ok_or_else(|| Error::Invalid("unknown criterion index".into()))?;
    if criterion["latest_review_id"].as_str() != input.expected_review_id.as_deref() {
        return Err(Error::Conflict(
            "criterion has a newer assessment; refresh before replacing it".into(),
        ));
    }
    for id in &input.verification_ids {
        let check = verification::get(tx, dir, id, true)?;
        if check["execution_id"] != input.execution_id
            || check["task_id"] != plan["task_id"]
            || check["status"] != "passed"
            || check["evidence_current"] != true
        {
            return Err(Error::Conflict(
                "review references must be current passing checks for the same execution".into(),
            ));
        }
    }
    let id = Uuid::new_v4().to_string();
    tx.execute("INSERT INTO output_reviews(id,task_id,project_id,execution_id,task_revision,worker_revision,snapshot_digest,criterion_index,criterion,decision,reason,verification_ids,supersedes) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",params![id,plan["task_id"].as_str().unwrap(),plan["project_id"].as_str().unwrap(),input.execution_id,input.expected_task_revision as i64,input.expected_worker_revision as i64,input.expected_snapshot,input.criterion_index,criterion["text"].as_str().unwrap(),if input.decision==ReviewDecision::Accept {"accept"}else{"reject"},input.reason,serde_json::to_string(&input.verification_ids)?,input.expected_review_id])?;
    let project = plan["project_id"].as_str().unwrap();
    tx.execute(
        "UPDATE projects SET revision=revision+1 WHERE id=?1",
        [project],
    )?;
    event(
        tx,
        request,
        project,
        &id,
        "output.reviewed",
        "local-operator-review",
        super::revision(tx, project)?,
    )?;
    get(tx, dir, &id)
}
pub(super) fn get(tx: &Transaction<'_>, dir: &Path, id: &str) -> Result<Value> {
    let mut value = row(tx, id)?;
    let current = preview(tx, dir, value["execution_id"].as_str().unwrap()).ok();
    let same = current.as_ref().is_some_and(|p| fresh(&value, p));
    let latest = latest(
        tx,
        value["task_id"].as_str().unwrap(),
        value["criterion_index"].as_u64().unwrap() as u32,
    )?;
    value["latest_for_criterion"] = json!(latest.as_deref() == Some(id));
    value["freshness"] = json!(if same {
        "current"
    } else {
        "stale_or_unavailable"
    });
    value["output_assessed_accepted"] = current
        .map(|p| p["output_assessed_accepted"].clone())
        .unwrap_or(json!(false));
    Ok(value)
}
pub(super) fn list(
    tx: &Transaction<'_>,
    task: Option<&str>,
    project: Option<&str>,
    after: u64,
    limit: u32,
) -> Result<Value> {
    pagination(after, limit)?;
    let mut stmt=tx.prepare("SELECT id FROM output_reviews WHERE (?1 IS NULL OR task_id=?1) AND (?2 IS NULL OR project_id=?2) AND sequence>?3 ORDER BY sequence LIMIT ?4")?;
    let ids = stmt
        .query_map(params![task, project, after as i64, limit + 1], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(page(
        ids.iter()
            .map(|id| row(tx, id))
            .collect::<Result<Vec<_>>>()?,
        limit,
    ))
}
