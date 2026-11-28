mod check_runner;
mod onboarding;
use clap::{Parser, Subcommand};
use mother_runtime::{
    Error, Result, config,
    continuity::{DecisionInput, HandoffInput},
    github::{
        self, GithubIdentityAttach, GithubIdentityRevoke, GithubIdentityStatus, GithubOperation,
    },
    mcp,
    personas::{PersonaClaim, PersonaInput, PersonaStatus, PersonaStatusChange, PersonaUpdate},
    protocol::{ContextKind, Operation, PROTOCOL_VERSION, Request},
    provider, runtime,
    tasks::{CheckpointInput, TaskInput, TaskState, TaskTransition},
    workers::{
        WorkerAbandonInput, WorkerAdapter, WorkerExecutionStatus, WorkerHeartbeatInput,
        WorkerLeaseInput, WorkerMockInput, WorkerProcessAttachInput, WorkerProcessFinishInput,
        WorkerProcessOutcome, WorkerReleaseInput, WorkerReleaseOutcome,
        WorkerWorkspaceCleanupInput, WorkerWorkspaceInput,
    },
};
use std::{
    io::{Read, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command as ProcessCommand, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Parser)]
#[command(
    name = "motherctl",
    version,
    about = "Persistent local engineering context"
)]
struct Cli {
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    /// Emit compact JSON. The default is indented JSON.
    #[arg(long, global = true)]
    json: bool,
    /// Stable retry key for mutations. Reuse only with the identical command.
    #[arg(long, global = true)]
    request_id: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Initialize private configuration and database; safe to repeat offline.
    Init,
    /// Start the canonical service in the background, initializing private state if needed.
    Start,
    /// Open the live terminal dashboard.
    Ui {
        /// Print one dashboard frame without requiring a terminal.
        #[arg(long)]
        once: bool,
    },
    /// Connect this trusted project to Mother in Codex CLI and VS Code.
    SetupCodex,
    /// Run the canonical local service in the foreground.
    Serve,
    /// Serve MCP over stdio, forwarding requests to the existing runtime.
    Mcp,
    /// Check configuration, database integrity and service availability.
    Doctor,
    /// Query the running service.
    Status,
    #[command(subcommand)]
    Checks(Checks),
    #[command(subcommand)]
    Reviews(Reviews),
    #[command(subcommand)]
    Integrations(Integrations),
    #[command(subcommand)]
    Projects(Projects),
    #[command(subcommand)]
    Context(Context),
    #[command(subcommand)]
    Decisions(Decisions),
    #[command(subcommand)]
    Handoff(Handoff),
    #[command(subcommand)]
    Tasks(Tasks),
    #[command(subcommand)]
    Personas(Personas),
    #[command(subcommand)]
    Github(Github),
    #[command(subcommand)]
    Workers(Workers),
    /// Internal deterministic helper launched by `workers run`; not a public adapter.
    #[command(name = "__mock-worker", hide = true)]
    MockWorker(MockWorkerArgs),
    History {
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
}

#[derive(Subcommand)]
enum Integrations {
    Preview {
        #[arg(long)]
        execution: String,
    },
    Apply {
        #[arg(long)]
        execution: String,
        #[arg(long)]
        expected_plan_digest: String,
    },
    Recover {
        #[arg(long)]
        integration: String,
        #[arg(long)]
        expected_revision: u64,
        #[arg(long)]
        rollback: bool,
    },
    Complete {
        #[arg(long)]
        integration: String,
        #[arg(long)]
        expected_revision: u64,
    },
    Inspect {
        #[arg(long)]
        integration: String,
    },
    List {
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        task: Option<String>,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
}

#[derive(Subcommand)]
enum Reviews {
    /// Read objective, criterion indexes, source digest and current assessments.
    Preview {
        #[arg(long)]
        execution: String,
    },
    /// Record a local operator assessment; does not complete or integrate output.
    Record {
        #[arg(long)]
        execution: String,
        #[arg(long)]
        criterion: u32,
        #[arg(long, value_enum)]
        decision: mother_runtime::reviews::ReviewDecision,
        #[arg(long)]
        reason: String,
        #[arg(long = "check")]
        checks: Vec<String>,
        #[arg(long)]
        expected_task_revision: u64,
        #[arg(long)]
        expected_worker_revision: u64,
        #[arg(long)]
        expected_snapshot: String,
        #[arg(long)]
        expected_review_id: Option<String>,
    },
    Inspect {
        #[arg(long)]
        review: String,
    },
    List {
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
}

#[derive(Subcommand)]
enum Checks {
    /// Discover project-declared commands without executing them.
    Discover {
        #[arg(long)]
        execution: String,
    },
    /// Run an explicitly selected check in a retained worker worktree.
    Run {
        #[arg(long)]
        execution: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        timeout_seconds: Option<u64>,
        #[arg(long)]
        expected_snapshot: Option<String>,
        #[arg(long)]
        expected_task_revision: Option<u64>,
        #[arg(long)]
        expected_command: Option<String>,
        #[arg(last = true)]
        command: Vec<String>,
    },
    Inspect {
        #[arg(long)]
        check: String,
    },
    List {
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        execution: Option<String>,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Mark lost check supervision without signaling a stored PID.
    Abandon {
        #[arg(long)]
        check: String,
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum Projects {
    Inspect {
        #[arg(long)]
        project: String,
    },
    Attach {
        #[arg(long)]
        name: String,
        #[arg(long)]
        repository: PathBuf,
    },
    List {
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
}

#[derive(Subcommand)]
enum Context {
    Record {
        #[arg(long)]
        project: String,
        #[arg(long, value_enum)]
        kind: ContextKind,
        #[arg(long)]
        content: String,
        #[arg(long)]
        source: String,
        #[arg(long)]
        expected_revision: Option<u64>,
    },
    Get {
        #[arg(long)]
        project: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
}

#[derive(Subcommand)]
enum Decisions {
    Record {
        #[arg(long)]
        project: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        decision: String,
        #[arg(long)]
        rationale: String,
        #[arg(long = "alternative")]
        alternatives: Vec<String>,
        #[arg(long)]
        source: String,
        #[arg(long)]
        supersedes: Option<String>,
        #[arg(long)]
        expected_revision: Option<u64>,
    },
    List {
        #[arg(long)]
        project: String,
        #[arg(long)]
        include_superseded: bool,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    Inspect {
        #[arg(long)]
        decision: String,
    },
}

#[derive(Subcommand)]
enum Handoff {
    /// Read a structured, bounded handoff submission from JSON.
    Create {
        #[arg(long)]
        file: PathBuf,
    },
    Show {
        #[arg(long)]
        handoff: String,
    },
    List {
        #[arg(long)]
        project: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Claim one unchanged handoff for continuation; does not start a worker.
    Resume {
        #[arg(long)]
        handoff: String,
        #[arg(long)]
        recipient: String,
        #[arg(long)]
        expected_revision: u64,
    },
}

#[derive(Subcommand)]
enum Tasks {
    Create {
        #[arg(long)]
        file: PathBuf,
    },
    Inspect {
        #[arg(long)]
        task: String,
    },
    List {
        #[arg(long)]
        project: String,
        #[arg(long, value_enum)]
        state: Option<TaskState>,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Change host-tracked state; does not launch or cancel a worker process.
    Transition {
        #[arg(long)]
        task: String,
        #[arg(long, value_enum)]
        state: TaskState,
        #[arg(long)]
        source: String,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        owner_label: Option<String>,
        #[arg(long)]
        expected_task_revision: u64,
        #[arg(long)]
        persona: Option<String>,
        #[arg(long)]
        expected_persona_revision: Option<u64>,
        #[arg(long)]
        expected_project_revision: Option<u64>,
    },
    /// Record progress and observe the task contract's repository files.
    Checkpoint {
        #[arg(long)]
        file: PathBuf,
    },
    History {
        #[arg(long)]
        task: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },

    Checkpoints {
        #[arg(long)]
        task: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
}

#[derive(Subcommand)]
enum Personas {
    /// Create a persona from a bounded JSON definition.
    Create {
        #[arg(long)]
        file: PathBuf,
    },
    List {
        #[arg(long, value_enum)]
        status: Option<PersonaStatus>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    Inspect {
        #[arg(long)]
        persona: String,
    },
    /// Replace a persona definition using its current revision.
    Edit {
        #[arg(long)]
        persona: String,
        #[arg(long)]
        expected_revision: u64,
        #[arg(long)]
        file: PathBuf,
    },
    Disable {
        #[arg(long)]
        persona: String,
        #[arg(long)]
        expected_revision: u64,
    },
    Enable {
        #[arg(long)]
        persona: String,
        #[arg(long)]
        expected_revision: u64,
    },
    Archive {
        #[arg(long)]
        persona: String,
        #[arg(long)]
        expected_revision: u64,
    },
    History {
        #[arg(long)]
        persona: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
}

#[derive(Subcommand)]
enum Github {
    /// Create an isolated, empty GitHub CLI profile directory.
    Profile {
        #[arg(long, default_value = "github.com")]
        host: String,
    },
    /// Verify a completed gh login read-only and record its authorized identity.
    Connect {
        #[arg(long)]
        profile: String,
        #[arg(long, default_value = "github.com")]
        host: String,
        #[arg(long)]
        persona: String,
        #[arg(long)]
        expected_persona_revision: u64,
    },
    List {
        #[arg(long, value_enum)]
        status: Option<GithubIdentityStatus>,
        #[arg(long)]
        persona: Option<String>,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    Inspect {
        #[arg(long)]
        identity: String,
    },
    /// Stop future operations for an identity without deleting history.
    Revoke {
        #[arg(long)]
        identity: String,
        #[arg(long)]
        expected_revision: u64,
    },
    History {
        #[arg(long)]
        identity: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
}

#[derive(Subcommand)]
enum Workers {
    /// List ready tasks whose dependencies are completed and that have no unexpired lease.
    Eligible {
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    List {
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, value_enum)]
        status: Option<WorkerExecutionStatus>,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    Inspect {
        #[arg(long)]
        execution: String,
    },
    History {
        #[arg(long)]
        execution: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Acquire a coordination lease; this does not start or supervise a process.
    Lease {
        #[arg(long)]
        task: String,
        #[arg(long)]
        worker_label: String,
        #[arg(long, value_enum, default_value_t = WorkerAdapter::Mock)]
        adapter: WorkerAdapter,
        #[arg(long, default_value_t = 120)]
        lease_seconds: u32,
        #[arg(long, default_value_t = 4)]
        max_active: u32,
        #[arg(long)]
        expected_task_revision: Option<u64>,
        #[arg(long)]
        expected_project_revision: Option<u64>,
    },
    Heartbeat {
        #[arg(long)]
        execution: String,
        #[arg(long)]
        expected_revision: u64,
        #[arg(long, default_value_t = 120)]
        lease_seconds: u32,
    },
    /// Record a deterministic mock checkpoint without editing files or completing the task.
    Mock {
        #[arg(long)]
        execution: String,
        #[arg(long)]
        expected_revision: u64,
        #[arg(long, default_value_t = 120)]
        lease_seconds: u32,
        #[arg(long)]
        summary: String,
        #[arg(long = "work-remaining")]
        work_remaining: Vec<String>,
        #[arg(long = "blocker")]
        blockers: Vec<String>,
    },
    Release {
        #[arg(long)]
        execution: String,
        #[arg(long)]
        expected_revision: u64,
        #[arg(long, value_enum)]
        outcome: WorkerReleaseOutcome,
        #[arg(long)]
        summary: Option<String>,
    },
    /// Acquire a lease, create an isolated worktree, and supervise an execution adapter.
    Run {
        #[arg(long)]
        task: String,
        #[arg(long)]
        worker_label: String,
        #[arg(long, value_enum, default_value_t = WorkerAdapter::Mock)]
        adapter: WorkerAdapter,
        #[arg(long, default_value_t = 120)]
        lease_seconds: u32,
        #[arg(long, default_value_t = 4)]
        max_active: u32,
        #[arg(long, default_value_t = 300)]
        timeout_seconds: u64,
        /// Reject a launch if the task changed after operator confirmation.
        #[arg(long)]
        expected_task_revision: Option<u64>,
        /// Codex model name (optional), or required provider/model for OpenCode.
        #[arg(long)]
        model: Option<String>,
        /// Optional OpenCode agent name.
        #[arg(long)]
        agent: Option<String>,
        /// Required spending ceiling reported by OpenCode for the opencode adapter.
        #[arg(long)]
        max_cost_usd: Option<f64>,
        #[arg(long, default_value_t = 20)]
        max_steps: u32,
        #[arg(long, default_value_t = 100)]
        helper_delay_ms: u64,
        #[arg(long, default_value_t = 0)]
        helper_exit_code: i32,
    },
    /// Mark a crashed supervisor's active process as lost and block its task.
    Abandon {
        #[arg(long)]
        execution: String,
        /// Abandon even when the recorded PID still exists.
        #[arg(long)]
        force: bool,
    },
    /// Remove an inactive worker worktree and mark its workspace cleaned up.
    Cleanup {
        #[arg(long)]
        execution: String,
    },
    /// Expire overdue leases and return their assigned/running tasks to the queue.
    Recover,
}

#[derive(clap::Args)]
struct MockWorkerArgs {
    #[arg(long)]
    parent_pid: u32,
    #[arg(long)]
    execution: String,
    #[arg(long, default_value_t = 100)]
    delay_ms: u64,
    #[arg(long, default_value_t = 0)]
    exit_code: i32,
}

fn persona_claim(
    persona: Option<String>,
    expected_revision: Option<u64>,
) -> Result<Option<PersonaClaim>> {
    match (persona, expected_revision) {
        (None, None) => Ok(None),
        (Some(persona_id), Some(expected_revision)) => Ok(Some(PersonaClaim {
            persona_id,
            expected_revision,
        })),
        _ => Err(Error::Invalid(
            "persona and expected_persona_revision must be supplied together".into(),
        )),
    }
}

fn handoff_file(path: PathBuf) -> Result<HandoffInput> {
    submission_file(path, 32_768)
}

fn submission_file<T: serde::de::DeserializeOwned>(path: PathBuf, limit: u64) -> Result<T> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(Error::Invalid(format!(
            "submission JSON file exceeds {limit} bytes"
        )));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| Error::Invalid("JSON does not match the submission schema".into()))
}

fn output(value: &impl serde::Serialize, compact: bool) -> Result<()> {
    use std::io::Write;
    let mut stdout = std::io::stdout().lock();
    if compact {
        serde_json::to_writer(&mut stdout, value)?;
    } else {
        serde_json::to_writer_pretty(&mut stdout, value)?;
    }
    writeln!(stdout)?;
    Ok(())
}

async fn run(cli: Cli) -> Result<bool> {
    let dir = match cli.data_dir {
        Some(path) => path,
        None => config::default_dir()?,
    };
    match cli.command {
        Command::Init => {
            config::initialize(&dir)?;
            output(
                &serde_json::json!({"initialized":true,"data_dir":dir,"schema_version":mother_runtime::store::SCHEMA_VERSION}),
                cli.json,
            )?;
            Ok(true)
        }
        Command::Start => {
            onboarding::start(&dir).await?;
            output(
                &serde_json::json!({"running":true,"data_dir":dir}),
                cli.json,
            )?;
            Ok(true)
        }
        Command::Ui { once } => {
            onboarding::start(&dir).await?;
            mother_runtime::tui::run(dir, once).await?;
            Ok(true)
        }
        Command::SetupCodex => {
            onboarding::setup_codex(&dir).await?;
            Ok(true)
        }
        Command::Serve => {
            runtime::serve(&dir).await?;
            Ok(true)
        }
        Command::Mcp => {
            mcp::serve(dir).await?;
            Ok(true)
        }
        Command::Integrations(command) => match command {
            Integrations::Apply {
                execution,
                expected_plan_digest,
            } => {
                let key = cli
                    .request_id
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                let prepared = integration_step(
                    &dir,
                    &format!("{key}/prepare"),
                    Operation::IntegrationPrepare {
                        execution_id: execution,
                        expected_plan_digest,
                    },
                )
                .await?;
                let id = prepared["id"].as_str().unwrap().to_owned();
                let begun = integration_step(
                    &dir,
                    &format!("{key}/begin"),
                    Operation::IntegrationBegin {
                        integration_id: id.clone(),
                        expected_revision: 1,
                    },
                )
                .await?;
                let applied = integration_step(
                    &dir,
                    &format!("{key}/apply"),
                    Operation::IntegrationApply {
                        integration_id: id,
                        expected_revision: begun["revision"].as_u64().unwrap(),
                        rollback: false,
                    },
                )
                .await?;
                let ok = applied["status"] == "applied";
                output(&serde_json::json!({"result":applied}), cli.json)?;
                Ok(ok)
            }
            Integrations::Recover {
                integration,
                expected_revision,
                rollback,
            } => {
                let key = cli
                    .request_id
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                let found = integration_step(
                    &dir,
                    &format!("{key}/inspect"),
                    Operation::IntegrationGet {
                        integration_id: integration.clone(),
                    },
                )
                .await?;
                let rev = if !rollback && found["status"] == "prepared" {
                    let begun = integration_step(
                        &dir,
                        &format!("{key}/begin"),
                        Operation::IntegrationBegin {
                            integration_id: integration.clone(),
                            expected_revision,
                        },
                    )
                    .await?;
                    begun["revision"].as_u64().unwrap()
                } else {
                    expected_revision
                };
                let result = integration_step(
                    &dir,
                    &format!("{key}/recover"),
                    Operation::IntegrationApply {
                        integration_id: integration,
                        expected_revision: rev,
                        rollback,
                    },
                )
                .await?;
                let ok = result["status"] != "needs_recovery";
                output(&serde_json::json!({"result":result}), cli.json)?;
                Ok(ok)
            }
            other => {
                let operation = match other {
                    Integrations::Preview { execution } => Operation::IntegrationPreview {
                        execution_id: execution,
                    },
                    Integrations::Inspect { integration } => Operation::IntegrationGet {
                        integration_id: integration,
                    },
                    Integrations::List {
                        project,
                        task,
                        after,
                        limit,
                    } => Operation::IntegrationsList {
                        project_id: project,
                        task_id: task,
                        after,
                        limit,
                    },
                    Integrations::Recover {
                        integration,
                        expected_revision,
                        rollback,
                    } => Operation::IntegrationApply {
                        integration_id: integration,
                        expected_revision,
                        rollback,
                    },
                    Integrations::Complete {
                        integration,
                        expected_revision,
                    } => Operation::IntegrationComplete {
                        integration_id: integration,
                        expected_revision,
                    },
                    Integrations::Apply { .. } => unreachable!(),
                };
                let result = integration_step(
                    &dir,
                    &cli.request_id
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    operation,
                )
                .await?;
                let ok = result["status"] != "needs_recovery";
                output(&serde_json::json!({"result":result}), cli.json)?;
                Ok(ok)
            }
        },
        Command::Reviews(command) => {
            let operation = match command {
                Reviews::Preview { execution } => Operation::ReviewPreview {
                    execution_id: execution,
                },
                Reviews::Inspect { review } => Operation::ReviewGet { review_id: review },
                Reviews::List {
                    task,
                    project,
                    after,
                    limit,
                } => Operation::ReviewsList {
                    task_id: task,
                    project_id: project,
                    after,
                    limit,
                },
                Reviews::Record {
                    execution,
                    criterion,
                    decision,
                    reason,
                    checks,
                    expected_task_revision,
                    expected_worker_revision,
                    expected_snapshot,
                    expected_review_id,
                } => Operation::ReviewRecord(mother_runtime::reviews::ReviewInput {
                    execution_id: execution,
                    criterion_index: criterion,
                    decision,
                    reason,
                    verification_ids: checks,
                    expected_task_revision,
                    expected_worker_revision,
                    expected_snapshot,
                    expected_review_id,
                }),
            };
            submit(&dir, cli.request_id, operation, cli.json).await
        }
        Command::Checks(Checks::Discover { execution }) => {
            let value = check_runner::discover(&dir, &execution).await?;
            output(&serde_json::json!({"result":value}), cli.json)?;
            Ok(true)
        }
        Command::Checks(Checks::Run {
            execution,
            name,
            timeout_seconds,
            expected_snapshot,
            expected_task_revision,
            expected_command,
            command,
        }) => {
            check_runner::run(
                &dir,
                execution,
                name,
                command,
                timeout_seconds,
                expected_snapshot,
                expected_task_revision,
                expected_command,
                cli.json,
            )
            .await
        }
        Command::Checks(Checks::Inspect { check }) => {
            submit(
                &dir,
                None,
                Operation::VerificationGet {
                    verification_id: check,
                },
                cli.json,
            )
            .await
        }
        Command::Checks(Checks::List {
            task,
            project,
            execution,
            after,
            limit,
        }) => {
            submit(
                &dir,
                None,
                Operation::VerificationsList {
                    task_id: task,
                    project_id: project,
                    execution_id: execution,
                    after,
                    limit,
                },
                cli.json,
            )
            .await
        }
        Command::Checks(Checks::Abandon { check, force }) => {
            check_runner::abandon(&dir, check, force, cli.json).await
        }
        Command::Doctor => {
            let result = runtime::doctor(&dir).await;
            let ok = result["ok"] == true;
            output(&result, cli.json)?;
            Ok(ok)
        }
        Command::Github(Github::Profile { host }) => {
            if !github::valid_host(&host) {
                return Err(Error::Invalid(
                    "GitHub host must be a lowercase DNS hostname without a scheme or path".into(),
                ));
            }
            let profile_id = uuid::Uuid::new_v4().to_string();
            let profile_dir = config::github_profile(&dir, &profile_id)?;
            output(
                &serde_json::json!({
                    "profile_id":profile_id,
                    "host":host,
                    "config_dir":profile_dir,
                    "credentials_stored":false,
                    "next_action":"Set GH_CONFIG_DIR to config_dir, run gh auth login --hostname host yourself, then run motherctl github connect with this profile ID."
                }),
                cli.json,
            )?;
            Ok(true)
        }
        Command::Github(Github::Connect {
            profile,
            host,
            persona,
            expected_persona_revision,
        }) => {
            let profile_dir = config::existing_github_profile(&dir, &profile)?;
            let account = github::verify(&profile_dir, &host, std::path::Path::new("gh"))?;
            let operation = Operation::GithubIdentityAttach(GithubIdentityAttach {
                profile_id: profile,
                host,
                login: account.login,
                account_id: account.account_id,
                display_name: account.display_name,
                persona_id: persona,
                expected_persona_revision,
                operations: vec![GithubOperation::Read],
            });
            submit(&dir, cli.request_id, operation, cli.json).await
        }
        Command::Workers(Workers::Run {
            task,
            worker_label,
            adapter,
            lease_seconds,
            max_active,
            timeout_seconds,
            expected_task_revision,
            model,
            agent,
            max_cost_usd,
            max_steps,
            helper_delay_ms,
            helper_exit_code,
        }) => {
            supervised_run(
                &dir,
                task,
                worker_label,
                adapter,
                lease_seconds,
                max_active,
                timeout_seconds,
                expected_task_revision,
                model,
                agent,
                max_cost_usd,
                max_steps,
                helper_delay_ms,
                helper_exit_code,
                cli.json,
            )
            .await
        }
        Command::Workers(Workers::Abandon { execution, force }) => {
            abandon_execution(&dir, execution, force, cli.json).await
        }
        Command::Workers(Workers::Cleanup { execution }) => {
            cleanup_workspace(&dir, execution, cli.json).await
        }
        Command::MockWorker(args) => {
            mock_worker(args)?;
            Ok(true)
        }
        command => {
            let operation = match command {
                Command::Status => Operation::Health,
                Command::Projects(Projects::Inspect { project }) => Operation::ProjectGet {
                    project_id: project,
                },
                Command::Projects(Projects::Attach { name, repository }) => {
                    let path = std::fs::canonicalize(repository)?;
                    Operation::ProjectAttach {
                        name,
                        repository: path
                            .to_str()
                            .ok_or_else(|| Error::Invalid("repository path must be UTF-8".into()))?
                            .into(),
                    }
                }
                Command::Projects(Projects::List { after, limit }) => {
                    Operation::ProjectsList { after, limit }
                }
                Command::Context(Context::Record {
                    project,
                    kind,
                    content,
                    source,
                    expected_revision,
                }) => Operation::ContextRecord {
                    project_id: project,
                    kind,
                    content,
                    source,
                    expected_revision,
                },
                Command::Context(Context::Get {
                    project,
                    after,
                    limit,
                }) => Operation::ContextGet {
                    project_id: project,
                    after,
                    limit,
                },
                Command::History {
                    project,
                    after,
                    limit,
                } => Operation::ActivityGet {
                    project_id: project,
                    after,
                    limit,
                },
                Command::Decisions(Decisions::Record {
                    project,
                    title,
                    decision,
                    rationale,
                    alternatives,
                    source,
                    supersedes,
                    expected_revision,
                }) => Operation::DecisionRecord(DecisionInput {
                    project_id: project,
                    title,
                    decision,
                    rationale,
                    alternatives,
                    source,
                    supersedes,
                    expected_revision,
                }),
                Command::Decisions(Decisions::List {
                    project,
                    include_superseded,
                    after,
                    limit,
                }) => Operation::DecisionsList {
                    project_id: project,
                    include_superseded,
                    after,
                    limit,
                },
                Command::Decisions(Decisions::Inspect { decision }) => Operation::DecisionGet {
                    decision_id: decision,
                },
                Command::Handoff(Handoff::Create { file }) => {
                    Operation::HandoffCreate(Box::new(handoff_file(file)?))
                }
                Command::Handoff(Handoff::Show { handoff }) => Operation::HandoffGet {
                    handoff_id: handoff,
                },
                Command::Handoff(Handoff::List {
                    project,
                    after,
                    limit,
                }) => Operation::HandoffsList {
                    project_id: project,
                    after,
                    limit,
                },
                Command::Handoff(Handoff::Resume {
                    handoff,
                    recipient,
                    expected_revision,
                }) => Operation::HandoffResume {
                    handoff_id: handoff,
                    recipient,
                    expected_revision,
                },
                Command::Tasks(Tasks::Create { file }) => {
                    Operation::TaskCreate(submission_file::<TaskInput>(file, 24 * 1024)?)
                }
                Command::Tasks(Tasks::Inspect { task }) => Operation::TaskGet { task_id: task },
                Command::Tasks(Tasks::List {
                    project,
                    state,
                    after,
                    limit,
                }) => Operation::TasksList {
                    project_id: project,
                    state,
                    after,
                    limit,
                },
                Command::Tasks(Tasks::Transition {
                    task,
                    state,
                    source,
                    reason,
                    owner_label,
                    persona,
                    expected_persona_revision,
                    expected_task_revision,
                    expected_project_revision,
                }) => Operation::TaskTransition(TaskTransition {
                    task_id: task,
                    state,
                    source,
                    reason,
                    owner_label,
                    persona: persona_claim(persona, expected_persona_revision)?,
                    expected_task_revision,
                    expected_project_revision,
                }),
                Command::Tasks(Tasks::Checkpoint { file }) => {
                    Operation::TaskCheckpoint(submission_file::<CheckpointInput>(file, 24 * 1024)?)
                }
                Command::Tasks(Tasks::Checkpoints { task, after, limit }) => {
                    Operation::TaskCheckpointsList {
                        task_id: task,
                        after,
                        limit,
                    }
                }
                Command::Tasks(Tasks::History { task, after, limit }) => {
                    Operation::TaskTransitionsList {
                        task_id: task,
                        after,
                        limit,
                    }
                }
                Command::Personas(Personas::Create { file }) => {
                    Operation::PersonaCreate(submission_file::<PersonaInput>(file, 16 * 1024)?)
                }
                Command::Personas(Personas::List {
                    status,
                    project,
                    after,
                    limit,
                }) => Operation::PersonasList {
                    status,
                    project_id: project,
                    after,
                    limit,
                },
                Command::Personas(Personas::Inspect { persona }) => Operation::PersonaGet {
                    persona_id: persona,
                },
                Command::Personas(Personas::Edit {
                    persona,
                    expected_revision,
                    file,
                }) => Operation::PersonaUpdate(PersonaUpdate {
                    persona_id: persona,
                    expected_revision,
                    input: submission_file::<PersonaInput>(file, 16 * 1024)?,
                }),
                Command::Personas(Personas::Disable {
                    persona,
                    expected_revision,
                }) => Operation::PersonaSetStatus(PersonaStatusChange {
                    persona_id: persona,
                    status: PersonaStatus::Disabled,
                    expected_revision,
                }),
                Command::Personas(Personas::Enable {
                    persona,
                    expected_revision,
                }) => Operation::PersonaSetStatus(PersonaStatusChange {
                    persona_id: persona,
                    status: PersonaStatus::Active,
                    expected_revision,
                }),
                Command::Personas(Personas::Archive {
                    persona,
                    expected_revision,
                }) => Operation::PersonaSetStatus(PersonaStatusChange {
                    persona_id: persona,
                    status: PersonaStatus::Archived,
                    expected_revision,
                }),
                Command::Personas(Personas::History {
                    persona,
                    after,
                    limit,
                }) => Operation::PersonaHistory {
                    persona_id: persona,
                    after,
                    limit,
                },
                Command::Github(Github::List {
                    status,
                    persona,
                    after,
                    limit,
                }) => Operation::GithubIdentitiesList {
                    status,
                    persona_id: persona,
                    after,
                    limit,
                },
                Command::Github(Github::Inspect { identity }) => Operation::GithubIdentityGet {
                    identity_id: identity,
                },
                Command::Github(Github::Revoke {
                    identity,
                    expected_revision,
                }) => Operation::GithubIdentityRevoke(GithubIdentityRevoke {
                    identity_id: identity,
                    expected_revision,
                }),
                Command::Github(Github::History {
                    identity,
                    after,
                    limit,
                }) => Operation::GithubIdentityHistory {
                    identity_id: identity,
                    after,
                    limit,
                },
                Command::Workers(Workers::Eligible { project, limit }) => {
                    Operation::WorkerEligible {
                        project_id: project,
                        limit,
                    }
                }
                Command::Workers(Workers::List {
                    task,
                    project,
                    status,
                    after,
                    limit,
                }) => Operation::WorkerExecutionsList {
                    task_id: task,
                    project_id: project,
                    status,
                    after,
                    limit,
                },
                Command::Workers(Workers::Inspect { execution }) => Operation::WorkerExecutionGet {
                    execution_id: execution,
                },
                Command::Workers(Workers::History {
                    execution,
                    after,
                    limit,
                }) => Operation::WorkerExecutionHistory {
                    execution_id: execution,
                    after,
                    limit,
                },
                Command::Workers(Workers::Lease {
                    task,
                    worker_label,
                    adapter,
                    lease_seconds,
                    max_active,
                    expected_task_revision,
                    expected_project_revision,
                }) => Operation::WorkerLease(WorkerLeaseInput {
                    task_id: task,
                    worker_label,
                    adapter,
                    lease_seconds,
                    max_active,
                    expected_task_revision,
                    expected_project_revision,
                }),
                Command::Workers(Workers::Heartbeat {
                    execution,
                    expected_revision,
                    lease_seconds,
                }) => Operation::WorkerHeartbeat(WorkerHeartbeatInput {
                    execution_id: execution,
                    expected_revision,
                    lease_seconds,
                }),
                Command::Workers(Workers::Mock {
                    execution,
                    expected_revision,
                    lease_seconds,
                    summary,
                    work_remaining,
                    blockers,
                }) => Operation::WorkerMockRun(WorkerMockInput {
                    execution_id: execution,
                    expected_revision,
                    lease_seconds,
                    summary,
                    work_remaining,
                    blockers,
                }),
                Command::Workers(Workers::Release {
                    execution,
                    expected_revision,
                    outcome,
                    summary,
                }) => Operation::WorkerRelease(WorkerReleaseInput {
                    execution_id: execution,
                    expected_revision,
                    outcome,
                    summary,
                }),
                Command::Workers(Workers::Recover) => Operation::WorkerRecover,
                _ => unreachable!(),
            };
            submit(&dir, cli.request_id, operation, cli.json).await
        }
    }
}

async fn request_result(dir: &Path, operation: Operation) -> Result<serde_json::Value> {
    let request = Request {
        version: PROTOCOL_VERSION,
        request_id: uuid::Uuid::new_v4().to_string(),
        operation,
    };
    let response = runtime::call(dir, &request).await?;
    if let Some(error) = response.error {
        return Err(match error.code.as_str() {
            "invalid_request" => Error::Invalid(error.message),
            "conflict" => Error::Conflict(error.message),
            "not_found" => Error::NotFound(error.message),
            "integrity_error" => Error::Integrity(error.message),
            _ => Error::Unavailable(error.message),
        });
    }
    response
        .result
        .ok_or_else(|| Error::Unavailable("runtime returned no result".into()))
}

async fn best_effort_abandon(dir: &Path, execution_id: &str) {
    let Ok(value) = request_result(
        dir,
        Operation::WorkerExecutionGet {
            execution_id: execution_id.into(),
        },
    )
    .await
    else {
        return;
    };
    if value["active"].as_bool() != Some(true) && value["process"]["status"] != "running" {
        return;
    }
    let _ = request_result(
        dir,
        Operation::WorkerAbandon(WorkerAbandonInput {
            execution_id: execution_id.into(),
            expected_revision: value["revision"].as_u64().unwrap(),
        }),
    )
    .await;
}

fn process_exists(pid: u32) -> bool {
    if unsafe { libc::kill(pid as i32, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn valid_commit(commit: &str) -> bool {
    matches!(commit.len(), 40 | 64)
        && commit
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn git(repository: &Path, arguments: &[&str]) -> Result<std::process::Output> {
    let output = ProcessCommand::new("git")
        .current_dir(repository)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "/bin/false")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(arguments)
        .output()?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail.trim();
        let detail = if detail.len() > 4096 {
            let mut end = 4096;
            while !detail.is_char_boundary(end) {
                end -= 1;
            }
            &detail[..end]
        } else {
            detail
        };
        return Err(Error::Conflict(format!(
            "git {} failed: {detail}",
            arguments.join(" ")
        )));
    }
    Ok(output)
}

fn prepare_worktree(dir: &Path, execution_id: &str, repository: &Path) -> Result<String> {
    let root = config::worker_execution_dir(dir, execution_id)?;
    let worktree = root.join("worktree");
    match std::fs::symlink_metadata(&worktree) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Ok(_) => {
            return Err(Error::Conflict(
                "worker worktree path already exists; clean it up or retry with a new lease".into(),
            ));
        }
        Err(error) => return Err(error.into()),
    }
    let head = git(repository, &["rev-parse", "--verify", "HEAD"])?;
    let commit = String::from_utf8(head.stdout)
        .map_err(|_| Error::Invalid("Git HEAD is not UTF-8".into()))?;
    let commit = commit.trim().to_owned();
    if !valid_commit(&commit) {
        return Err(Error::Conflict(
            "repository HEAD is not a supported Git object ID".into(),
        ));
    }
    let worktree_text = worktree
        .to_str()
        .ok_or_else(|| Error::Invalid("worker worktree path must be UTF-8".into()))?;
    git(
        repository,
        &["worktree", "add", "--detach", worktree_text, &commit],
    )?;
    let metadata = std::fs::symlink_metadata(&worktree)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(Error::Integrity(
            "git did not create a real worker worktree directory".into(),
        ));
    }
    Ok(commit)
}

fn capture(mut stream: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        const LIMIT: usize = 64 * 1024;
        let mut result = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let room = LIMIT.saturating_sub(result.len());
                    result.extend_from_slice(&chunk[..read.min(room)]);
                }
            }
        }
        result
    })
}

fn write_log(dir: &Path, execution_id: &str, stdout: &[u8], stderr: &[u8]) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let root = config::worker_execution_dir(dir, execution_id)?;
    let path = root.join("worker.log");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    file.write_all(b"--- stdout ---\n")?;
    file.write_all(stdout)?;
    file.write_all(b"\n--- stderr ---\n")?;
    file.write_all(stderr)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(())
}

fn terminate(child: &mut std::process::Child) -> Result<std::process::ExitStatus> {
    let pid = child.id() as i32;
    // The child starts in its own process group, so terminate the whole group.
    unsafe {
        libc::kill(-pid, libc::SIGTERM);
    }
    for _ in 0..20 {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
    Ok(child.wait()?)
}

fn process_group_exists(pid: i32) -> bool {
    if unsafe { libc::kill(-pid, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

fn terminate_process_group(pid: u32) {
    let pid = pid as i32;
    if !process_group_exists(pid) {
        return;
    }
    unsafe {
        libc::kill(-pid, libc::SIGTERM);
    }
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(20));
        if !process_group_exists(pid) {
            return;
        }
    }
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
}

fn provider_prompt(task: &serde_json::Value, worktree: &Path) -> String {
    let title = task["title"].as_str().unwrap_or("Untitled task");
    let objective = task["objective"].as_str().unwrap_or("");
    let source = task["source"].as_str().unwrap_or("unknown");
    let outcomes = mother_runtime::tasks::outcome_criteria(task).unwrap_or_default();
    let criteria = if outcomes.is_empty() {
        "- Use the objective above; no additional outcomes specified.".into()
    } else {
        outcomes
            .iter()
            .map(|value| format!("- {value}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let constraints = mother_runtime::tasks::file_constraints(task).unwrap_or_default();
    let files = if constraints.is_empty() {
        "- None. Choose the files and structure needed to implement the objective.".into()
    } else {
        constraints
            .iter()
            .map(|file| match &file.expected_sha256 {
                Some(hash) => format!("- {} (expected sha256 {hash})", file.path),
                None => format!("- {}", file.path),
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "You are an owner-run coding worker managed by Mother.\n\
         Work only inside this Git worktree: {}\n\
         Task: {title}\n\
         Source: {source}\n\n\
         Objective:\n{objective}\n\n\
         Acceptance criteria:\n{criteria}\n\n\
         Optional file constraints:\n{files}\n\n\
         Inspect the repository and describe a brief implementation plan before editing. \
         Determine the implementation files yourself; the user does not have to name them.\n\n\
         Provide meaningful runnable checks through existing project scripts or, when needed, a root mother-checks.json file with a checks array of name, argv and timeout_seconds. \
         Declaring checks does not mean they ran.\n\n\
         Make the requested changes in the worktree and run relevant local checks. \
         Do not claim that Mother completed or verified the task; the runtime observes \
         file constraints and discovered changed files separately. End with a concise summary of changes, files, checks actually performed and acceptance criteria still unverified.",
        worktree.display()
    )
}

fn provider_executable() -> std::ffi::OsString {
    std::env::var_os("MOTHER_OPENCODE_BIN").unwrap_or_else(|| "opencode".into())
}

fn configure_provider_environment(
    command: &mut ProcessCommand,
    dir: &Path,
    execution_id: &str,
) -> Result<()> {
    let root = config::worker_execution_dir(dir, execution_id)?;
    let config = root.join("opencode-config");
    std::fs::create_dir(&config)?;
    command.env_clear();
    for key in [
        "PATH", "HOME", "USER", "LOGNAME", "SHELL", "TMPDIR", "TMP", "TEMP", "LANG", "LC_ALL",
        "TERM",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    for (key, value) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("XDG_") {
            command.env(key, value);
        }
    }
    if let Some(value) = std::env::var_os("OPENCODE_DB") {
        command.env("OPENCODE_DB", value);
    }
    command
        .env("OPENCODE_CONFIG_DIR", &config)
        .env("OPENCODE_DISABLE_PROJECT_CONFIG", "1")
        .env("OPENCODE_DISABLE_AUTOUPDATE", "1")
        .env("NO_COLOR", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "/bin/false");
    Ok(())
}

fn worktree_changes(worktree: &Path) -> Result<Vec<serde_json::Value>> {
    const MAX_CHANGES: usize = 64;
    const MAX_PATH: usize = 256;
    let output = git(
        worktree,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    let mut changes = Vec::new();
    for token in output.stdout.split(|byte| *byte == 0) {
        if changes.len() >= MAX_CHANGES {
            break;
        }
        if token.len() < 4 || token[2] != b' ' {
            continue;
        }
        let status = String::from_utf8_lossy(&token[..2]).into_owned();
        let path = String::from_utf8_lossy(&token[3..]);
        let mut end = path.len().min(MAX_PATH);
        while !path.is_char_boundary(end) {
            end -= 1;
        }
        changes.push(serde_json::json!({"status":status,"path":&path[..end],"path_truncated":end<path.len()}));
    }
    Ok(changes)
}

#[allow(clippy::too_many_arguments)]
async fn supervised_run(
    dir: &Path,
    task: String,
    worker_label: String,
    adapter: WorkerAdapter,
    lease_seconds: u32,
    max_active: u32,
    timeout_seconds: u64,
    expected_task_revision: Option<u64>,
    model: Option<String>,
    agent: Option<String>,
    max_cost_usd: Option<f64>,
    max_steps: u32,
    helper_delay_ms: u64,
    helper_exit_code: i32,
    compact: bool,
) -> Result<bool> {
    let provider = adapter != WorkerAdapter::Mock;
    let codex = adapter == WorkerAdapter::Codex;
    if !(3..=3600).contains(&lease_seconds) {
        return Err(Error::Invalid(
            "lease_seconds must be in 3..=3600 for supervised runs".into(),
        ));
    }
    if !(1..=3600).contains(&timeout_seconds) {
        return Err(Error::Invalid("timeout_seconds must be in 1..=3600".into()));
    }
    if helper_delay_ms > 600_000 {
        return Err(Error::Invalid(
            "helper_delay_ms must be at most 600000".into(),
        ));
    }
    if !(0..=255).contains(&helper_exit_code) {
        return Err(Error::Invalid("helper_exit_code must be in 0..=255".into()));
    }
    if codex {
        if agent.is_some() || max_cost_usd.is_some() {
            return Err(Error::Invalid("Codex uses your existing login; --agent and --max-cost-usd are unsupported (subscription usage is not dollar metered)".into()));
        }
        if model
            .as_ref()
            .is_some_and(|m| m.trim().is_empty() || m.len() > 256 || m.contains('\0'))
            || !(1..=200).contains(&max_steps)
            || helper_delay_ms != 100
            || helper_exit_code != 0
        {
            return Err(Error::Invalid(
                "invalid Codex model, step budget or mock-only helper options".into(),
            ));
        }
        eprintln!(
            "Codex worker uses existing host login and workspace-write sandbox; output requires host review"
        );
    } else if provider {
        let model = model
            .as_deref()
            .filter(|value| {
                value.len() <= 256
                    && !value.contains('\0')
                    && *value == value.trim()
                    && value
                        .split_once('/')
                        .is_some_and(|(provider, name)| !provider.is_empty() && !name.is_empty())
            })
            .ok_or_else(|| {
                Error::Invalid(
                    "the opencode adapter requires --model in provider/model form".into(),
                )
            })?;
        if let Some(agent) = &agent
            && (agent.len() > 128
                || agent.contains('\0')
                || agent != agent.trim()
                || agent.trim().is_empty())
        {
            return Err(Error::Invalid(
                "agent must contain 1..=128 UTF-8 bytes and no NUL".into(),
            ));
        }
        let cost = max_cost_usd.filter(|value| value.is_finite() && *value > 0.0);
        if cost.is_none() {
            return Err(Error::Invalid(
                "the opencode adapter requires a positive --max-cost-usd budget".into(),
            ));
        }
        if !(1..=200).contains(&max_steps) {
            return Err(Error::Invalid("max_steps must be in 1..=200".into()));
        }
        if helper_delay_ms != 100 || helper_exit_code != 0 {
            return Err(Error::Invalid(
                "helper-delay-ms and helper-exit-code apply only to the mock adapter".into(),
            ));
        }
        eprintln!("provider worker model={model}; existing host OpenCode login will be used");
    } else if model.is_some() || agent.is_some() || max_cost_usd.is_some() || max_steps != 20 {
        return Err(Error::Invalid(
            "model, agent, max-cost-usd and non-default max-steps apply only to the opencode adapter"
                .into(),
        ));
    }
    // Install handlers before publishing a lease, so a dashboard can stop its owned supervisor.
    let mut terminate_signal =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt_signal =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let leased = request_result(
        dir,
        Operation::WorkerLease(WorkerLeaseInput {
            task_id: task,
            worker_label,
            adapter,
            lease_seconds,
            max_active,
            expected_task_revision,
            expected_project_revision: None,
        }),
    )
    .await?;
    let execution_id = leased["id"].as_str().unwrap().to_owned();
    let project_id = leased["project_id"].as_str().unwrap().to_owned();
    let project = match request_result(
        dir,
        Operation::ProjectGet {
            project_id: project_id.clone(),
        },
    )
    .await
    {
        Ok(value) => value,
        Err(error) => {
            best_effort_abandon(dir, &execution_id).await;
            return Err(error);
        }
    };
    let repository = PathBuf::from(project["repository"].as_str().unwrap());
    let base_commit = match prepare_worktree(dir, &execution_id, &repository) {
        Ok(value) => value,
        Err(error) => {
            best_effort_abandon(dir, &execution_id).await;
            return Err(error);
        }
    };
    let workspace = match request_result(
        dir,
        Operation::WorkerWorkspaceStart(WorkerWorkspaceInput {
            execution_id: execution_id.clone(),
            expected_revision: leased["revision"].as_u64().unwrap(),
            base_commit,
        }),
    )
    .await
    {
        Ok(value) => value,
        Err(error) => {
            best_effort_abandon(dir, &execution_id).await;
            return Err(error);
        }
    };
    let worktree = match config::worker_execution_dir(dir, &execution_id) {
        Ok(path) => path.join("worktree"),
        Err(error) => {
            best_effort_abandon(dir, &execution_id).await;
            return Err(error);
        }
    };
    let prompt = if provider {
        let task = match request_result(
            dir,
            Operation::TaskGet {
                task_id: leased["task_id"].as_str().unwrap().into(),
            },
        )
        .await
        {
            Ok(value) => value,
            Err(error) => {
                best_effort_abandon(dir, &execution_id).await;
                return Err(error);
            }
        };
        Some(provider_prompt(&task, &worktree))
    } else {
        None
    };
    let provider_state = provider.then(|| {
        Arc::new(Mutex::new(provider::Telemetry {
            adapter: Some(adapter.as_str().into()),
            ..Default::default()
        }))
    });
    let model = model.unwrap_or_default();
    let mut command = if codex {
        let mut command = ProcessCommand::new(
            std::env::var_os("MOTHER_CODEX_BIN").unwrap_or_else(|| "codex".into()),
        );
        command
            .args([
                "exec",
                "--ignore-user-config",
                "--ephemeral",
                "--json",
                "--sandbox",
                "workspace-write",
                "-c",
                "approval_policy=\"never\"",
                "-c",
                "model_provider=\"openai\"",
                "-c",
                "mcp_servers={}",
            ])
            .arg("-C")
            .arg(&worktree);
        if !model.is_empty() {
            command.arg("--model").arg(&model);
        }
        command
            .arg(prompt.as_deref().unwrap_or_default())
            .env_clear();
        for key in [
            "PATH",
            "HOME",
            "USER",
            "LOGNAME",
            "SHELL",
            "TMPDIR",
            "TMP",
            "TEMP",
            "LANG",
            "LC_ALL",
            "TERM",
            "CODEX_HOME",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command
            .env("NO_COLOR", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "/bin/false");
        command
    } else if provider {
        let mut command = ProcessCommand::new(provider_executable());
        command
            .arg("run")
            .arg("--pure")
            .arg("--auto")
            .arg("--format")
            .arg("json")
            .arg("--dir")
            .arg(&worktree)
            .arg("--model")
            .arg(&model)
            .arg("--title")
            .arg(format!("Mother {execution_id}"));
        if let Some(agent) = &agent {
            command.arg("--agent").arg(agent);
        }
        command.arg(prompt.as_deref().unwrap_or_default());
        if let Err(error) = configure_provider_environment(&mut command, dir, &execution_id) {
            best_effort_abandon(dir, &execution_id).await;
            return Err(error);
        }
        command
    } else {
        let executable = match std::env::current_exe() {
            Ok(path) => path,
            Err(error) => {
                best_effort_abandon(dir, &execution_id).await;
                return Err(error.into());
            }
        };
        let mut command = ProcessCommand::new(executable);
        command
            .arg("__mock-worker")
            .arg("--parent-pid")
            .arg(std::process::id().to_string())
            .arg("--execution")
            .arg(&execution_id)
            .arg("--delay-ms")
            .arg(helper_delay_ms.to_string())
            .arg("--exit-code")
            .arg(helper_exit_code.to_string())
            .env_clear()
            .env("HOME", &worktree);
        command
    };
    let mut child = match command
        .current_dir(&worktree)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            best_effort_abandon(dir, &execution_id).await;
            return Err(error.into());
        }
    };
    let process_group = child.id();
    let stdout = match provider_state.clone() {
        Some(state) => child.stdout.take().map(|stream| {
            if codex {
                provider::monitor_codex(stream, state)
            } else {
                provider::monitor(stream, state)
            }
        }),
        None => child.stdout.take().map(capture),
    };
    let stderr = child.stderr.take().map(|stream| {
        if codex {
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut { stream }, &mut std::io::sink());
                Vec::new()
            })
        } else {
            capture(stream)
        }
    });
    let attached = match request_result(
        dir,
        Operation::WorkerProcessAttach(WorkerProcessAttachInput {
            execution_id: execution_id.clone(),
            expected_revision: workspace["revision"].as_u64().unwrap(),
            lease_seconds,
            pid: child.id(),
        }),
    )
    .await
    {
        Ok(value) => value,
        Err(error) => {
            let _ = terminate(&mut child);
            best_effort_abandon(dir, &execution_id).await;
            return Err(error);
        }
    };
    let mut revision = attached["revision"].as_u64().unwrap();
    let interval = Duration::from_secs((lease_seconds / 3).clamp(1, 5) as u64);
    let started = Instant::now();
    let mut heartbeat = Instant::now();
    let mut budget_reason = None;
    let mut stopped = false;
    let status = loop {
        tokio::select! {
            biased;
            _=terminate_signal.recv()=>{stopped=true;},
            _=interrupt_signal.recv()=>{stopped=true;},
            _=tokio::time::sleep(Duration::from_millis(1))=>{},
        }
        if let Some(state) = &provider_state {
            let telemetry = state.lock().unwrap_or_else(|error| error.into_inner());
            if !codex && telemetry.cost_usd > max_cost_usd.unwrap_or(0.0) {
                budget_reason = Some("cost");
            } else if telemetry.steps > u64::from(max_steps)
                || (codex && telemetry.tool_calls > u64::from(max_steps))
            {
                budget_reason = Some("steps");
            }
        }
        if budget_reason.is_none() && started.elapsed() >= Duration::from_secs(timeout_seconds) {
            budget_reason = Some("timeout");
        }
        if budget_reason.is_some() || stopped {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            break terminate(&mut child)?;
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if heartbeat.elapsed() >= interval {
            let value = request_result(
                dir,
                Operation::WorkerHeartbeat(WorkerHeartbeatInput {
                    execution_id: execution_id.clone(),
                    expected_revision: revision,
                    lease_seconds,
                }),
            )
            .await;
            match value {
                Ok(value) => {
                    revision = value["revision"].as_u64().unwrap();
                    heartbeat = Instant::now();
                }
                Err(error) => {
                    let _ = terminate(&mut child);
                    let current = request_result(
                        dir,
                        Operation::WorkerExecutionGet {
                            execution_id: execution_id.clone(),
                        },
                    )
                    .await
                    .ok()
                    .filter(|value| value["process"]["status"] == "running");
                    if let Some(current) = current {
                        let provider_metadata = provider_state.as_ref().map(|state| {
                            let telemetry = state.lock().unwrap_or_else(|error| error.into_inner());
                            telemetry.metadata(
                                &model,
                                max_cost_usd.unwrap_or(0.0),
                                u64::from(max_steps),
                                timeout_seconds,
                                Some("heartbeat_failed"),
                                vec![],
                            )
                        });
                        if request_result(
                            dir,
                            Operation::WorkerProcessFinish(WorkerProcessFinishInput {
                                execution_id: execution_id.clone(),
                                expected_revision: current["revision"].as_u64().unwrap(),
                                outcome: WorkerProcessOutcome::Killed,
                                exit_code: None,
                                provider: provider_metadata,
                            }),
                        )
                        .await
                        .is_err()
                        {
                            best_effort_abandon(dir, &execution_id).await;
                        }
                    }
                    return Err(error);
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    terminate_process_group(process_group);
    let stdout = stdout
        .map(|handle| handle.join().unwrap_or_default())
        .unwrap_or_default();
    let stderr = stderr
        .map(|handle| handle.join().unwrap_or_default())
        .unwrap_or_default();
    if let Err(error) = write_log(dir, &execution_id, &stdout, &stderr) {
        eprintln!("worker process log could not be written: {error}");
    }
    if let Some(state) = &provider_state {
        let telemetry = state.lock().unwrap_or_else(|error| error.into_inner());
        if !codex && telemetry.cost_usd > max_cost_usd.unwrap_or(0.0) {
            budget_reason = Some("cost");
        } else if telemetry.steps > u64::from(max_steps)
            || (codex && telemetry.tool_calls > u64::from(max_steps))
        {
            budget_reason = Some("steps");
        }
    }
    let codex_failed = codex
        && provider_state.as_ref().is_none_or(|s| {
            let t = s.lock().unwrap_or_else(|e| e.into_inner());
            !t.completed || t.failed
        });
    let outcome = if budget_reason.is_some() || stopped {
        WorkerProcessOutcome::Killed
    } else if status.success() && !codex_failed {
        WorkerProcessOutcome::Exited
    } else if status.code().is_some() {
        WorkerProcessOutcome::Failed
    } else {
        WorkerProcessOutcome::Killed
    };
    let provider_metadata = provider_state.as_ref().map(|state| {
        let telemetry = state.lock().unwrap_or_else(|error| error.into_inner());
        let mut observation_failed = false;
        let changes = match worktree_changes(&worktree) {
            Ok(changes) => changes,
            Err(error) => {
                eprintln!("provider worktree observation failed: {error}");
                observation_failed = true;
                Vec::new()
            }
        };
        let mut metadata = telemetry.metadata(
            &model,
            max_cost_usd.unwrap_or(0.0),
            u64::from(max_steps),
            timeout_seconds,
            budget_reason,
            changes,
        );
        metadata["stop_requested"] = serde_json::json!(stopped);
        if observation_failed {
            metadata["worktree_mutation"] = serde_json::Value::Null;
            metadata["workspace_observation_error"] = serde_json::json!("git_status_failed");
        }
        metadata
    });
    let finished = match request_result(
        dir,
        Operation::WorkerProcessFinish(WorkerProcessFinishInput {
            execution_id: execution_id.clone(),
            expected_revision: revision,
            outcome,
            exit_code: status.code(),
            provider: provider_metadata,
        }),
    )
    .await
    {
        Ok(value) => value,
        Err(error) => {
            best_effort_abandon(dir, &execution_id).await;
            return Err(error);
        }
    };
    output(&serde_json::json!({"result":finished}), compact)?;
    Ok(true)
}

async fn abandon_execution(
    dir: &Path,
    execution: String,
    force: bool,
    compact: bool,
) -> Result<bool> {
    let value = request_result(
        dir,
        Operation::WorkerExecutionGet {
            execution_id: execution.clone(),
        },
    )
    .await?;
    let process = &value["process"];
    if process["status"] == "running" && !force {
        let pid = process["pid"]
            .as_u64()
            .ok_or_else(|| Error::Integrity("running process has no PID".into()))?;
        if process_exists(pid as u32) {
            return Err(Error::Conflict(
                "recorded process PID still exists; stop it first or pass --force".into(),
            ));
        }
    }
    let value = request_result(
        dir,
        Operation::WorkerAbandon(WorkerAbandonInput {
            execution_id: execution,
            expected_revision: value["revision"].as_u64().unwrap(),
        }),
    )
    .await?;
    output(&serde_json::json!({"result":value}), compact)?;
    Ok(true)
}

async fn cleanup_workspace(dir: &Path, execution: String, compact: bool) -> Result<bool> {
    let value = request_result(
        dir,
        Operation::WorkerExecutionGet {
            execution_id: execution.clone(),
        },
    )
    .await?;
    if value["active"].as_bool() == Some(true)
        || value["process"]["status"] == "running"
        || value["verification_running"] == true
        || value["integration_pending"] == true
    {
        return Err(Error::Conflict(
            "cannot clean up an active worker execution or running process".into(),
        ));
    }
    let path = value["workspace"]["path"]
        .as_str()
        .ok_or_else(|| Error::Conflict("worker execution has no workspace".into()))?;
    let project = request_result(
        dir,
        Operation::ProjectGet {
            project_id: value["project_id"].as_str().unwrap().into(),
        },
    )
    .await?;
    let repository = PathBuf::from(project["repository"].as_str().unwrap());
    if std::fs::symlink_metadata(path).is_ok() {
        git(&repository, &["worktree", "remove", "--force", path])?;
    }
    git(&repository, &["worktree", "prune"])?;
    let value = request_result(
        dir,
        Operation::WorkerWorkspaceCleanup(WorkerWorkspaceCleanupInput {
            execution_id: execution,
            expected_revision: value["revision"].as_u64().unwrap(),
        }),
    )
    .await?;
    output(&serde_json::json!({"result":value}), compact)?;
    Ok(true)
}

fn mock_worker(args: MockWorkerArgs) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if uuid::Uuid::parse_str(&args.execution).map_or(true, |id| id.to_string() != args.execution) {
        return Err(Error::Invalid(
            "execution must be a canonical lowercase UUID".into(),
        ));
    }
    if args.delay_ms > 600_000 || !(0..=255).contains(&args.exit_code) {
        return Err(Error::Invalid(
            "delay_ms must be <=600000 and exit_code must be in 0..=255".into(),
        ));
    }
    let deadline = Instant::now() + Duration::from_millis(args.delay_ms);
    while Instant::now() < deadline {
        let alive = unsafe { libc::kill(args.parent_pid as i32, 0) };
        if alive != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            return Err(Error::Unavailable("supervisor exited".into()));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(remaining.min(Duration::from_millis(100)));
    }
    if args.exit_code != 0 {
        eprintln!(
            "deterministic mock worker exiting with code {}",
            args.exit_code
        );
        std::process::exit(args.exit_code);
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open("worker-output.txt")?;
    writeln!(file, "mock worker execution {}", args.execution)?;
    file.sync_all()?;
    serde_json::to_writer_pretty(
        std::io::stdout(),
        &serde_json::json!({
            "execution_id":args.execution,
            "artifact":"worker-output.txt",
            "tests_executed":false,
            "completion":false
        }),
    )?;
    println!();
    Ok(())
}

async fn submit(
    dir: &std::path::Path,
    request_id: Option<String>,
    operation: Operation,
    compact: bool,
) -> Result<bool> {
    let request = Request {
        version: PROTOCOL_VERSION,
        request_id: request_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        operation,
    };
    let response = runtime::call(dir, &request).await?;
    let ok = response.error.is_none();
    output(&response, compact)?;
    Ok(ok)
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let compact = cli.json;
    let mcp_stdio = matches!(cli.command, Command::Mcp);
    let code = match run(cli).await {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(error) => {
            // Avoid logging request bodies or database errors containing submitted text.
            let value =
                serde_json::json!({"error":{"code":"command_failed","message":error.to_string()}});
            if mcp_stdio {
                eprintln!("motherctl MCP bridge failed; check runtime and data directory");
            } else {
                let _ = output(&value, compact);
            }
            1
        }
    };
    std::process::exit(code);
}

async fn integration_step(
    dir: &Path,
    key: &str,
    operation: Operation,
) -> Result<serde_json::Value> {
    let response = runtime::call(
        dir,
        &Request {
            version: PROTOCOL_VERSION,
            request_id: key.into(),
            operation,
        },
    )
    .await?;
    if let Some(error) = response.error {
        return Err(Error::Conflict(error.message));
    }
    response
        .result
        .ok_or_else(|| Error::Integrity("missing integration response".into()))
}
