use crate::continuity::{DecisionInput, HandoffInput};
use crate::github::{GithubIdentityAttach, GithubIdentityRevoke, GithubIdentityStatus};
use crate::personas::{PersonaInput, PersonaStatus, PersonaStatusChange, PersonaUpdate};
use crate::tasks::{CheckpointInput, TaskInput, TaskState, TaskTransition};
use crate::workers::{
    WorkerAbandonInput, WorkerExecutionStatus, WorkerHeartbeatInput, WorkerLeaseInput,
    WorkerMockInput, WorkerProcessAttachInput, WorkerProcessFinishInput, WorkerReleaseInput,
    WorkerWorkspaceCleanupInput, WorkerWorkspaceInput,
};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::verification::{
    VerificationAbandon, VerificationAttach, VerificationFinish, VerificationStart,
};

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME: usize = 65_536;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    pub request_id: String,
    pub operation: Operation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "method",
    content = "params",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Operation {
    Health,
    ProjectAttach {
        name: String,
        repository: String,
    },
    ProjectsList {
        after: u64,
        limit: u32,
    },
    ProjectGet {
        project_id: String,
    },
    ContextRecord {
        project_id: String,
        kind: ContextKind,
        content: String,
        source: String,
        expected_revision: Option<u64>,
    },
    ContextGet {
        project_id: String,
        after: u64,
        limit: u32,
    },
    ActivityGet {
        project_id: Option<String>,
        after: u64,
        limit: u32,
    },
    DecisionRecord(DecisionInput),
    DecisionsList {
        project_id: String,
        include_superseded: bool,
        after: u64,
        limit: u32,
    },
    DecisionGet {
        decision_id: String,
    },
    HandoffCreate(Box<HandoffInput>),
    HandoffsList {
        project_id: String,
        after: u64,
        limit: u32,
    },
    HandoffGet {
        handoff_id: String,
    },
    HandoffResume {
        handoff_id: String,
        recipient: String,
        expected_revision: u64,
    },
    TaskCreate(TaskInput),
    TasksList {
        project_id: String,
        state: Option<TaskState>,
        after: u64,
        limit: u32,
    },
    TaskGet {
        task_id: String,
    },
    TaskTransition(TaskTransition),
    TaskCheckpoint(CheckpointInput),
    TaskCheckpointsList {
        task_id: String,
        after: u64,
        limit: u32,
    },
    TaskTransitionsList {
        task_id: String,
        after: u64,
        limit: u32,
    },
    PersonaCreate(PersonaInput),
    PersonaUpdate(PersonaUpdate),
    PersonaSetStatus(PersonaStatusChange),
    PersonaGet {
        persona_id: String,
    },
    PersonasList {
        status: Option<PersonaStatus>,
        project_id: Option<String>,
        after: u64,
        limit: u32,
    },
    PersonaHistory {
        persona_id: String,
        after: u64,
        limit: u32,
    },
    GithubIdentityAttach(GithubIdentityAttach),
    GithubIdentityRevoke(GithubIdentityRevoke),
    GithubIdentityGet {
        identity_id: String,
    },
    GithubIdentitiesList {
        status: Option<GithubIdentityStatus>,
        persona_id: Option<String>,
        after: u64,
        limit: u32,
    },
    GithubIdentityHistory {
        identity_id: String,
        after: u64,
        limit: u32,
    },
    WorkerEligible {
        project_id: Option<String>,
        limit: u32,
    },
    WorkerExecutionsList {
        task_id: Option<String>,
        project_id: Option<String>,
        status: Option<WorkerExecutionStatus>,
        after: u64,
        limit: u32,
    },
    WorkerExecutionGet {
        execution_id: String,
    },
    WorkerExecutionHistory {
        execution_id: String,
        after: u64,
        limit: u32,
    },
    WorkerLease(WorkerLeaseInput),
    WorkerHeartbeat(WorkerHeartbeatInput),
    WorkerMockRun(WorkerMockInput),
    WorkerRelease(WorkerReleaseInput),
    WorkerWorkspaceStart(WorkerWorkspaceInput),
    WorkerProcessAttach(WorkerProcessAttachInput),
    WorkerProcessFinish(WorkerProcessFinishInput),
    WorkerAbandon(WorkerAbandonInput),
    WorkerWorkspaceCleanup(WorkerWorkspaceCleanupInput),
    VerificationPreview {
        execution_id: String,
    },
    VerificationStart(VerificationStart),
    VerificationAttach(VerificationAttach),
    VerificationFinish(VerificationFinish),
    VerificationAbandon(VerificationAbandon),
    VerificationGet {
        verification_id: String,
    },
    VerificationsList {
        task_id: Option<String>,
        project_id: Option<String>,
        execution_id: Option<String>,
        after: u64,
        limit: u32,
    },
    ReviewPreview {
        execution_id: String,
    },
    ReviewRecord(crate::reviews::ReviewInput),
    ReviewGet {
        review_id: String,
    },
    ReviewsList {
        task_id: Option<String>,
        project_id: Option<String>,
        after: u64,
        limit: u32,
    },
    IntegrationPreview {
        execution_id: String,
    },
    IntegrationPrepare {
        execution_id: String,
        expected_plan_digest: String,
    },
    IntegrationBegin {
        integration_id: String,
        expected_revision: u64,
    },
    IntegrationApply {
        integration_id: String,
        expected_revision: u64,
        rollback: bool,
    },
    IntegrationComplete {
        integration_id: String,
        expected_revision: u64,
    },
    IntegrationGet {
        integration_id: String,
    },
    IntegrationsList {
        project_id: Option<String>,
        task_id: Option<String>,
        after: u64,
        limit: u32,
    },
    WorkerRecover,
}

impl Operation {
    pub fn mutates(&self) -> bool {
        matches!(
            self,
            Self::ProjectAttach { .. }
                | Self::ContextRecord { .. }
                | Self::DecisionRecord(_)
                | Self::HandoffCreate(_)
                | Self::HandoffResume { .. }
                | Self::TaskCreate(_)
                | Self::TaskTransition(_)
                | Self::TaskCheckpoint(_)
                | Self::PersonaCreate(_)
                | Self::PersonaUpdate(_)
                | Self::PersonaSetStatus(_)
                | Self::GithubIdentityAttach(_)
                | Self::GithubIdentityRevoke(_)
                | Self::WorkerLease(_)
                | Self::WorkerHeartbeat(_)
                | Self::WorkerMockRun(_)
                | Self::WorkerRelease(_)
                | Self::WorkerWorkspaceStart(_)
                | Self::WorkerProcessAttach(_)
                | Self::WorkerProcessFinish(_)
                | Self::WorkerAbandon(_)
                | Self::WorkerWorkspaceCleanup(_)
                | Self::VerificationStart(_)
                | Self::VerificationAttach(_)
                | Self::VerificationFinish(_)
                | Self::VerificationAbandon(_)
                | Self::ReviewRecord(_)
                | Self::IntegrationPrepare { .. }
                | Self::IntegrationBegin { .. }
                | Self::IntegrationApply { .. }
                | Self::IntegrationComplete { .. }
                | Self::WorkerRecover
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, clap::ValueEnum, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ContextKind {
    Fact,
    Observation,
    Failure,
    Blocker,
    Objective,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Response {
    pub version: u32,
    pub request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Failure {
    pub code: String,
    pub message: String,
}

impl Response {
    pub fn success(id: String, value: Value) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            request_id: id,
            result: Some(value),
            error: None,
        }
    }
    pub fn failure(id: String, code: &str, message: &str) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            request_id: id,
            result: None,
            error: Some(Failure {
                code: code.into(),
                message: message.into(),
            }),
        }
    }
}
