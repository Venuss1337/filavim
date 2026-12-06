//! Path resolution, disk inspection and platform-specific safeguards used at commit.
use super::{MAX_ENTRIES, State};
use crate::files::{self, DiskState};
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
use anyhow::bail;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

fn unsafe_link(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_type().is_symlink()
            || metadata.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

pub(crate) fn directory_identity(path: &Path) -> Result<Option<[u64; 2]>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS);
    }
    files::file_identity(&options.open(path)?)
}

pub(super) fn same_object(expected: &State, actual: &State) -> bool {
    match (expected, actual) {
        // Windows filename tunneling can change creation time during rename.
        // File identity, content, length and modification time must still match.
        (
            State::File(DiskState::Present {
                identity: expected_id,
                bytes: expected_bytes,
                digest: expected_digest,
                modified: expected_modified,
                ..
            }),
            State::File(DiskState::Present {
                identity: actual_id,
                bytes: actual_bytes,
                digest: actual_digest,
                modified: actual_modified,
                ..
            }),
        ) => {
            expected_id == actual_id
                && expected_bytes == actual_bytes
                && expected_digest == actual_digest
                && expected_modified == actual_modified
        }
        (
            State::Directory(expected_children, expected_id),
            State::Directory(actual_children, actual_id),
        ) => {
            expected_id == actual_id
                && expected_children.len() == actual_children.len()
                && expected_children.iter().all(|(name, state)| {
                    actual_children
                        .get(name)
                        .is_some_and(|other| same_object(state, other))
                })
        }
        _ => matches_state(expected, actual),
    }
}

pub(super) fn check_components(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "Workspace paths must be absolute");
    ensure!(
        !path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir)),
        "Traversal components are not authorized"
    );

    for ancestor in path.ancestors() {
        match std::fs::symlink_metadata(ancestor) {
            Ok(metadata) => ensure!(
                !unsafe_link(&metadata),
                "Symlink/junction/reparse point rejected: {}",
                ancestor.display()
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }

    Ok(())
}

pub(super) fn target(uri: &Value) -> Result<PathBuf> {
    let supplied_uri = uri.as_str().context("Missing resource URI")?;
    let address = url::Url::parse(supplied_uri)?;
    ensure!(
        address.scheme() == "file"
            && address.query().is_none()
            && address.fragment().is_none()
            && address.username().is_empty()
            && address.password().is_none(),
        "Only unambiguous local file URIs are supported"
    );
    ensure!(
        address
            .host_str()
            .is_none_or(|h| h.is_empty() || h == "localhost"),
        "Remote file URI rejected"
    );
    // URL parsing normalizes dot components. Reject them in the supplied URI too.
    let decoded = address
        .to_file_path()
        .map_err(|_| anyhow::anyhow!("Invalid file URI"))?;
    let raw = supplied_uri
        .to_ascii_lowercase()
        .replace("%2e", ".")
        .replace('\\', "/");
    ensure!(
        !raw.contains("/../")
            && !raw.contains("/./")
            && !raw.ends_with("/..")
            && !raw.ends_with("/.")
            && !raw.contains("%5c")
            && !raw.contains("%2f"),
        "Encoded/traversal path rejected"
    );
    #[cfg(windows)]
    {
        let display = decoded.to_string_lossy();
        ensure!(
            !display.starts_with("\\\\") && !display[2.min(display.len())..].contains(':'),
            "UNC/device/alternate stream paths rejected"
        );

        for component in decoded.components() {
            if let Component::Normal(name) = component {
                let name = name.to_string_lossy();
                let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
                ensure!(
                    !name.ends_with(['.', ' '])
                        && !matches!(
                            stem.as_str(),
                            "CON"
                                | "PRN"
                                | "AUX"
                                | "NUL"
                                | "COM1"
                                | "COM2"
                                | "COM3"
                                | "COM4"
                                | "COM5"
                                | "COM6"
                                | "COM7"
                                | "COM8"
                                | "COM9"
                                | "LPT1"
                                | "LPT2"
                                | "LPT3"
                                | "LPT4"
                                | "LPT5"
                                | "LPT6"
                                | "LPT7"
                                | "LPT8"
                                | "LPT9"
                        ),
                    "Ambiguous Windows filename rejected"
                );
            }
        }
    }
    check_components(&decoded)?;
    let mut ancestor = decoded.as_path();
    let mut missing = Vec::new();

    while !ancestor.exists() {
        missing.push(
            ancestor
                .file_name()
                .context("Invalid resource path")?
                .to_os_string(),
        );
        ancestor = ancestor.parent().context("No existing ancestor")?;
    }

    let mut resolved = PathBuf::from(crate::paths::display_path(&std::fs::canonicalize(
        ancestor,
    )?));
    for name in missing.into_iter().rev() {
        resolved.push(name);
    }

    Ok(resolved)
}

/// Create one project directory using the same path rules as ordered resource edits.
pub(crate) fn create_directory(root: &Path, requested: &Path) -> Result<()> {
    let path = target(&Value::String(crate::lsp::uri(requested)?))?;
    let root = target(&Value::String(crate::lsp::uri(root)?))?;
    ensure!(
        path != root && relative_path(&path, &root).is_some(),
        "Directory destination is outside the project"
    );

    let parent = path.parent().context("Directory has no parent")?;
    let identity = directory_identity(parent)?;
    let _guards = commit_guards(std::iter::once(path.clone()))?;
    check_components(&path)?;
    ensure!(
        directory_identity(parent)? == identity,
        "Directory parent changed before creation"
    );
    mkdir_at(parent, &path, identity)
        .with_context(|| format!("Cannot create directory {}", path.display()))
}

#[cfg(unix)]
fn mkdir_at(parent: &Path, path: &Path, expected: Option<[u64; 2]>) -> Result<()> {
    use std::os::{
        fd::AsRawFd,
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    };

    let directory = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(parent)?;
    ensure!(
        files::file_identity(&directory)? == expected,
        "Directory parent changed before creation"
    );
    let name = path
        .file_name()
        .context("Directory has no final component")?;
    let name = std::ffi::CString::new(name.as_bytes())?;
    // The verified directory handle anchors creation if a pathname is redirected.
    if unsafe { libc::mkdirat(directory.as_raw_fd(), name.as_ptr(), 0o777) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(unix))]
fn mkdir_at(_parent: &Path, path: &Path, _expected: Option<[u64; 2]>) -> Result<()> {
    Ok(std::fs::create_dir(path)?)
}

pub(super) fn scan_cancellable(
    path: &Path,
    count: &mut usize,
    cancel: &AtomicBool,
) -> Result<State> {
    ensure!(!cancel.load(Ordering::Relaxed), "Workspace edit cancelled");
    *count += 1;
    ensure!(
        *count <= MAX_ENTRIES,
        "Workspace edit exceeds {MAX_ENTRIES} filesystem entries"
    );
    check_components(path)?;
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::Missing),
        Err(e) => return Err(e.into()),
    };
    ensure!(!unsafe_link(&metadata), "Resource link rejected");

    if metadata.is_file() {
        return Ok(State::File(files::disk_state_cancellable(path, || {
            cancel.load(Ordering::Relaxed)
        })?));
    }

    ensure!(metadata.is_dir(), "Unsupported filesystem object");
    let mut children = BTreeMap::new();

    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("Non-Unicode resource name"))?;
        children.insert(name, scan_cancellable(&entry.path(), count, cancel)?);
    }

    Ok(State::Directory(children, directory_identity(path)?))
}

pub(super) fn matches_state(expected: &State, actual: &State) -> bool {
    match (expected, actual) {
        (State::EmptyFile, State::File(DiskState::Present { bytes: 0, .. })) => true,
        (State::File(DiskState::Missing), State::Missing) => true,
        (
            State::Directory(expected_children, expected_id),
            State::Directory(actual_children, actual_id),
        ) => {
            expected_id == actual_id
                && expected_children.len() == actual_children.len()
                && expected_children.iter().all(|(name, state)| {
                    actual_children
                        .get(name)
                        .is_some_and(|other| matches_state(state, other))
                })
        }
        _ => expected == actual,
    }
}

pub fn relative_path(path: &Path, parent: &Path) -> Option<PathBuf> {
    let path = PathBuf::from(crate::paths::display_path(path));
    let parent = PathBuf::from(crate::paths::display_path(parent));
    let mut parts = path.components();

    for expected in parent.components() {
        let actual = parts.next()?;

        if cfg!(windows) {
            if actual.as_os_str().to_string_lossy().to_lowercase()
                != expected.as_os_str().to_string_lossy().to_lowercase()
            {
                return None;
            }
        } else if actual != expected {
            return None;
        }
    }

    Some(parts.collect())
}

/// A preceding workspace step can create the immediate parent during execution.
pub(super) fn check_planned_permissions(path: &Path) -> Result<()> {
    if let Ok(metadata) = std::fs::metadata(path) {
        ensure!(
            !metadata.permissions().readonly(),
            "Read-only resource: {}",
            path.display()
        );
    }

    if let Some(parent) = path.ancestors().skip(1).find(|p| p.is_dir()) {
        ensure!(
            !std::fs::metadata(parent)?.permissions().readonly(),
            "Read-only resource parent: {}",
            parent.display()
        );
    }

    Ok(())
}

pub(super) fn writable(path: &Path) -> Result<()> {
    if let Ok(metadata) = std::fs::metadata(path) {
        ensure!(
            !metadata.permissions().readonly(),
            "Read-only resource: {}",
            path.display()
        );
    }

    if let Some(parent) = path.parent() {
        ensure!(
            !std::fs::metadata(parent)?.permissions().readonly(),
            "Read-only parent directory"
        );
    }

    Ok(())
}

#[cfg(windows)]
pub(super) fn commit_guards(paths: impl Iterator<Item = PathBuf>) -> Result<Vec<std::fs::File>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    };
    let mut directories = std::collections::BTreeSet::new();
    let mut handles = Vec::new();

    for path in paths {
        for parent in path.ancestors().skip(1) {
            if parent.exists() {
                directories.insert(parent.to_path_buf());
            }
        }

        // Hold the verified file against writers while permitting our own move.
        if path.is_file() {
            handles.push(files::save_guard(&path)?.context("Resource disappeared before commit")?);
        }
    }

    for directory in directories {
        let handle = std::fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&directory)?;
        ensure!(
            !unsafe_link(&handle.metadata()?),
            "Reparse point at resource commit"
        );
        handles.push(handle);
    }

    Ok(handles)
}

#[cfg(not(windows))]
pub(super) fn commit_guards(_paths: impl Iterator<Item = PathBuf>) -> Result<Vec<std::fs::File>> {
    Ok(Vec::new())
}

pub(super) fn rename_no_replace(from: &Path, to: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
        let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
        // No REPLACE_EXISTING: an external destination inserted at the last
        // boundary must cause failure, not replace an unapproved object.
        ensure!(
            unsafe {
                windows_sys::Win32::Storage::FileSystem::MoveFileExW(from.as_ptr(), to.as_ptr(), 0)
            } != 0,
            "Rename failed: {}",
            std::io::Error::last_os_error()
        );

        Ok(())
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
        let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
        #[cfg(target_os = "linux")]
        let result = {
            unsafe extern "C" {
                fn renameat2(
                    from_fd: i32,
                    from: *const std::ffi::c_char,
                    to_fd: i32,
                    to: *const std::ffi::c_char,
                    flags: u32,
                ) -> i32;
            }
            const AT_FDCWD: i32 = -100;
            const RENAME_NOREPLACE: u32 = 1;
            // Both C strings remain alive until the synchronous rename returns.
            unsafe {
                renameat2(
                    AT_FDCWD,
                    from.as_ptr(),
                    AT_FDCWD,
                    to.as_ptr(),
                    RENAME_NOREPLACE,
                )
            }
        };
        #[cfg(target_os = "macos")]
        let result = {
            unsafe extern "C" {
                fn renamex_np(
                    from: *const std::ffi::c_char,
                    to: *const std::ffi::c_char,
                    flags: u32,
                ) -> i32;
            }
            const RENAME_EXCL: u32 = 4;
            // Both C strings remain alive until the synchronous rename returns.
            unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_EXCL) }
        };
        ensure!(
            result == 0,
            "Rename failed: {}",
            std::io::Error::last_os_error()
        );

        Ok(())
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (from, to);
        bail!("Atomic no-replace rename unavailable on this platform")
    }
}

pub(super) fn collect_baselines(
    path: &Path,
    state: &State,
    output: &mut BTreeMap<PathBuf, DiskState>,
) {
    match state {
        State::File(state) => {
            output.insert(path.into(), state.clone());
        }
        State::Directory(children, _) => {
            for (name, state) in children {
                collect_baselines(&path.join(name), state, output);
            }
        }
        _ => (),
    }
}

#[cfg(all(test, windows))]
mod sharing_tests {
    use super::*;

    #[test]
    fn commit_guards_deny_parent_replacement_and_file_writes_without_blocking_child_creation() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("parent");
        std::fs::create_dir(&parent).unwrap();
        let file = parent.join("file");
        std::fs::write(&file, "original").unwrap();
        let guards = commit_guards(std::iter::once(file.clone())).unwrap();
        assert!(std::fs::rename(&parent, root.path().join("replaced")).is_err());
        assert!(std::fs::OpenOptions::new().write(true).open(&file).is_err());
        std::fs::write(parent.join("unrelated"), "allowed").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "original");
        drop(guards);
        std::fs::rename(&parent, root.path().join("replaced")).unwrap();
    }
}
