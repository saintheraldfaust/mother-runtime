//! Local operator assessments. These records do not authenticate a reviewer.
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    Accept,
    Reject,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewInput {
    pub execution_id: String,
    /// 0 is the objective; 1 onward are textual acceptance criteria in stored order.
    pub criterion_index: u32,
    pub decision: ReviewDecision,
    pub reason: String,
    pub verification_ids: Vec<String>,
    pub expected_task_revision: u64,
    pub expected_worker_revision: u64,
    pub expected_snapshot: String,
    pub expected_review_id: Option<String>,
}
