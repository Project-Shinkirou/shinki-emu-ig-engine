use super::{Config, Slot, invalid, slot_name};
use shinki_emu_sdk::storage::{replace_file, stage_bytes};
use std::{
    fs::{self, File},
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

// Only fixed native leaf names are accepted. Reject case collisions even when
// the host filesystem would allow two files that the native menu treats as one.
fn target(dir: &Path, leaf: &str) -> io::Result<(PathBuf, Option<File>)> {
    let mut found = None;
    for entry in dir.read_dir()? {
        let entry = entry?;
        if entry.file_name().eq_ignore_ascii_case(leaf) {
            if found.is_some() || !entry.file_type()?.is_file() {
                return Err(invalid());
            }
            let path = entry.path();
            if path.canonicalize()?.parent() != Some(dir) {
                return Err(invalid());
            }
            let file = File::open(&path)?;
            found = Some((path, Some(file)));
        }
    }
    Ok(found.unwrap_or_else(|| (dir.join(leaf), None)))
}

/// Commit to an existing, exclusively owned private save directory. Never pass
/// an installation directory. The caller must validate the edition, script,
/// cursor and resumable state of both the proposed slot and any overwritten one.
/// Slot precedes configuration; rollback handles I/O failure, not process loss.
pub fn commit(
    private_dir: &Path,
    slot: Option<(u32, &Slot)>,
    config: Option<&Config>,
    validate: impl FnMut(&Slot) -> io::Result<()>,
) -> io::Result<()> {
    commit_inner(private_dir, slot, config, validate, || Ok(()))
}

pub(super) fn commit_inner(
    private_dir: &Path,
    slot: Option<(u32, &Slot)>,
    config: Option<&Config>,
    mut validate: impl FnMut(&Slot) -> io::Result<()>,
    before_config: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    if slot.is_none() && config.is_none()
        || !private_dir.is_absolute()
        || !private_dir.symlink_metadata()?.is_dir()
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let dir = private_dir.canonicalize()?;
    if dir.parent().is_none() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let slot_target = if let Some((id, record)) = slot {
        let leaf = slot_name(id)?;
        if config.is_some_and(|c| c.revision() != record.revision()) {
            return Err(invalid());
        }
        validate(record)?;
        let (path, existing) = target(&dir, &leaf)?;
        let backup = if let Some(file) = existing {
            let modified = file.metadata()?.modified()?;
            let old = Slot::from_file(file, record.revision())?;
            validate(&old)?;
            Some((old, modified))
        } else {
            None
        };
        Some((path, backup, record))
    } else {
        None
    };
    let config_target = if let Some(c) = config {
        let (path, existing) = target(&dir, "Config.dat")?;
        let replace = existing.is_some();
        if let Some(file) = existing {
            Config::from_file(file, c.revision())?;
        }
        Some((path, replace, stage_bytes(&dir, c.as_bytes(), None)?))
    } else {
        None
    };
    if let Some((path, backup, record)) = &slot_target {
        // E2 preloads the existing card's memo before confirmation.
        // An explicit edit can clear it; a fresh checkpoint leaves it intact.
        let memo = record
            .e2_memo()
            .filter(|m| m.is_empty() && !record.memo_edited)
            .and_then(|_| backup.as_ref()?.0.e2_memo())
            .filter(|m| !m.is_empty());
        let mut staged = stage_bytes(&dir, record.as_bytes(), None)?;
        if let Some(bytes) = memo {
            let file = staged.as_file_mut();
            file.seek(SeekFrom::Start(super::record::E2_MEMO.start as u64))?;
            file.write_all(bytes)?;
            file.write_all(&[0])?;
            file.sync_all()?;
        }
        if backup.is_some() {
            staged.persist(path)
        } else {
            staged.persist_noclobber(path)
        }
        .map_err(|e| e.error)?;
    }
    if let Some((path, replace, staged)) = config_target {
        let result = before_config().and_then(|()| {
            if replace {
                staged.persist(path)
            } else {
                staged.persist_noclobber(path)
            }
            .map_err(|e| e.error)
        });
        if let Err(error) = result {
            if let Some((path, backup, _)) = slot_target {
                rollback(&path, backup).map_err(|undo| {
                    io::Error::other(format!(
                        "config commit failed: {error}; slot rollback failed: {undo}"
                    ))
                })?;
            }
            return Err(error);
        }
    }
    Ok(())
}

fn rollback(path: &Path, backup: Option<(Slot, SystemTime)>) -> io::Result<()> {
    match backup {
        Some((slot, time)) => replace_file(path, slot.as_bytes(), Some(time)),
        None => fs::remove_file(path),
    }
}
