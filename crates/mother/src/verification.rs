//! Command-check contracts and bounded source snapshots. Neither proves behavioral acceptance.
use crate::{Error, Result, evidence, tasks::ArtifactCriterion};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub const LOG_LIMIT: usize = 64 * 1024;
pub const SNAPSHOT_SCOPE: &str = "bounded_source_files_v1";
pub const EXCLUDED_DIRECTORIES: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".venv",
    "venv",
    "__pycache__",
    ".cache",
    ".mother",
    ".codex",
    ".claude",
    ".idea",
    ".vscode",
];
const MAX_FILES: usize = 256;
const MAX_ENTRIES: usize = 2048;

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckCommand {
    pub name: String,
    /// Executable followed by its arguments. No shell command string is evaluated by Mother.
    pub argv: Vec<String>,
    pub timeout_seconds: u64,
}
impl CheckCommand {
    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty()
            || self.name.len() > 128
            || self.name.trim() != self.name
            || self.name.chars().any(char::is_control)
        {
            return Err(Error::Invalid(
                "check name must contain 1..=128 printable bytes without surrounding whitespace"
                    .into(),
            ));
        }
        if self.argv.is_empty()
            || self.argv.len() > 32
            || self.argv[0].trim().is_empty()
            || self.argv.iter().any(|a| a.len() > 4096 || a.contains('\0'))
            || self.argv.iter().map(String::len).sum::<usize>() > 16 * 1024
        {
            return Err(Error::Invalid(
                "check argv requires an executable and at most 32 bounded arguments, 16 KiB total"
                    .into(),
            ));
        }
        if !(1..=3600).contains(&self.timeout_seconds) {
            return Err(Error::Invalid(
                "check timeout must be 1..=3600 seconds".into(),
            ));
        }
        Ok(())
    }
}
pub fn command_digest(command: &CheckCommand) -> Result<String> {
    Ok(evidence::sha256(&serde_json::to_vec(command)?))
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerificationStart {
    pub execution_id: String,
    pub expected_task_revision: u64,
    pub expected_worker_revision: u64,
    pub expected_snapshot: String,
    pub command: CheckCommand,
    pub supervisor_pid: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerificationAttach {
    pub verification_id: String,
    pub expected_revision: u64,
    pub pid: u32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckOutcome {
    Exited,
    TimedOut,
    Cancelled,
    SpawnFailed,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerificationFinish {
    pub verification_id: String,
    pub expected_revision: u64,
    pub outcome: CheckOutcome,
    pub exit_code: Option<i32>,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerificationAbandon {
    pub verification_id: String,
    pub expected_revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceEntry {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
    pub executable: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceSnapshot {
    pub scope: String,
    pub digest: String,
    pub bytes: u64,
    pub files: Vec<SourceEntry>,
}

pub fn snapshot(root: &Path) -> Result<SourceSnapshot> {
    let mut queue = vec![(PathBuf::new(), 0usize)];
    let mut paths = BTreeMap::new();
    let mut entries = 0;
    let mut directories = Vec::new();
    while let Some((relative, depth)) = queue.pop() {
        if depth > 16 {
            return Err(Error::Invalid(
                "verification snapshot directory depth exceeds 16".into(),
            ));
        }
        let directory = root.join(&relative);
        let before = std::fs::symlink_metadata(&directory)?;
        if !before.is_dir() || before.file_type().is_symlink() {
            return Err(Error::Invalid(
                "verification snapshot requires real directories without symlinks".into(),
            ));
        }
        directories.push((
            directory.clone(),
            before.dev(),
            before.ino(),
            before.mtime(),
            before.mtime_nsec(),
        ));
        for entry in std::fs::read_dir(&directory)? {
            entries += 1;
            if entries > MAX_ENTRIES {
                return Err(Error::Invalid(
                    "verification snapshot exceeds 2048 directory entries".into(),
                ));
            }
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_str().ok_or_else(|| {
                Error::Invalid("verification snapshot requires UTF-8 paths".into())
            })?;
            if name == ".git" || name == ".DS_Store" {
                continue;
            }
            let path = relative.join(name);
            let meta = std::fs::symlink_metadata(root.join(&path))?;
            if meta.is_dir() {
                if EXCLUDED_DIRECTORIES.contains(&name) {
                    continue;
                }
                queue.push((path, depth + 1));
            } else {
                if !meta.is_file() || meta.nlink() != 1 {
                    return Err(Error::Invalid(
                        "verification snapshot rejects symlinks, hard links and non-regular files"
                            .into(),
                    ));
                }
                let path = path
                    .to_str()
                    .ok_or_else(|| {
                        Error::Invalid("verification snapshot requires UTF-8 paths".into())
                    })?
                    .to_owned();
                if !evidence::valid_path(&path) {
                    return Err(Error::Invalid(
                        "verification source path is invalid or too long".into(),
                    ));
                }
                paths.insert(path, meta.permissions().mode() & 0o111 != 0);
                if paths.len() > MAX_FILES {
                    return Err(Error::Invalid("verification snapshot exceeds 256 source files; configure a narrower project before checking".into()));
                }
            }
        }
    }
    let criteria: Vec<_> = paths
        .keys()
        .map(|path| ArtifactCriterion {
            path: path.clone(),
            expected_sha256: None,
        })
        .collect();
    let observations = evidence::observe(root, &criteria);
    let mut files = Vec::new();
    let mut bytes = 0;
    for observed in observations {
        if observed.status != "present" {
            return Err(Error::Conflict(format!(
                "cannot fingerprint verification source {} ({})",
                observed.path, observed.status
            )));
        }
        bytes += observed.bytes.unwrap_or_default();
        files.push(SourceEntry {
            executable: paths[&observed.path],
            path: observed.path,
            sha256: observed.sha256.unwrap(),
            bytes: observed.bytes.unwrap(),
        });
    }
    for (path, dev, ino, mtime, nanos) in directories {
        let meta = std::fs::symlink_metadata(path)?;
        if !meta.is_dir()
            || meta.dev() != dev
            || meta.ino() != ino
            || meta.mtime() != mtime
            || meta.mtime_nsec() != nanos
        {
            return Err(Error::Conflict(
                "source directories changed while taking a verification snapshot".into(),
            ));
        }
    }
    let digest = evidence::sha256(&serde_json::to_vec(&(
        SNAPSHOT_SCOPE,
        EXCLUDED_DIRECTORIES,
        &files,
    ))?);
    Ok(SourceSnapshot {
        scope: SNAPSHOT_SCOPE.into(),
        digest,
        bytes,
        files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshots_detect_edits_additions_and_ignore_declared_output_directories() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "initial").unwrap();
        let first = snapshot(dir.path()).unwrap();
        std::fs::create_dir(dir.path().join("dist")).unwrap();
        std::fs::write(dir.path().join("dist/output.html"), "output").unwrap();
        assert_eq!(snapshot(dir.path()).unwrap().digest, first.digest);
        std::fs::write(dir.path().join("style.css"), "body {}").unwrap();
        assert_ne!(snapshot(dir.path()).unwrap().digest, first.digest);
        std::fs::write(dir.path().join("index.html"), "changed").unwrap();
        assert_ne!(snapshot(dir.path()).unwrap().digest, first.digest);
    }
    #[test]
    fn snapshots_reject_symlinks_hardlinks_and_excessive_file_sets() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("source"), "data").unwrap();
        std::os::unix::fs::symlink("source", dir.path().join("link")).unwrap();
        assert!(snapshot(dir.path()).is_err());
        std::fs::remove_file(dir.path().join("link")).unwrap();
        std::fs::hard_link(dir.path().join("source"), dir.path().join("linked")).unwrap();
        assert!(snapshot(dir.path()).is_err());
        std::fs::remove_file(dir.path().join("linked")).unwrap();
        for index in 0..256 {
            std::fs::write(dir.path().join(format!("file-{index}")), "x").unwrap();
        }
        assert!(snapshot(dir.path()).is_err());
    }
}
