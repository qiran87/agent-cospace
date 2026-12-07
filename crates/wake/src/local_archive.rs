use agent_cospace_daemon::ipc::{self, Request, Response};
use anyhow::{bail, Context, Result};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub fn daemon_entry() -> bool {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 3 || args[1] != "--agent-cospace-daemon" {
        return false;
    }
    let data = std::path::PathBuf::from(&args[2]);
    if let Err(error) = ipc::serve(&data) {
        eprintln!("Agent CoSpace local daemon: {error:#}");
        std::process::exit(1);
    }
    true
}

pub fn request(request: &Request) -> Result<Response> {
    ipc::send(&ipc::default_data_root()?, request)
}

pub fn relocate_data(new_root: &Path) -> Result<Response> {
    let old_root = ipc::default_data_root()?;
    let config = agent_cospace_daemon::relocation::default_config_file()?;
    let stopped = ipc::send(&old_root, &Request::Shutdown)?;
    if !stopped.ok {
        bail!("local daemon refused to stop for DATA relocation");
    }
    let socket = ipc::socket_path(&old_root);
    let deadline = Instant::now() + Duration::from_secs(10);
    while socket.exists() {
        if Instant::now() >= deadline {
            bail!("local daemon did not stop for DATA relocation");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let moved = agent_cospace_daemon::relocation::relocate_data(&old_root, new_root, &config);
    let restarted = start();
    match (moved, restarted) {
        (Ok(()), Ok(response)) => Ok(response),
        (Err(error), Ok(_)) => Err(error),
        (Ok(()), Err(error)) => Err(error.context("DATA moved but local daemon did not restart")),
        (Err(move_error), Err(start_error)) => Err(move_error.context(format!(
            "local daemon also failed to restart: {start_error:#}"
        ))),
    }
}

/// Recreate the Wake list cache from committed archive revisions. This runs
/// after the UI cache lock is acquired and never opens native source files.
pub fn restore_ui_index(store: &wake_core::db::Store) -> Result<usize> {
    let states = request(&Request::LocalSessions)?.local_session_states;
    let hidden = states
        .into_iter()
        .filter_map(|state| {
            let agent = wake_core::models::AgentId::from_str(&state.agent)?;
            Some((
                wake_core::models::session_key(agent, "", &state.native_session_id),
                state.source_locator,
            ))
        })
        .collect::<Vec<_>>();
    store.sync_archive_hidden(&hidden)?;
    let mut offset = 0;
    let mut chosen = std::collections::BTreeMap::<String, wake_core::models::SessionMeta>::new();
    loop {
        let response = request(&Request::ListArchived { offset })?;
        if response.archived_metas.is_empty() {
            break;
        }
        let page_len = response.archived_metas.len();
        for meta in response.archived_metas {
            if let Some(previous) = chosen.get(&meta.key) {
                // Wake's legacy list key omits the source root. Keep one
                // deterministic view while the archive retains both copies.
                eprintln!("duplicate archived Wake key; showing one copy");
                if (meta.updated_at, std::cmp::Reverse(&meta.file_path))
                    <= (previous.updated_at, std::cmp::Reverse(&previous.file_path))
                {
                    continue;
                }
            }
            chosen.insert(meta.key.clone(), meta);
        }
        offset += page_len;
        if offset >= response.archived_sessions {
            break;
        }
    }
    let rows = chosen
        .into_values()
        .map(|meta| {
            let mtime = meta.updated_at.max(0);
            (meta, mtime)
        })
        .collect::<Vec<_>>();
    store.write_meta_only(&rows)?;
    Ok(offset)
}

pub fn ui_index_path() -> std::path::PathBuf {
    #[cfg(debug_assertions)]
    if let Some(test_root) = std::env::var_os("AGENT_COSPACE_TEST_DATA_ROOT") {
        let test_root = std::path::PathBuf::from(test_root);
        return secure_index_path(
            test_root
                .with_file_name(format!(
                    "{}-cache",
                    test_root.file_name().unwrap_or_default().to_string_lossy()
                ))
                .join("wake-ui-index.sqlite"),
        );
    }
    secure_index_path(
        dirs::cache_dir()
            .unwrap_or_else(|| {
                wake_core::services::terminal::show_fatal_alert(
                    "Agent CoSpace could not locate the OS cache directory",
                );
                std::process::exit(1);
            })
            .join("agent-cospace/wake-ui-index.sqlite"),
    )
}

fn secure_index_path(path: std::path::PathBuf) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let result = (|| -> Result<()> {
        let parent = path.parent().context("cache index has no parent")?;
        std::fs::create_dir_all(parent)?;
        if !std::fs::symlink_metadata(parent)?.file_type().is_dir() {
            bail!("Agent CoSpace cache directory must not be a symlink");
        }
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
        if let Ok(metadata) = std::fs::symlink_metadata(&path) {
            if !metadata.file_type().is_file() {
                bail!("Agent CoSpace UI index must be a regular file");
            }
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        wake_core::services::terminal::show_fatal_alert(&format!(
            "Agent CoSpace could not prepare its private cache: {error:#}"
        ));
        std::process::exit(1);
    }
    path
}

pub fn start() -> Result<Response> {
    if let Ok(response) = request(&Request::Sources) {
        return Ok(response);
    }
    let data = ipc::default_data_root()?;
    let executable = std::env::current_exe().context("locate desktop executable")?;
    let mut child = Command::new(executable)
        .arg("--agent-cospace-daemon")
        .arg(&data)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("start local archive daemon")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(response) = request(&Request::Sources) {
            return Ok(response);
        }
        if let Some(status) = child.try_wait()? {
            bail!("local archive daemon exited during startup: {status}");
        }
        if Instant::now() >= deadline {
            bail!("local archive daemon did not become ready within five seconds");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
