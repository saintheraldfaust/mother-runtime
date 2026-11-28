//! Terminal forms hold a stable operation ID and the revisions the operator reviewed.
use super::{
    actions::{Action, CommandRequest, ready_states},
    clean, heading,
};
use crate::{
    Error, Result,
    protocol::{Operation, PROTOCOL_VERSION, Request},
    tasks::{AcceptanceCriterion, ArtifactCriterion, TaskInput, TaskState},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap},
};

pub(super) enum Kind {
    Project,
    Task {
        project_id: String,
    },
    Ready {
        task_id: String,
        revision: u64,
        state: TaskState,
    },
    Run {
        task_id: String,
        revision: u64,
    },
    Stop {
        label: String,
    },
    Verify {
        plan: serde_json::Value,
        checks: Vec<crate::verification::CheckCommand>,
    },
    StopCheck {
        supervisor_pid: u32,
    },
    Review {
        plan: serde_json::Value,
    },
    Integrate {
        preview: serde_json::Value,
    },
    CompleteIntegration {
        id: String,
        revision: u64,
    },
    RecoverIntegration {
        id: String,
        revision: u64,
    },
    Info,
    Quit,
}

struct Input {
    label: &'static str,
    value: String,
    cursor: usize,
    multiline: bool,
    limit: usize,
}

impl Input {
    fn new(label: &'static str, value: String, multiline: bool, limit: usize) -> Self {
        Self {
            label,
            cursor: value.len(),
            value,
            multiline,
            limit,
        }
    }
    fn insert(&mut self, text: &str) -> bool {
        let text: String = text
            .chars()
            .filter(|c| !c.is_control() || (self.multiline && *c == '\n'))
            .collect();
        if text.is_empty() || self.value.len() + text.len() > self.limit {
            return false;
        }
        self.value.insert_str(self.cursor, &text);
        self.cursor += text.len();
        true
    }
    fn left(&mut self) {
        self.cursor = self.value[..self.cursor]
            .char_indices()
            .last()
            .map_or(0, |(index, _)| index);
    }
    fn right(&mut self) {
        if let Some(c) = self.value[self.cursor..].chars().next() {
            self.cursor += c.len_utf8();
        }
    }
    fn key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.insert(&c.to_string())
            }
            KeyCode::Enter if self.multiline => self.insert("\n"),
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                let changed = !self.value.is_empty();
                self.value.clear();
                self.cursor = 0;
                changed
            }
            KeyCode::Backspace if self.cursor > 0 => {
                let end = self.cursor;
                self.left();
                self.value.replace_range(self.cursor..end, "");
                true
            }
            KeyCode::Delete if self.cursor < self.value.len() => {
                let start = self.cursor;
                self.right();
                let end = self.cursor;
                self.cursor = start;
                self.value.replace_range(start..end, "");
                true
            }
            KeyCode::Left => {
                self.left();
                false
            }
            KeyCode::Right => {
                self.right();
                false
            }
            KeyCode::Home => {
                self.cursor = 0;
                false
            }
            KeyCode::End => {
                self.cursor = self.value.len();
                false
            }
            _ => false,
        }
    }
}

pub(super) struct Form {
    pub kind: Kind,
    pub id: String,
    pub pending: bool,
    pub error: Option<String>,
    title: &'static str,
    context: String,
    help: &'static str,
    fields: Vec<Input>,
    focused: usize,
    advanced: bool,
    review_scroll: u16,
}

impl Form {
    fn new(
        kind: Kind,
        title: &'static str,
        context: String,
        help: &'static str,
        fields: Vec<Input>,
    ) -> Self {
        Self {
            kind,
            id: uuid::Uuid::new_v4().to_string(),
            pending: false,
            error: None,
            title,
            context,
            help,
            fields,
            focused: 0,
            advanced: false,
            review_scroll: 0,
        }
    }
    pub fn project() -> Self {
        let path = std::env::current_dir().unwrap_or_default();
        Self::new(
            Kind::Project,
            "Register project",
            "Register an existing directory; files and Git history are preserved.".into(),
            "Use an absolute directory path. Registration does not configure Codex MCP or create a Git commit.",
            vec![
                Input::new(
                    "Name",
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    false,
                    256,
                ),
                Input::new(
                    "Directory",
                    path.to_string_lossy().into_owned(),
                    false,
                    4096,
                ),
            ],
        )
    }
    pub fn task(project_id: String, name: String) -> Self {
        Self::new(
            Kind::Task { project_id },
            "Create task",
            format!("Project: {name}. The task starts in created state."),
            "Describe the desired result. The agent chooses implementation files. Ctrl-O opens optional file constraints and dependencies; neither is required.",
            vec![
                Input::new("Title", String::new(), false, 256),
                Input::new("Objective", String::new(), true, 4096),
                Input::new("Acceptance criteria (optional)", String::new(), true, 8192),
                Input::new(
                    "File constraints (optional, advanced)",
                    String::new(),
                    true,
                    8192,
                ),
                Input::new("Dependency task IDs (optional)", String::new(), true, 4096),
            ],
        )
    }
    pub fn ready(task_id: String, revision: u64, state: TaskState, title: String) -> Result<Self> {
        let steps = ready_states(state)?
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(" → ");
        Ok(Self::new(
            Kind::Ready {
                task_id,
                revision,
                state,
            },
            "Mark task ready",
            format!("Task: {title}\n{} → {steps}", state.as_str()),
            "The service checks dependencies and task revisions. This action does not launch a worker or approve the result.",
            vec![],
        ))
    }
    pub fn run(task_id: String, revision: u64, title: String) -> Self {
        Self::new(
            Kind::Run { task_id, revision },
            "Start Codex worker",
            format!("Task: {title}\nThis uses your existing Codex login and subscription."),
            "Codex edits a new worktree from committed HEAD, using workspace-write sandboxing. Put the full implementation brief in the task objective. Success requires later inspection; it does not complete the task.",
            vec![
                Input::new("Timeout in seconds (1–3600)", "300".into(), false, 4),
                Input::new("Step / command limit (1–200)", "20".into(), false, 3),
                Input::new(
                    "Model (optional; leave empty for Codex default)",
                    String::new(),
                    false,
                    256,
                ),
            ],
        )
    }
    pub fn stop(label: String) -> Self {
        Self::new(
            Kind::Stop {
                label: label.clone(),
            },
            "Stop worker",
            format!("Worker: {label}\nStop this execution from the current dashboard session."),
            "The supervisor terminates its worker process group and records a killed process. Its task becomes failed and can be triaged for retry. Files remain in the retained worktree.",
            vec![],
        )
    }
    pub fn loading_checks(id: String) -> Self {
        let mut form = Self::new(
            Kind::Info,
            "Discovering project checks",
            "No project command is being executed.".into(),
            "Reading the retained source snapshot and the project's declared checks.",
            vec![],
        );
        form.id = id;
        form.pending = true;
        form
    }
    pub fn set_review_loading(&mut self) {
        self.title = "Loading output assessment";
        self.help = "Reading criteria, current evidence and retained source. No assessment has been recorded.";
    }
    pub fn integration(preview: serde_json::Value) -> Self {
        Self::new(
            Kind::Integrate { preview },
            "Apply reviewed output",
            "This writes the listed files into the project as unstaged edits.".into(),
            "The service requires current assessments, matching source, original project HEAD and a clean checkout. No commit, index update or task completion. Ctrl-Up/Down scrolls; Enter or Ctrl-S applies.",
            vec![],
        )
    }
    pub fn complete_integration(id: String, revision: u64) -> Self {
        Self::new(
            Kind::CompleteIntegration { id, revision },
            "Complete integrated task",
            "Recheck the applied project, current checks and explicit criterion assessments."
                .into(),
            "This records local task completion. Independent-review gates remain enforced. It does not commit files, authenticate a human or verify arbitrary behavioral correctness.",
            vec![],
        )
    }
    pub fn recover_integration(id: String, revision: u64) -> Self {
        Self::new(Kind::RecoverIntegration{id,revision},"Recover interrupted integration","Resume stored images or restore original files. Divergent user edits are never overwritten.".into(),"Choose resume or rollback. Recovery uses private retained images and verifies each destination before changing it. Ctrl-S confirms.",vec![Input::new("Recovery strategy (resume / rollback)","resume".into(),false,8)])
    }
    pub fn review(plan: serde_json::Value) -> Self {
        let criterion = plan["criteria"]
            .as_array()
            .and_then(|c| {
                c.iter()
                    .find(|c| c["current"] != true || c["decision"] != "accept")
            })
            .and_then(|c| c["index"].as_u64())
            .unwrap_or(0);
        let evidence = if plan["checks"].as_array().is_some_and(|v| !v.is_empty()) {
            "1"
        } else {
            ""
        };
        let fields = vec![
            Input::new(
                "Criterion index (0 = objective)",
                criterion.to_string(),
                false,
                2,
            ),
            Input::new("Decision (accept / reject)", "accept".into(), false, 6),
            Input::new("Assessment reason", String::new(), true, 2048),
            Input::new("Check evidence number", evidence.into(), false, 1),
        ];
        Self::new(Kind::Review {plan},"Assess worker output","Record an explicit local operator assessment; this does not complete the task or apply files.".into(),"Review the criterion and retained output. Accept requires a passing check plus your reason explaining its relevance and any manual inspection. Ctrl-Up/Down scrolls; Ctrl-S records.",fields)
    }
    pub fn checks(plan: serde_json::Value) -> Result<Self> {
        let checks: Vec<crate::verification::CheckCommand> =
            serde_json::from_value(plan["checks"].clone())?;
        if checks.is_empty() {
            return Ok(Self::new(
                Kind::Info,
                "No project checks declared",
                "No check has run and no passing result is recorded.".into(),
                "Ask the coding agent to provide appropriate project scripts or mother-checks.json, then discover again. No filenames or commands need to be guessed by the user.",
                vec![],
            ));
        }
        let selected = checks
            .iter()
            .find(|c| c.name == "test")
            .unwrap_or(&checks[0]);
        let fields = vec![
            Input::new("Check name", selected.name.clone(), false, 128),
            Input::new(
                "Timeout in seconds (1–3600)",
                selected.timeout_seconds.to_string(),
                false,
                4,
            ),
        ];
        let names = checks
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        Ok(Self::new(
            Kind::Verify { plan, checks },
            "Run project check",
            format!(
                "Available checks: {names}\nThis runs project code under your OS user, outside a sandbox."
            ),
            "Review the program and arguments below before Ctrl-S. Ctrl-Up/Down scrolls the command. A command pass is not behavioral approval or task completion.",
            fields,
        ))
    }
    pub fn stop_check(supervisor_pid: u32, name: String) -> Self {
        Self::new(
            Kind::StopCheck { supervisor_pid },
            "Cancel project check",
            format!("Check: {name}"),
            "Only a supervisor owned by this dashboard session can be cancelled. Cancellation waits for confirmed process-group termination and preserves the result and private logs.",
            vec![],
        )
    }
    pub fn quit() -> Self {
        Self::new(
            Kind::Quit,
            "Close dashboard",
            "Worker supervisors launched here continue after you quit.".into(),
            "To stop work first, press Esc, select an owned run in Workers or Checks and press s. Enter detaches this dashboard and leaves the runtime and supervisors running.",
            vec![],
        )
    }
    fn visible_fields(&self) -> usize {
        if matches!(self.kind, Kind::Task { .. }) && !self.advanced {
            3
        } else {
            self.fields.len()
        }
    }
    pub fn key(&mut self, key: KeyEvent) {
        if self.pending {
            return;
        }
        if matches!(
            self.kind,
            Kind::Verify { .. } | Kind::Review { .. } | Kind::Integrate { .. }
        ) && key.modifiers.contains(KeyModifiers::CONTROL)
        {
            match key.code {
                KeyCode::Down => {
                    self.review_scroll = self.review_scroll.saturating_add(1);
                    return;
                }
                KeyCode::Up => {
                    self.review_scroll = self.review_scroll.saturating_sub(1);
                    return;
                }
                _ => {}
            }
        }
        if matches!(self.kind, Kind::Task { .. })
            && key.code == KeyCode::Char('o')
            && key.modifiers.contains(KeyModifiers::CONTROL)
        {
            self.advanced = !self.advanced;
            self.focused = self.focused.min(self.visible_fields().saturating_sub(1));
            return;
        }
        let count = self.visible_fields();
        if count == 0 {
            return;
        }
        match key.code {
            KeyCode::Tab => self.focused = (self.focused + 1) % count,
            KeyCode::BackTab => self.focused = (self.focused + count - 1) % count,
            KeyCode::Enter if !self.fields[self.focused].multiline => {
                self.focused = (self.focused + 1) % count
            }
            _ => {
                if self.fields[self.focused].key(key) {
                    self.edited();
                }
            }
        }
    }
    fn edited(&mut self) {
        self.id = uuid::Uuid::new_v4().to_string();
        self.error = None;
    }
    pub fn paste(&mut self, text: &str) {
        if !self.pending && !self.fields.is_empty() && self.fields[self.focused].insert(text) {
            self.edited();
        }
    }
    pub fn submit_key(&self, key: KeyEvent) -> bool {
        !self.pending
            && ((key.code == KeyCode::Char('s') && key.modifiers.contains(KeyModifiers::CONTROL))
                || (self.fields.is_empty() && key.code == KeyCode::Enter))
    }
    pub fn command(&self) -> Result<CommandRequest> {
        let value = |index: usize| self.fields[index].value.trim().to_owned();
        let operation = match &self.kind {
            Kind::CompleteIntegration { id, revision } => Some(Operation::IntegrationComplete {
                integration_id: id.clone(),
                expected_revision: *revision,
            }),
            Kind::Review { plan } => {
                let index = value(0)
                    .parse::<u32>()
                    .map_err(|_| Error::Invalid("invalid criterion index".into()))?;
                let criterion = plan["criteria"]
                    .as_array()
                    .and_then(|c| c.get(index as usize))
                    .ok_or_else(|| Error::Invalid("choose a listed criterion index".into()))?;
                let decision = match value(1).as_str() {
                    "accept" => crate::reviews::ReviewDecision::Accept,
                    "reject" => crate::reviews::ReviewDecision::Reject,
                    _ => return Err(Error::Invalid("decision must be accept or reject".into())),
                };
                if value(2).is_empty() {
                    return Err(Error::Invalid("an assessment reason is required".into()));
                }
                let ids = if value(3).is_empty() {
                    vec![]
                } else {
                    let index = value(3)
                        .parse::<usize>()
                        .ok()
                        .and_then(|n| n.checked_sub(1))
                        .ok_or_else(|| Error::Invalid("choose a listed evidence number".into()))?;
                    vec![
                        plan["checks"]
                            .as_array()
                            .and_then(|c| c.get(index))
                            .and_then(|c| c["id"].as_str())
                            .ok_or_else(|| Error::Invalid("unknown check evidence number".into()))?
                            .to_owned(),
                    ]
                };
                if decision == crate::reviews::ReviewDecision::Accept && ids.is_empty() {
                    return Err(Error::Invalid(
                        "accept requires current passing check evidence".into(),
                    ));
                }
                Some(Operation::ReviewRecord(crate::reviews::ReviewInput {
                    execution_id: plan["execution_id"].as_str().unwrap().into(),
                    criterion_index: index,
                    decision,
                    reason: value(2),
                    verification_ids: ids,
                    expected_task_revision: plan["task_revision"].as_u64().unwrap(),
                    expected_worker_revision: plan["worker_revision"].as_u64().unwrap(),
                    expected_snapshot: plan["snapshot"]["digest"].as_str().unwrap().into(),
                    expected_review_id: criterion["latest_review_id"].as_str().map(str::to_owned),
                }))
            }
            Kind::Project => {
                let repository = value(1);
                if value(0).is_empty() || !std::path::Path::new(&repository).is_absolute() {
                    return Err(Error::Invalid(
                        "enter a project name and an absolute directory path".into(),
                    ));
                }
                Some(Operation::ProjectAttach {
                    name: value(0),
                    repository,
                })
            }
            Kind::Task { project_id } => {
                if value(0).is_empty() || value(1).is_empty() {
                    return Err(Error::Invalid(
                        "title and objective are required; filenames are chosen by the agent"
                            .into(),
                    ));
                }
                let outcomes: Vec<_> = value(2)
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned)
                    .collect();
                if outcomes.len() > 16 || outcomes.iter().any(|criterion| criterion.len() > 1024) {
                    return Err(Error::Invalid(
                        "provide at most 16 acceptance criteria, each up to 1024 bytes".into(),
                    ));
                }
                let files: Vec<_> = value(3)
                    .lines()
                    .map(str::trim)
                    .filter(|path| !path.is_empty())
                    .map(str::to_owned)
                    .collect();
                if files.len() > 16 || files.iter().any(|path| !crate::evidence::valid_path(path)) {
                    return Err(Error::Invalid(
                        "optional file constraints must be normalized relative paths, at most 16"
                            .into(),
                    ));
                }
                let dependencies: Vec<_> = value(4)
                    .lines()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned)
                    .collect();
                if dependencies
                    .iter()
                    .any(|id| uuid::Uuid::parse_str(id).is_err())
                {
                    return Err(Error::Invalid(
                        "dependencies must be task IDs, one per line".into(),
                    ));
                }
                Some(Operation::TaskCreate(TaskInput {
                    project_id: project_id.clone(),
                    title: value(0),
                    objective: value(1),
                    source: "tui".into(),
                    acceptance_criteria: outcomes
                        .into_iter()
                        .map(AcceptanceCriterion::Outcome)
                        .collect(),
                    artifact_constraints: files
                        .into_iter()
                        .map(|path| ArtifactCriterion {
                            path,
                            expected_sha256: None,
                        })
                        .collect(),
                    dependencies,
                    review_required: false,
                    persona: None,
                    expected_project_revision: None,
                }))
            }
            _ => None,
        };
        let action = if let Some(operation) = operation {
            Action::Submit(Box::new(Request {
                version: PROTOCOL_VERSION,
                request_id: self.id.clone(),
                operation,
            }))
        } else {
            match &self.kind {
                Kind::Integrate { preview } => Action::Integrate {
                    execution_id: preview["plan"]["execution_id"].as_str().unwrap().into(),
                    digest: preview["plan_digest"].as_str().unwrap().into(),
                },
                Kind::RecoverIntegration { id, revision } => Action::RecoverIntegration {
                    integration_id: id.clone(),
                    revision: *revision,
                    rollback: match value(0).as_str() {
                        "rollback" => true,
                        "resume" => false,
                        _ => return Err(Error::Invalid("choose resume or rollback".into())),
                    },
                },
                Kind::Ready {
                    task_id,
                    revision,
                    state,
                } => Action::Ready {
                    task_id: task_id.clone(),
                    revision: *revision,
                    state: *state,
                },
                Kind::Run { task_id, revision } => {
                    let timeout = value(0)
                        .parse::<u64>()
                        .ok()
                        .filter(|v| (1..=3600).contains(v))
                        .ok_or_else(|| Error::Invalid("timeout must be 1–3600 seconds".into()))?;
                    let steps = value(1)
                        .parse::<u32>()
                        .ok()
                        .filter(|v| (1..=200).contains(v))
                        .ok_or_else(|| Error::Invalid("step limit must be 1–200".into()))?;
                    Action::Run {
                        task_id: task_id.clone(),
                        revision: *revision,
                        timeout,
                        steps,
                        model: value(2),
                    }
                }
                Kind::Verify { plan, checks } => {
                    let mut command = checks
                        .iter()
                        .find(|command| command.name == value(0))
                        .cloned()
                        .ok_or_else(|| {
                            Error::Invalid("choose one of the discovered check names".into())
                        })?;
                    command.timeout_seconds = value(1)
                        .parse()
                        .map_err(|_| Error::Invalid("invalid check timeout".into()))?;
                    command.validate()?;
                    Action::Verify {
                        execution_id: plan["execution_id"]
                            .as_str()
                            .ok_or_else(|| {
                                Error::Integrity("missing execution in check plan".into())
                            })?
                            .into(),
                        task_revision: plan["task_revision"]
                            .as_u64()
                            .ok_or_else(|| Error::Integrity("missing task revision".into()))?,
                        snapshot: plan["snapshot"]["digest"]
                            .as_str()
                            .ok_or_else(|| Error::Integrity("missing source snapshot".into()))?
                            .into(),
                        command,
                    }
                }
                Kind::StopCheck { supervisor_pid } => Action::StopCheck {
                    supervisor_pid: *supervisor_pid,
                },
                Kind::Stop { label } => Action::Stop {
                    worker_label: label.clone(),
                },
                _ => {
                    return Err(Error::Invalid(
                        "this dialog does not submit a runtime action".into(),
                    ));
                }
            }
        };
        Ok(CommandRequest {
            id: self.id.clone(),
            action,
        })
    }
    pub fn render(&self, frame: &mut Frame) {
        let screen = frame.area();
        let area = Rect::new(
            screen.x + screen.width / 20,
            screen.y + screen.height / 20,
            screen.width.saturating_sub(screen.width / 10),
            screen.height.saturating_sub(screen.height / 10),
        );
        frame.render_widget(Clear, area);
        frame.render_widget(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(" {} ", self.title))
                .border_style(Style::default().fg(Color::Cyan)),
            area,
        );
        let inner = area.inner(ratatui::layout::Margin::new(2, 1));
        let sections = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Length(self.visible_fields() as u16),
                Constraint::Min(3),
                Constraint::Length(4),
                Constraint::Length(3),
            ])
            .split(inner);
        frame.render_widget(
            Paragraph::new(clean(&self.context)).wrap(Wrap { trim: false }),
            sections[0],
        );
        let labels = self
            .fields
            .iter()
            .take(self.visible_fields())
            .enumerate()
            .map(|(index, input)| {
                ListItem::new(format!(
                    "{} {}  {}",
                    if index == self.focused { "›" } else { " " },
                    input.label,
                    clean(&input.value).chars().take(36).collect::<String>()
                ))
                .style(if index == self.focused {
                    Style::default().fg(Color::Cyan)
                } else {
                    Style::default().fg(Color::DarkGray)
                })
            })
            .collect::<Vec<_>>();
        frame.render_widget(List::new(labels), sections[1]);
        if let Kind::Verify { checks, .. } = &self.kind {
            let selected = checks
                .iter()
                .find(|command| command.name == self.fields[0].value.trim());
            let mut lines = vec![Line::raw(
                "Proposed command (each argument is shown as a JSON string):",
            )];
            if let Some(command) = selected {
                for (index, arg) in command.argv.iter().enumerate() {
                    lines.push(Line::raw(format!(
                        "[{index}] {}",
                        serde_json::to_string(arg).unwrap_or_default()
                    )));
                }
                lines.push(Line::raw(format!(
                    "Timeout: {} seconds",
                    self.fields[1].value
                )));
            } else {
                lines.push(Line::raw(
                    "Unknown check name; no command can be submitted.",
                ));
            }
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .scroll((self.review_scroll, 0))
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(" Command review "),
                    ),
                sections[2],
            );
        } else if let Kind::Integrate { preview } = &self.kind {
            let plan = &preview["plan"];
            let mut lines = vec![
                Line::raw(clean(&format!("Destination: {}", plan["repository"]))),
                Line::raw(format!("Base HEAD: {}", plan["head"])),
                Line::raw(format!("Checked source: {}", plan["source_digest"])),
            ];
            for change in plan["changes"].as_array().into_iter().flatten() {
                let action = if change["after"].is_null() {
                    "delete"
                } else if change["before"].is_null() {
                    "add"
                } else {
                    "modify"
                };
                lines.push(Line::raw(clean(&format!("{action} {}", change["path"]))));
                lines.push(Line::raw(format!(
                    "  {} -> {}",
                    change["before"]["sha256"], change["after"]["sha256"]
                )));
            }
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .scroll((self.review_scroll, 0))
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(" Integration preview "),
                    ),
                sections[2],
            );
        } else if let Kind::Review { plan } = &self.kind {
            let mut lines = vec![
                Line::raw(clean(&format!(
                    "Worktree: {}",
                    plan["worktree"].as_str().unwrap_or_default()
                ))),
                Line::raw(format!("Source digest: {}", plan["snapshot"]["digest"])),
                Line::raw("Criteria and latest assessments:"),
            ];
            for c in plan["criteria"].as_array().into_iter().flatten() {
                lines.push(Line::raw(clean(&format!(
                    "{}: {} · decision={} current={}",
                    c["index"],
                    c["text"].as_str().unwrap_or_default(),
                    c["decision"],
                    c["current"]
                ))));
            }
            lines.push(Line::raw("Current passing check evidence:"));
            for (index, c) in plan["checks"].as_array().into_iter().flatten().enumerate() {
                lines.push(Line::raw(clean(&format!(
                    "{}: {}",
                    index + 1,
                    c["command"]
                ))));
            }
            lines.push(Line::raw(format!(
                "Assessment reason: {}",
                clean(&self.fields[2].value)
            )));
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .scroll((self.review_scroll, 0))
                    .block(
                        Block::default()
                            .borders(Borders::ALL)
                            .title(" Criterion review "),
                    ),
                sections[2],
            );
        } else if let Some(input) = self.fields.get(self.focused) {
            let mut shown = input.value.clone();
            shown.insert(input.cursor, '▌');
            let line = input.value[..input.cursor]
                .chars()
                .filter(|c| *c == '\n')
                .count() as u16;
            frame.render_widget(
                Paragraph::new(shown)
                    .wrap(Wrap { trim: false })
                    .scroll((line.saturating_sub(sections[2].height.saturating_sub(3)), 0))
                    .block(Block::default().borders(Borders::ALL).title(input.label)),
                sections[2],
            );
        } else {
            frame.render_widget(
                Paragraph::new(self.help).wrap(Wrap { trim: false }),
                sections[2],
            );
        }
        if !self.fields.is_empty() {
            frame.render_widget(
                Paragraph::new(self.help)
                    .style(Style::default().fg(Color::DarkGray))
                    .wrap(Wrap { trim: false }),
                sections[3],
            );
        }
        let notice = if self.pending {
            "Submitting… waiting for the canonical result.".into()
        } else if let Some(error) = &self.error {
            format!(
                "{} · Esc closes this form; edits get a new retry key.",
                clean(error)
            )
        } else if self.fields.is_empty() {
            "Enter confirms · Esc returns".into()
        } else {
            "Tab fields · Ctrl-O advanced · Enter newline / next · Ctrl-S submit · Esc cancel"
                .into()
        };
        frame.render_widget(
            Paragraph::new(vec![
                Line::styled(
                    notice,
                    Style::default()
                        .fg(if self.error.is_some() {
                            Color::Yellow
                        } else {
                            Color::Cyan
                        })
                        .add_modifier(Modifier::BOLD),
                ),
                heading("", ""),
            ])
            .wrap(Wrap { trim: false }),
            sections[4],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn multiline_task_form_retains_project_and_retry_key_until_edited() {
        let mut form = Form::task("project-a".into(), "Example".into());
        form.paste("Landing page");
        form.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        form.paste("Build a responsive page.\nInclude navigation and a footer.");
        form.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        form.paste("Works on mobile\nIncludes a footer");
        let id = form.id.clone();
        let first = form.command().unwrap();
        let retry = form.command().unwrap();
        assert_eq!(first.id, retry.id);
        let Action::Submit(request) = first.action else {
            panic!("expected task request")
        };
        let Operation::TaskCreate(input) = request.operation else {
            panic!("expected task creation")
        };
        assert_eq!(input.project_id, "project-a");
        assert!(input.objective.contains("\nInclude navigation"));
        assert_eq!(input.acceptance_criteria.len(), 2);
        assert!(input.artifact_constraints.is_empty());
        assert!(!input.review_required);
        form.pending = true;
        form.paste("ignored while pending");
        assert_eq!(form.id, id);
        form.pending = false;
        form.paste("\nSupports keyboard navigation");
        assert_ne!(form.id, id);
        let mut terminal = Terminal::new(TestBackend::new(80, 30)).unwrap();
        terminal.draw(|frame| form.render(frame)).unwrap();
        let rendered = format!("{:?}", terminal.backend().buffer());
        assert!(rendered.contains("Create task"));
        assert!(rendered.contains("Acceptance criteria"));
        assert!(!rendered.contains("File constraints"));
    }

    #[test]
    fn unicode_edits_remain_on_character_boundaries_and_exclude_control_sequences() {
        let mut input = Input::new("Objective", String::new(), true, 64);
        input.insert("hé🙂\nnext");
        input.key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
        input.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        input.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        input.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(input.value, "h🙂\nnext");
        input.insert("\u{1b}[31m\u{7}");
        assert!(!input.value.contains('\u{1b}'));
        assert!(!input.value.contains('\u{7}'));
        assert!(input.value.is_char_boundary(input.cursor));
    }
    #[test]
    fn default_task_flow_needs_only_title_and_objective_and_hides_file_constraints() {
        let mut form = Form::task("project-a".into(), "Example".into());
        form.paste("Build a landing page");
        form.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        form.paste("Create a responsive product landing page");
        assert_eq!(form.visible_fields(), 3);
        let Action::Submit(request) = form.command().unwrap().action else {
            panic!("expected submission")
        };
        let Operation::TaskCreate(input) = request.operation else {
            panic!("expected task")
        };
        assert!(input.acceptance_criteria.is_empty());
        assert!(input.artifact_constraints.is_empty());
        form.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        assert_eq!(form.visible_fields(), 5);
        form.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        form.paste("Works on mobile");
        form.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        form.paste("README.md");
        let Action::Submit(request) = form.command().unwrap().action else {
            panic!("expected submission")
        };
        let Operation::TaskCreate(input) = request.operation else {
            panic!("expected task")
        };
        assert!(
            matches!(&input.acceptance_criteria[0],AcceptanceCriterion::Outcome(text) if text=="Works on mobile")
        );
        assert_eq!(input.artifact_constraints[0].path, "README.md");
    }
    #[test]
    fn check_review_preserves_exact_arguments_and_rejects_unlisted_checks() {
        let plan = serde_json::json!({"execution_id":"execution","task_revision":7,"snapshot":{"digest":"a".repeat(64)},"checks":[{"name":"test","argv":["node","argument with spaces","line\nbreak"],"timeout_seconds":30}]});
        let mut form = Form::checks(plan).unwrap();
        let command = form.command().unwrap();
        let Action::Verify {
            command,
            task_revision,
            snapshot,
            ..
        } = command.action
        else {
            panic!("expected check action")
        };
        assert_eq!(
            command.argv,
            vec!["node", "argument with spaces", "line\nbreak"]
        );
        assert_eq!(task_revision, 7);
        assert_eq!(snapshot, "a".repeat(64));
        let mut terminal = Terminal::new(TestBackend::new(120, 35)).unwrap();
        terminal.draw(|frame| form.render(frame)).unwrap();
        let text = format!("{:?}", terminal.backend().buffer());
        assert!(text.contains("Command review"));
        assert!(text.contains("argument with spaces"));
        form.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        form.paste("unlisted");
        assert!(form.command().is_err());
    }
    #[test]
    fn missing_checks_produce_information_not_synthetic_execution() {
        let form = Form::checks(serde_json::json!({"checks":[]})).unwrap();
        assert!(matches!(form.kind, Kind::Info));
        assert!(form.command().is_err());
        let loading = Form::loading_checks("request".into());
        assert_eq!(loading.id, "request");
        assert!(!loading.submit_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    }
    #[test]
    fn criterion_form_requires_explicit_reason_and_binds_reviewed_evidence() {
        let plan = serde_json::json!({"execution_id":"execution","task_revision":7,"worker_revision":4,"snapshot":{"digest":"a".repeat(64)},"criteria":[{"index":0,"text":"Build a landing page","latest_review_id":null,"current":false}],"checks":[{"id":"check","command":{"name":"test"}}]});
        let mut form = Form::review(plan);
        assert!(
            form.command().is_err(),
            "never accept without an explicit reason"
        );
        form.fields[2].value = "Inspected the page against the objective.".into();
        let first = form.command().unwrap();
        let second = form.command().unwrap();
        assert_eq!(first.id, second.id);
        let Action::Submit(request) = first.action else {
            panic!("expected canonical submission")
        };
        let Operation::ReviewRecord(input) = request.operation else {
            panic!("expected review")
        };
        assert_eq!(input.criterion_index, 0);
        assert_eq!(input.verification_ids, vec!["check"]);
        assert_eq!(input.expected_task_revision, 7);
        assert_eq!(input.expected_worker_revision, 4);
        assert_eq!(input.expected_snapshot, "a".repeat(64));
        let mut terminal = Terminal::new(TestBackend::new(120, 35)).unwrap();
        terminal.draw(|frame| form.render(frame)).unwrap();
        assert!(format!("{:?}", terminal.backend().buffer()).contains("Build a landing page"));
        form.fields[3].value.clear();
        assert!(form.command().is_err());
        form.fields[1].value = "reject".into();
        assert!(
            form.command().is_ok(),
            "rejection can record a manual finding without a passing check"
        );
        form.fields[0].value = "17".into();
        assert!(form.command().is_err());
    }
    #[test]
    fn integration_forms_bind_the_preview_and_separate_completion_and_recovery() {
        let form = Form::integration(
            serde_json::json!({"plan_digest":"digest","plan":{"execution_id":"execution","changes":[]}}),
        );
        assert!(
            matches!(form.command().unwrap().action,Action::Integrate{digest,..} if digest=="digest")
        );
        let complete = Form::complete_integration("integration".into(), 3);
        let Action::Submit(request) = complete.command().unwrap().action else {
            panic!("expected completion request")
        };
        assert!(matches!(
            request.operation,
            Operation::IntegrationComplete {
                expected_revision: 3,
                ..
            }
        ));
        let mut recover = Form::recover_integration("integration".into(), 2);
        assert!(matches!(
            recover.command().unwrap().action,
            Action::RecoverIntegration {
                rollback: false,
                ..
            }
        ));
        recover.fields[0].value = "rollback".into();
        assert!(matches!(
            recover.command().unwrap().action,
            Action::RecoverIntegration { rollback: true, .. }
        ));
        recover.fields[0].value = "overwrite".into();
        assert!(recover.command().is_err());
    }
}
