//! Retry cleanup only for a menu we launched, verified and then timed out waiting for.
use super::{HOST, MARKER, MODULE, PROXY, Result, running_games};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};

fn plain(path: &Path, directory: bool) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| {
        m.file_attributes() & 0x400 == 0 && if directory { m.is_dir() } else { m.is_file() }
    })
}

// The marker includes a fresh random token. Bind the receipt to the exact
// installation, binaries and menu log without writing that token to the logs.
fn receipt(
    game: &Path,
    logs: &Path,
    loader: &[u8],
    adapter: &[u8],
    marker: &[u8],
) -> Option<PathBuf> {
    let modules = game.join("modules");
    if ![game, logs, &modules]
        .into_iter()
        .all(|dir| plain(dir, true))
        || ![PROXY, MODULE, MARKER, HOST]
            .iter()
            .all(|name| plain(&game.join(name), false))
        || !marker.starts_with(b"title-lobby\n")
    {
        return None;
    }
    for entry in fs::read_dir(&modules).ok()? {
        let name = entry.ok()?.file_name();
        if ![MODULE, MARKER, HOST]
            .iter()
            .any(|file| Path::new(file).file_name() == Some(name.as_os_str()))
        {
            return None;
        }
    }
    let mut hash = Sha256::new();
    hash.update(Sha256::digest(game.as_os_str().as_encoded_bytes()));
    for (name, expected) in [(PROXY, loader), (MODULE, adapter), (MARKER, marker)] {
        let path = game.join(name);
        if fs::metadata(&path).ok()?.len() != expected.len() as u64
            || fs::read(path).ok()? != expected
        {
            return None;
        }
        hash.update(Sha256::digest(expected));
    }
    let path = game.join(HOST);
    if fs::metadata(&path).ok()?.len() > 1024 * 1024 {
        return None;
    }
    let log = fs::read_to_string(path).ok()?;
    let first: serde_json::Value = serde_json::from_str(log.lines().next()?).ok()?;
    if first["event"] != "offline_lab_loaded" || first["pid"].as_u64().unwrap_or(0) == 0 {
        return None;
    }
    hash.update(log.as_bytes());
    Some(logs.join(format!("menu-{:x}.pending", hash.finalize())))
}

pub(super) fn remember(
    game: &Path,
    logs: &Path,
    loader: &[u8],
    adapter: &[u8],
    marker: &str,
) -> bool {
    receipt(game, logs, loader, adapter, marker.as_bytes())
        .is_some_and(|path| fs::File::create_new(path).is_ok())
}

pub(super) fn retry(
    game: &Path,
    logs: &Path,
    loader: &[u8],
    adapter: &[u8],
) -> Result<Option<PathBuf>> {
    retry_if_idle(game, logs, loader, adapter, || {
        Ok(running_games()?.is_empty())
    })
}

fn retry_if_idle(
    game: &Path,
    logs: &Path,
    loader: &[u8],
    adapter: &[u8],
    idle: impl FnOnce() -> Result<bool>,
) -> Result<Option<PathBuf>> {
    let path = game.join(MARKER);
    if !plain(game, true)
        || !plain(&game.join("modules"), true)
        || !plain(&path, false)
        || fs::metadata(&path)?.len() > 256
    {
        return Ok(None);
    }
    let marker = fs::read(path)?;
    let Some(ticket) = receipt(game, logs, loader, adapter, &marker) else {
        return Ok(None);
    };
    if !plain(&ticket, false) || !idle()? {
        return Ok(None);
    }
    // Process enumeration may take time. Reject changes since the first inspection.
    if receipt(game, logs, loader, adapter, &marker).as_ref() != Some(&ticket) {
        return Ok(None);
    }
    let backup = ticket.with_extension("backup");
    // A fresh directory also prevents two simultaneous retries claiming the same files.
    fs::create_dir(&backup)?;
    let result = archive(game, &backup);
    if result.is_err() {
        let _ = fs::remove_dir(&backup);
    }
    result?;
    let _ = fs::remove_file(ticket);
    Ok(Some(backup))
}

fn archive(game: &Path, backup: &Path) -> Result<()> {
    let proxy = game.join(PROXY);
    fs::rename(&proxy, backup.join(PROXY))?;
    if let Err(error) = fs::rename(game.join("modules"), backup.join("modules")) {
        // A hard link fails rather than replacing a loader that appeared during the move.
        if fs::hard_link(backup.join(PROXY), &proxy).is_ok() {
            let _ = fs::remove_file(backup.join(PROXY));
        }
        return Err(format!(
            "Menu backup incomplete at {}. Check the game folder: {error}",
            backup.display()
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::lobby_marker;
    use super::*;

    const LOG: &[u8] = b"{\"event\":\"offline_lab_loaded\",\"pid\":42,\"port\":null}\n";
    const LOADER: &[u8] = b"loader";
    const ADAPTER: &[u8] = b"adapter";

    fn stage(root: &Path) -> Result<(PathBuf, PathBuf, String)> {
        let game = root.join("game");
        let logs = root.join("logs");
        fs::create_dir_all(game.join("modules"))?;
        fs::create_dir(&logs)?;
        let marker = lobby_marker(4242, 123);
        fs::write(game.join(PROXY), LOADER)?;
        fs::write(game.join(MODULE), ADAPTER)?;
        fs::write(game.join(MARKER), &marker)?;
        fs::write(game.join(HOST), LOG)?;
        Ok((game.canonicalize()?, logs, marker))
    }

    #[test]
    fn only_an_idle_receipted_menu_is_moved_and_the_receipt_is_single_use() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (game, logs, marker) = stage(root.path())?;
        let retry = |idle| retry_if_idle(&game, &logs, LOADER, ADAPTER, || Ok(idle));
        assert!(retry(true)?.is_none());
        assert!(remember(&game, &logs, LOADER, ADAPTER, &marker));
        assert!(retry(false)?.is_none());
        assert!(
            retry_if_idle(&game, &logs, LOADER, ADAPTER, || Err(
                "unknown process state".into()
            ))
            .is_err()
        );
        assert!(game.join(PROXY).exists());
        let backup = retry(true)?.unwrap();
        assert!(!game.join(PROXY).exists() && !game.join("modules").exists());
        assert_eq!(fs::read(backup.join(HOST))?, LOG);
        assert_eq!(fs::read(backup.join(MODULE))?, ADAPTER);
        assert_eq!(fs::read(backup.join(PROXY))?, LOADER);
        assert_eq!(fs::read_to_string(backup.join(MARKER))?, marker);
        fs::rename(backup.join(PROXY), game.join(PROXY))?;
        fs::rename(backup.join("modules"), game.join("modules"))?;
        fs::remove_dir(backup)?;
        assert!(retry(true)?.is_none());
        Ok(())
    }

    #[test]
    fn changed_files_or_another_installation_keep_the_guard() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (game, logs, marker) = stage(root.path())?;
        assert!(!remember(
            &game,
            &logs,
            LOADER,
            ADAPTER,
            &lobby_marker(4242, 999)
        ));
        assert!(remember(&game, &logs, LOADER, ADAPTER, &marker));
        let retry = |path: &Path| retry_if_idle(path, &logs, LOADER, ADAPTER, || Ok(true));
        let (other, _, _) = stage(&root.path().join("other"))?;
        assert!(retry(&other)?.is_none());
        for name in [PROXY, MODULE, HOST, MARKER] {
            let path = game.join(name);
            let saved = fs::read(&path)?;
            let mut changed = saved.clone();
            *changed.last_mut().unwrap() ^= 1;
            fs::write(&path, &changed)?;
            assert!(retry(&game)?.is_none());
            assert_eq!(fs::read(&path)?, changed);
            fs::write(path, saved)?;
        }
        assert!(retry_if_idle(&game, &logs, LOADER, b"new build", || Ok(true))?.is_none());
        let raced = retry_if_idle(&game, &logs, LOADER, ADAPTER, || {
            fs::write(game.join("modules/other.dll"), b"other")?;
            Ok(true)
        })?;
        assert!(raced.is_none());
        assert!(retry(&game)?.is_none());
        assert_eq!(fs::read(game.join("modules/other.dll"))?, b"other");
        assert_eq!(fs::read(game.join(PROXY))?, LOADER);
        Ok(())
    }
}
