//! Explicit owner-run check execution. No command execution is exposed over MCP.
use mother_runtime::{
    Error, Result, config,
    protocol::Operation,
    verification::{
        self, CheckCommand, CheckOutcome, VerificationAbandon, VerificationAttach,
        VerificationFinish, VerificationStart,
    },
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn manifest(root: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    let path = root.join(name);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(Error::Invalid(
            "check discovery rejects manifest symlinks, hard links and special files".into(),
        ));
    }
    let mut bytes = Vec::new();
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    file.take(64 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 64 * 1024 {
        return Err(Error::Invalid("check manifest exceeds 64 KiB".into()));
    }
    Ok(Some(bytes))
}
fn discover_commands(root: &Path) -> Result<Vec<CheckCommand>> {
    let mut commands = if let Some(bytes) = manifest(root, "mother-checks.json")? {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Manifest {
            checks: Vec<CheckCommand>,
        }
        serde_json::from_slice::<Manifest>(&bytes)
            .map_err(|_| {
                Error::Invalid(
                    "mother-checks.json requires a checks array of name, argv and timeout_seconds"
                        .into(),
                )
            })?
            .checks
    } else if let Some(bytes) = manifest(root, "package.json")? {
        let package: Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::Invalid("package.json is invalid JSON".into()))?;
        let manager = if root.join("pnpm-lock.yaml").is_file() {
            "pnpm"
        } else if root.join("yarn.lock").is_file() {
            "yarn"
        } else if root.join("bun.lock").is_file() || root.join("bun.lockb").is_file() {
            "bun"
        } else {
            "npm"
        };
        ["test", "build", "lint", "typecheck"]
            .into_iter()
            .filter(|name| {
                package["scripts"][*name]
                    .as_str()
                    .is_some_and(|script| !script.trim().is_empty())
            })
            .map(|name| CheckCommand {
                name: name.into(),
                argv: vec![manager.into(), "run".into(), name.into()],
                timeout_seconds: 300,
            })
            .collect()
    } else if manifest(root, "Cargo.toml")?.is_some() {
        vec![CheckCommand {
            name: "test".into(),
            argv: vec!["cargo".into(), "test".into(), "--locked".into()],
            timeout_seconds: 300,
        }]
    } else {
        Vec::new()
    };
    if commands.len() > 8 {
        return Err(Error::Invalid(
            "check discovery supports at most eight configured checks".into(),
        ));
    }
    let mut names = std::collections::HashSet::new();
    for command in &commands {
        command.validate()?;
        if !names.insert(command.name.clone()) {
            return Err(Error::Invalid(
                "configured check names must be unique".into(),
            ));
        }
    }
    commands.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(commands)
}
pub async fn discover(dir: &Path, execution: &str) -> Result<Value> {
    let mut preview = super::request_result(
        dir,
        Operation::VerificationPreview {
            execution_id: execution.into(),
        },
    )
    .await?;
    let root = preview["worktree"]
        .as_str()
        .ok_or_else(|| Error::Integrity("verification preview has no worktree".into()))?;
    let commands = discover_commands(Path::new(root))?;
    preview["checks"] = json!(commands);
    preview["execution_authorized"] = json!(false);
    preview["notice"] = json!(if commands.is_empty() {
        "No checks discovered. Ask the coding agent to provide project scripts or mother-checks.json; no check is treated as passed."
    } else {
        "Review these commands before explicitly running project code under your OS user."
    });
    Ok(preview)
}
fn capture(mut stream: impl Read + Send + 'static) -> std::thread::JoinHandle<(Vec<u8>, bool)> {
    std::thread::spawn(move || {
        let mut output = Vec::new();
        let mut truncated = false;
        let mut buffer = [0; 8192];
        loop {
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let keep = read.min(verification::LOG_LIMIT.saturating_sub(output.len()));
                    output.extend_from_slice(&buffer[..keep]);
                    truncated |= keep < read;
                }
            }
        }
        (output, truncated)
    })
}
#[allow(clippy::too_many_arguments)]
pub async fn run(
    dir: &Path,
    execution: String,
    name: Option<String>,
    custom: Vec<String>,
    timeout: Option<u64>,
    expected_snapshot: Option<String>,
    expected_task_revision: Option<u64>,
    expected_command: Option<String>,
    compact: bool,
) -> Result<bool> {
    let preview = discover(dir, &execution).await?;
    let mut command = if custom.is_empty() {
        let checks: Vec<CheckCommand> = serde_json::from_value(preview["checks"].clone())?;
        if let Some(name) = name {
            checks.into_iter().find(|c| c.name == name).ok_or_else(|| {
                Error::Invalid("unknown check name; discover the available checks first".into())
            })?
        } else if checks.len() == 1 {
            checks.into_iter().next().unwrap()
        } else {
            return Err(Error::Invalid(
                "select --name from checks discover, or provide an explicit executable after --"
                    .into(),
            ));
        }
    } else {
        CheckCommand {
            name: name.unwrap_or_else(|| "custom".into()),
            argv: custom,
            timeout_seconds: 300,
        }
    };
    if let Some(timeout) = timeout {
        command.timeout_seconds = timeout;
    }
    command.validate()?;
    let command_digest = command_digest(&command)?;
    if expected_command.is_some_and(|expected| expected != command_digest) {
        return Err(Error::Conflict(
            "check command changed since confirmation; discover and review it again".into(),
        ));
    }
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let started = super::request_result(
        dir,
        Operation::VerificationStart(VerificationStart {
            execution_id: execution,
            expected_task_revision: expected_task_revision
                .unwrap_or_else(|| preview["task_revision"].as_u64().unwrap()),
            expected_worker_revision: preview["worker_revision"].as_u64().unwrap(),
            expected_snapshot: expected_snapshot
                .unwrap_or_else(|| preview["snapshot"]["digest"].as_str().unwrap().into()),
            command: command.clone(),
            supervisor_pid: std::process::id(),
        }),
    )
    .await?;
    let id = started["id"].as_str().unwrap().to_owned();
    let root = config::verification_dir(dir, &id)?;
    for stream in ["stdout", "stderr"] {
        config::private_file(&root.join(format!("{stream}.log")))?;
    }
    let home = root.join("home");
    std::fs::DirBuilder::new().mode(0o700).create(&home)?;
    let mut process = Command::new(&command.argv[0]);
    process
        .args(&command.argv[1..])
        .current_dir(preview["worktree"].as_str().unwrap())
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    for key in [
        "PATH",
        "LANG",
        "LC_ALL",
        "TMPDIR",
        "TMP",
        "TEMP",
        "RUSTUP_HOME",
        "CARGO_HOME",
    ] {
        if let Some(value) = std::env::var_os(key) {
            process.env(key, value);
        }
    }
    // Rust toolchains/caches remain host resources, not credential isolation. Other
    // default HOME config and all token/SSH-agent environment overrides are excluded.
    if let Some(host_home) = std::env::var_os("HOME") {
        for (key, suffix) in [("RUSTUP_HOME", ".rustup"), ("CARGO_HOME", ".cargo")] {
            if std::env::var_os(key).is_none() {
                process.env(key, std::path::PathBuf::from(&host_home).join(suffix));
            }
        }
    }
    process
        .env("HOME", &home)
        .env("CI", "1")
        .env("NO_COLOR", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "/bin/false")
        .env("NPM_CONFIG_AUDIT", "false")
        .env("NPM_CONFIG_FUND", "false")
        .env("PYTHONDONTWRITEBYTECODE", "1");
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(_) => {
            let finished = super::request_result(
                dir,
                Operation::VerificationFinish(VerificationFinish {
                    verification_id: id,
                    expected_revision: 1,
                    outcome: CheckOutcome::SpawnFailed,
                    exit_code: None,
                    stdout_truncated: false,
                    stderr_truncated: false,
                }),
            )
            .await?;
            super::output(&json!({"result":finished}), compact)?;
            return Ok(false);
        }
    };
    let group = child.id();
    let stdout = child.stdout.take().map(capture);
    let stderr = child.stderr.take().map(capture);
    let attached = match super::request_result(
        dir,
        Operation::VerificationAttach(VerificationAttach {
            verification_id: id.clone(),
            expected_revision: 1,
            pid: child.id(),
        }),
    )
    .await
    {
        Ok(value) => value,
        Err(error) => {
            let _ = super::terminate(&mut child);
            return Err(error);
        }
    };
    let clock = Instant::now();
    let mut outcome = CheckOutcome::Exited;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if clock.elapsed() >= Duration::from_secs(command.timeout_seconds) {
            outcome = CheckOutcome::TimedOut;
            break super::terminate(&mut child)?;
        }
        tokio::select! {_=terminate.recv()=>{outcome=CheckOutcome::Cancelled;break super::terminate(&mut child)?;},_=interrupt.recv()=>{outcome=CheckOutcome::Cancelled;break super::terminate(&mut child)?;},_=tokio::time::sleep(Duration::from_millis(50))=>{}}
    };
    super::terminate_process_group(group);
    let (out, out_truncated) = stdout
        .map(|thread| thread.join().unwrap_or_default())
        .unwrap_or_default();
    let (err, err_truncated) = stderr
        .map(|thread| thread.join().unwrap_or_default())
        .unwrap_or_default();
    for (stream, bytes) in [("stdout", out), ("stderr", err)] {
        let mut file = config::private_file(&root.join(format!("{stream}.log")))?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    let finished = super::request_result(
        dir,
        Operation::VerificationFinish(VerificationFinish {
            verification_id: id,
            expected_revision: attached["revision"].as_u64().unwrap(),
            outcome,
            exit_code: status.code(),
            stdout_truncated: out_truncated,
            stderr_truncated: err_truncated,
        }),
    )
    .await?;
    super::output(&json!({"result":finished}), compact)?;
    Ok(finished["status"] == "passed")
}
pub fn command_digest(command: &CheckCommand) -> Result<String> {
    use sha2::{Digest, Sha256};
    Ok(Sha256::digest(serde_json::to_vec(command)?)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}
pub async fn abandon(dir: &Path, id: String, force: bool, compact: bool) -> Result<bool> {
    let value = super::request_result(
        dir,
        Operation::VerificationGet {
            verification_id: id.clone(),
        },
    )
    .await?;
    if !force
        && ["supervisor_pid", "pid"].iter().any(|key| {
            value[*key]
                .as_u64()
                .is_some_and(|pid| super::process_exists(pid as u32))
        })
    {
        return Err(Error::Conflict("a recorded verification PID still exists; stop the owned supervisor or explicitly use --force to mark the record lost without signaling it".into()));
    }
    let value = super::request_result(
        dir,
        Operation::VerificationAbandon(VerificationAbandon {
            verification_id: id,
            expected_revision: value["revision"].as_u64().unwrap(),
        }),
    )
    .await?;
    super::output(&json!({"result":value}), compact)?;
    Ok(true)
}
