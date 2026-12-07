use agent_cospace_archive::index::CacheIndex;
use agent_cospace_archive::ArchiveStore;
use anyhow::{bail, Context, Result};
use std::path::Path;
use wake_core::models::AgentId;

fn read_token(path: &Path) -> Result<String> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
        bail!("token file must be a regular file");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            bail!("token file must be owner-only");
        }
    }
    let token = std::fs::read_to_string(path)?.trim().to_string();
    if token.len() < 32 {
        bail!("invalid token file");
    }
    Ok(token)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    match args.as_slice() {
        [_, command, from, to, config] if command == "relocate-data" => {
            agent_cospace_daemon::relocation::relocate_data(
                Path::new(from), Path::new(to), Path::new(config))?;
            println!("DATA root relocated to {to}");
        }
        [_, command, config, default] if command == "selected-data-root" => {
            println!("{}", agent_cospace_daemon::relocation::selected_root(
                Path::new(config), Path::new(default))?.display());
        }
        #[cfg(unix)]
        [_, command, data] if command == "serve-local" => {
            agent_cospace_daemon::ipc::serve(Path::new(data))?;
        }
        [_, command, data, agent, root, source] if command == "import" => {
            let agent = AgentId::from_str(agent).context("unsupported agent")?;
            let archive = ArchiveStore::open(Path::new(data))?;
            #[cfg(unix)]
            let _owner_lock = agent_cospace_daemon::collector::acquire_owner_lock(&archive)?;
            let receipt = agent_cospace_daemon::import_file(&archive, agent, Path::new(root), Path::new(source))?;
            println!("{} {} {}", receipt.source_key, receipt.revision_id, if receipt.created { "created" } else { "unchanged" });
        }
        [_, command, data, db, native_id] if command == "import-opencode" => {
            let archive = ArchiveStore::open(Path::new(data))?;
            #[cfg(unix)]
            let _owner_lock = agent_cospace_daemon::collector::acquire_owner_lock(&archive)?;
            let receipt = agent_cospace_daemon::import_opencode_session(&archive, Path::new(db), native_id)?;
            println!("{} {} {}", receipt.source_key, receipt.revision_id, if receipt.created { "created" } else { "unchanged" });
        }
        [_, command, data, agent, root] if command == "source-enable" => {
            let agent = AgentId::from_str(agent).context("unsupported agent")?;
            let archive = ArchiveStore::open(Path::new(data))?;
            #[cfg(unix)]
            let _owner_lock = agent_cospace_daemon::collector::acquire_owner_lock(&archive)?;
            agent_cospace_daemon::collector::enable_source(&archive, agent, Path::new(root))?;
            println!("source enabled");
        }
        [_, command, data, agent, root] if command == "source-disable" => {
            let agent = AgentId::from_str(agent).context("unsupported agent")?;
            let archive = ArchiveStore::open(Path::new(data))?;
            #[cfg(unix)]
            let _owner_lock = agent_cospace_daemon::collector::acquire_owner_lock(&archive)?;
            agent_cospace_daemon::collector::disable_source(&archive, agent, Path::new(root))?;
            println!("source disabled");
        }
        [_, command, data] if command == "scan-once" => {
            let archive = ArchiveStore::open(Path::new(data))?;
            #[cfg(unix)]
            let _owner_lock = agent_cospace_daemon::collector::acquire_owner_lock(&archive)?;
            let report = agent_cospace_daemon::collector::scan_once(&archive)?;
            println!("enabled={} discovered={} created={} unchanged={} failed_sessions={} failed_sources={}",
                report.enabled_sources, report.discovered_sessions, report.created_revisions,
                report.unchanged_sessions, report.failed_sessions, report.failed_sources);
        }
        #[cfg(unix)]
        [_, command, data] if command == "scan-loop" => {
            let archive = ArchiveStore::open(Path::new(data))?;
            agent_cospace_daemon::collector::run_loop(&archive, std::time::Duration::from_secs(30))?;
        }
        [_, command, data, source_key] if command == "show" => {
            let archive = ArchiveStore::open(Path::new(data))?;
            let revision = archive.latest(source_key)?.context("archived session not found")?;
            let body = serde_json::from_slice::<serde_json::Value>(&revision.parsed)?;
            println!("{}", serde_json::to_string_pretty(&body)?);
        }
        [_, command, data, cache] if command == "index" => {
            let archive = ArchiveStore::open(Path::new(data))?;
            let mut index = CacheIndex::open(Path::new(cache))?;
            println!("indexed {} sessions", index.rebuild(&archive)?);
        }
        [_, command, data, cache, query] if command == "search" => {
            let archive = ArchiveStore::open(Path::new(data))?;
            let index = CacheIndex::open(Path::new(cache))?;
            index.validate_root(&archive)?;
            let visible: std::collections::HashSet<_> =
                archive.visible_source_keys()?.into_iter().collect();
            for hit in index.search(query, 100)? {
                if !visible.contains(&hit.source_key) {
                    continue;
                }
                println!("{}\t{}\t{}", hit.source_key, hit.title, hit.snippet);
            }
        }
        [_, command, data, source_key, base, token_file, project_id] if command == "push-dev" => {
            let archive = ArchiveStore::open(Path::new(data))?;
            #[cfg(unix)]
            let _owner_lock = agent_cospace_daemon::collector::acquire_owner_lock(&archive)?;
            let token = read_token(Path::new(token_file))?;
            let publication_id = agent_cospace_daemon::company::push(&archive, source_key, base, &token, project_id)?;
            println!("{publication_id}");
        }
        [_, command, base, token_file, publication_id] if command == "fetch-dev" => {
            let token = read_token(Path::new(token_file))?;
            let body = agent_cospace_daemon::company::fetch(base, &token, publication_id)?;
            println!("{}", serde_json::to_string_pretty(&body)?);
        }
        [_, command, data, source_key, destination] if command == "export-dev" => {
            let archive = ArchiveStore::open(Path::new(data))?;
            agent_cospace_daemon::export::export_dev(&archive, source_key, Path::new(destination), false)?;
            println!("{}", destination);
        }
        [_, command, data, source_key, destination, flag] if command == "export-dev" && flag == "--all-revisions" => {
            let archive = ArchiveStore::open(Path::new(data))?;
            agent_cospace_daemon::export::export_dev(&archive, source_key, Path::new(destination), true)?;
            println!("{}", destination);
        }
        [_, command, data, source_key, destination] if command == "export-dataset-draft" => {
            let archive = ArchiveStore::open(Path::new(data))?;
            agent_cospace_daemon::export::export_dataset_draft(&archive, source_key, Path::new(destination), false)?;
            println!("{}", destination);
        }
        [_, command, data, source_key, destination, flag] if command == "export-dataset-draft" && flag == "--all-revisions" => {
            let archive = ArchiveStore::open(Path::new(data))?;
            agent_cospace_daemon::export::export_dataset_draft(&archive, source_key, Path::new(destination), true)?;
            println!("{}", destination);
        }
        [_, command, data, source_key, destination] if command == "export-dataset" => {
            let archive = ArchiveStore::open(Path::new(data))?;
            agent_cospace_daemon::export::export_dataset(&archive, source_key, Path::new(destination), false)?;
            println!("{}", destination);
        }
        [_, command, data, source_key, destination, flag] if command == "export-dataset" && flag == "--all-revisions" => {
            let archive = ArchiveStore::open(Path::new(data))?;
            agent_cospace_daemon::export::export_dataset(&archive, source_key, Path::new(destination), true)?;
            println!("{}", destination);
        }
        _ => bail!("usage: agent-cospace-archive import <DATA> <agent> <source-root> <source-file> | import-opencode <DATA> <db-file> <native-session-id> | source-enable <DATA> <agent> <source-root> | source-disable <DATA> <agent> <source-root> | scan-once <DATA> | scan-loop <DATA> | show <DATA> <source-key> | index <DATA> <CACHE> | search <DATA> <CACHE> <query> | export-dev <DATA> <source-key> <destination-dir> [--all-revisions] | export-dataset-draft <DATA> <source-key> <destination-dir> [--all-revisions] | push-dev <DATA> <source-key> <server-url> <token-file> <project-id> | fetch-dev <server-url> <token-file> <publication-id>"),
    }
    Ok(())
}
