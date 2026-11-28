//! Bounded local file integration. Git references and index are never written.
use crate::{
    Error, Result, evidence,
    verification::{self, SourceEntry, SourceSnapshot},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::CString,
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    pub before: Option<SourceEntry>,
    pub after: Option<SourceEntry>,
    pub before_mode: Option<u32>,
    pub after_mode: Option<u32>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrationPlan {
    pub execution_id: String,
    pub task_id: String,
    pub project_id: String,
    pub task_revision: u64,
    pub worker_revision: u64,
    pub source_digest: String,
    pub review_ids: Vec<String>,
    pub repository: String,
    pub head: String,
    pub branch: String,
    pub target_before: SourceSnapshot,
    pub changes: Vec<Change>,
}
impl IntegrationPlan {
    pub fn digest(&self) -> Result<String> {
        Ok(evidence::sha256(&serde_json::to_vec(self)?))
    }
}

// All callers supply fixed read-only subcommands. Ignore inherited Git redirection.
pub(crate) fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut child = Command::new("git")
        .current_dir(root)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.filemode=true",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout
            .take(2 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Err(Error::Unavailable("Git inspection timed out".into()));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let bytes = reader
        .join()
        .map_err(|_| Error::Unavailable("Git reader failed".into()))??;
    if !status.success() || bytes.len() > 2 * 1024 * 1024 {
        return Err(Error::Conflict(
            "Git inspection failed or exceeded its metadata limit".into(),
        ));
    }
    Ok(bytes)
}
fn git_text(root: &Path, args: &[&str]) -> Result<String> {
    String::from_utf8(git(root, args)?)
        .map(|v| v.trim().to_owned())
        .map_err(|_| Error::Invalid("Git metadata requires UTF-8".into()))
}
pub(crate) fn git_identity(root: &Path) -> Result<(String, String)> {
    if git_text(root, &["rev-parse", "--show-toplevel"])? != root.to_string_lossy() {
        return Err(Error::Conflict(
            "project must be the canonical Git worktree root".into(),
        ));
    }
    let head = git_text(root, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    let branch = git_text(root, &["rev-parse", "--symbolic-full-name", "HEAD"])?;
    if !git(
        root,
        &[
            "diff",
            "--cached",
            "--name-only",
            "-z",
            "--no-ext-diff",
            "--no-textconv",
            "HEAD",
            "--",
        ],
    )?
    .is_empty()
    {
        return Err(Error::Conflict("project index has staged changes".into()));
    }
    // Status may otherwise hide explicitly skipped or assumed-unchanged entries.
    if git(root, &["ls-files", "-v", "-z"])?
        .split(|b| *b == 0)
        .any(|p| {
            p.first()
                .is_some_and(|b| b.is_ascii_lowercase() || *b == b'S')
        })
    {
        return Err(Error::Conflict(
            "integration rejects assume-unchanged or skip-worktree entries".into(),
        ));
    }
    Ok((head, branch))
}
fn same(a: &Option<SourceEntry>, b: &Option<SourceEntry>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.sha256 == b.sha256 && a.bytes == b.bytes && a.executable == b.executable
        }
        _ => false,
    }
}
pub(crate) fn safe_path(path: &str) -> bool {
    evidence::valid_path(path)
        && !path.chars().any(char::is_control)
        && !path.split('/').any(|p| {
            matches!(
                p.to_ascii_lowercase().as_str(),
                ".git"
                    | ".mother-private"
                    | "mother.md"
                    | ".env"
                    | ".git-credentials"
                    | "id_rsa"
                    | "id_ed25519"
            ) || p.starts_with(".env.")
        })
}
pub(crate) fn changes(
    source: &Path,
    target: &Path,
    base: &str,
    source_snapshot: &SourceSnapshot,
    target_snapshot: &SourceSnapshot,
) -> Result<Vec<Change>> {
    let mut paths = BTreeSet::new();
    for output in [
        git(
            source,
            &[
                "diff",
                "--name-only",
                "-z",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                base,
                "--",
            ],
        )?,
        git(
            source,
            &["ls-files", "--others", "--exclude-standard", "-z"],
        )?,
    ] {
        for path in output.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            paths.insert(
                std::str::from_utf8(path)
                    .map_err(|_| Error::Invalid("integration requires UTF-8 paths".into()))?
                    .to_owned(),
            );
        }
    }
    if paths.is_empty() || paths.len() > 256 {
        return Err(Error::Conflict(
            "integration requires 1..=256 changed source paths".into(),
        ));
    }
    let mut expected: BTreeMap<_, _> = target_snapshot
        .files
        .iter()
        .map(|f| (f.path.clone(), f.clone()))
        .collect();
    let source_files: BTreeMap<_, _> = source_snapshot
        .files
        .iter()
        .map(|f| (f.path.clone(), f.clone()))
        .collect();
    let mut result = Vec::new();
    for path in &paths {
        if !safe_path(path)
            || paths.iter().any(|p| {
                p != path
                    && (p.starts_with(&format!("{path}/")) || path.starts_with(&format!("{p}/")))
            })
        {
            return Err(Error::Conflict(
                "integration rejects protected paths and file/directory type transitions".into(),
            ));
        }
        let before = expected.get(path).cloned();
        let after = source_files.get(path).cloned();
        if after.is_none() && std::fs::symlink_metadata(source.join(path)).is_ok() {
            return Err(Error::Conflict(
                "changed path is outside the checked source scope".into(),
            ));
        }
        if before.is_none() && std::fs::symlink_metadata(target.join(path)).is_ok() {
            return Err(Error::Conflict(
                "destination already exists outside the observed source scope".into(),
            ));
        }
        if same(&before, &after) {
            return Err(Error::Conflict(
                "Git reports a change outside the supported content/mode scope".into(),
            ));
        }
        if let Some(value) = &after {
            expected.insert(path.clone(), value.clone());
        } else {
            expected.remove(path);
        }
        let before_mode = before.as_ref().map(|_| mode(target, path)).transpose()?;
        let source_mode = after.as_ref().map(|_| mode(source, path)).transpose()?;
        let after_mode = source_mode.map(|m| {
            before_mode
                .map(|b| (b & 0o666) | (m & 0o111))
                .unwrap_or(m & 0o755)
        });
        result.push(Change {
            path: path.clone(),
            before,
            after,
            before_mode,
            after_mode,
        });
    }
    let expected: Vec<_> = expected.into_values().collect();
    if serde_json::to_vec(&expected)? != serde_json::to_vec(&source_snapshot.files)? {
        return Err(Error::Conflict("project result would differ from the checked source snapshot; ignored or excluded inputs need reconciliation".into()));
    }
    Ok(result)
}
fn root_file(root: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(root)?)
}
fn parent(root: &File, path: &str, create: bool) -> Result<(File, CString)> {
    if !safe_path(path) {
        return Err(Error::Invalid("unsafe integration path".into()));
    }
    let mut dir = root.try_clone()?;
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        let name = CString::new(part).unwrap();
        if parts.peek().is_none() {
            return Ok((dir, name));
        }
        let mut fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0
            && create
            && std::io::Error::last_os_error().kind() == std::io::ErrorKind::NotFound
        {
            if unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o755) } != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            dir.sync_all()?;
            fd = unsafe {
                libc::openat(
                    dir.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
        }
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        dir = unsafe { File::from_raw_fd(fd) };
    }
    Err(Error::Invalid("empty integration path".into()))
}
pub(crate) fn read(root: &Path, entry: &SourceEntry) -> Result<Vec<u8>> {
    let root = root_file(root)?;
    let (dir, name) = parent(&root, &entry.path, false)?;
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut f = unsafe { File::from_raw_fd(fd) };
    let meta = f.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > evidence::MAX_FILE {
        return Err(Error::Conflict(
            "integration rejects special/linked/oversized input".into(),
        ));
    }
    let mut bytes = Vec::new();
    (&mut f)
        .take(evidence::MAX_FILE + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != entry.bytes
        || evidence::sha256(&bytes) != entry.sha256
        || (meta.mode() & 0o111 != 0) != entry.executable
    {
        return Err(Error::Conflict(
            "integration file changed during read".into(),
        ));
    }
    Ok(bytes)
}
fn mode(root: &Path, path: &str) -> Result<u32> {
    let handle = root_file(root)?;
    let (dir, name) = parent(&handle, path, false)?;
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(Error::Conflict(
            "integration mode requires an unlinked regular file".into(),
        ));
    }
    Ok(meta.mode() & 0o777)
}
fn observed(root: &Path, path: &str) -> Result<Option<SourceEntry>> {
    let s = verification::snapshot(root)?;
    Ok(s.files.into_iter().find(|e| e.path == path))
}
/// Write one verified image with no followed path components. Addition uses linkat
/// to reject a newly occupied name; replacement uses same-directory atomic rename.
fn write_image(
    root: &Path,
    path: &str,
    before: &Option<SourceEntry>,
    after: &Option<SourceEntry>,
    bytes: Option<&[u8]>,
    permissions: Option<u32>,
) -> Result<()> {
    let current = observed(root, path)?;
    if !same(&current, before) {
        return Err(Error::Conflict(
            "destination changed before file application".into(),
        ));
    }
    let handle = root_file(root)?;
    let (dir, name) = parent(&handle, path, after.is_some())?;
    if let Some(after) = after {
        let bytes = bytes.ok_or_else(|| Error::Integrity("missing integration image".into()))?;
        if evidence::sha256(bytes) != after.sha256 || bytes.len() as u64 != after.bytes {
            return Err(Error::Integrity("integration image digest mismatch".into()));
        }
        let temp = CString::new(format!(".mother-apply-{}", uuid::Uuid::new_v4())).unwrap();
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                temp.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let result = (|| -> Result<()> {
            let mut file = unsafe { File::from_raw_fd(fd) };
            file.write_all(bytes)?;
            file.set_permissions(std::fs::Permissions::from_mode(
                permissions.ok_or_else(|| Error::Integrity("missing image mode".into()))?,
            ))?;
            file.sync_all()?;
            let code = if before.is_none() {
                unsafe {
                    libc::linkat(
                        dir.as_raw_fd(),
                        temp.as_ptr(),
                        dir.as_raw_fd(),
                        name.as_ptr(),
                        0,
                    )
                }
            } else {
                unsafe {
                    libc::renameat(
                        dir.as_raw_fd(),
                        temp.as_ptr(),
                        dir.as_raw_fd(),
                        name.as_ptr(),
                    )
                }
            };
            if code != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(())
        })();
        unsafe { libc::unlinkat(dir.as_raw_fd(), temp.as_ptr(), 0) };
        result?;
    } else if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    dir.sync_all()?;
    Ok(())
}
pub(crate) fn apply_images(plan: &IntegrationPlan, images: &Path, rollback: bool) -> Result<()> {
    let target = Path::new(&plan.repository);
    let snapshot = verification::snapshot(target)?;
    let current: BTreeMap<_, _> = snapshot
        .files
        .iter()
        .map(|f| (f.path.clone(), f.clone()))
        .collect();
    // Validate every touched path before the first write. Never overwrite divergence.
    for change in &plan.changes {
        let got = current.get(&change.path).cloned();
        let got_mode = got
            .as_ref()
            .map(|_| mode(target, &change.path))
            .transpose()?;
        if !(same(&got, &change.before) && got_mode == change.before_mode
            || same(&got, &change.after) && got_mode == change.after_mode)
        {
            return Err(Error::Conflict(
                "a destination has edits outside the integration images".into(),
            ));
        }
    }
    let mut order: Vec<_> = plan.changes.iter().enumerate().collect();
    order.sort_by_key(|(_, c)| {
        if rollback {
            c.before.is_some()
        } else {
            c.after.is_some()
        }
    });
    for (index, change) in order {
        let (from, to, suffix, permissions) = if rollback {
            (&change.after, &change.before, "before", change.before_mode)
        } else {
            (&change.before, &change.after, "after", change.after_mode)
        };
        if same(&observed(target, &change.path)?, to) {
            continue;
        }
        let bytes = if let Some(entry) = to {
            let mut file =
                crate::config::read_private_file(&images.join(format!("{index}.{suffix}")))?;
            let mut bytes = Vec::new();
            (&mut file)
                .take(evidence::MAX_FILE + 1)
                .read_to_end(&mut bytes)?;
            if evidence::sha256(&bytes) != entry.sha256 {
                return Err(Error::Integrity(
                    "private integration image is corrupt".into(),
                ));
            }
            Some(bytes)
        } else {
            None
        };
        write_image(
            target,
            &change.path,
            from,
            to,
            bytes.as_deref(),
            permissions,
        )?;
    }
    Ok(())
}
