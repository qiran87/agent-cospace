//! Disposable full-text index derived only from committed archive revisions.

use super::{private_dir, ArchiveStore};
use anyhow::{bail, Result};
use rusqlite::{params, Connection};
use std::fs;
use std::path::{Path, PathBuf};

pub struct CacheIndex {
    root: PathBuf,
    conn: Connection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub source_key: String,
    pub title: String,
    pub snippet: String,
}

impl CacheIndex {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        private_dir(root.as_ref())?;
        let root = root.as_ref().canonicalize()?;
        let db_path = root.join("index.sqlite");
        match fs::symlink_metadata(&db_path) {
            Ok(meta) if !meta.file_type().is_file() => bail!("index.sqlite must be a regular file"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            _ => {}
        }
        let conn = Connection::open(&db_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&db_path, fs::Permissions::from_mode(0o600))?;
        }
        conn.execute_batch("PRAGMA journal_mode=WAL; CREATE VIRTUAL TABLE IF NOT EXISTS archived_sessions USING fts5(source_key UNINDEXED, title, body);")?;
        Ok(Self { root, conn })
    }

    pub fn rebuild(&mut self, archive: &ArchiveStore) -> Result<usize> {
        self.validate_root(archive)?;
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM archived_sessions", [])?;
        let mut count = 0;
        for key in archive.source_keys()? {
            let revision = archive
                .latest(&key)?
                .ok_or_else(|| anyhow::anyhow!("missing latest revision"))?;
            let body = String::from_utf8(revision.parsed)?;
            tx.execute(
                "INSERT INTO archived_sessions(source_key,title,body) VALUES(?1,?2,?3)",
                params![key, revision.metadata.title, body],
            )?;
            count += 1;
        }
        tx.commit()?;
        Ok(count)
    }

    pub fn validate_root(&self, archive: &ArchiveStore) -> Result<()> {
        let data = archive.data_root().canonicalize()?;
        if self.root.starts_with(&data) || data.starts_with(&self.root) {
            bail!("CACHE and DATA must be separate roots");
        }
        Ok(())
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let words: Vec<&str> = query
            .split_whitespace()
            .filter(|word| !word.is_empty())
            .collect();
        if words.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let expression = words
            .iter()
            .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" AND ");
        let mut stmt = self.conn.prepare("SELECT source_key,title,snippet(archived_sessions,2,'[',']','…',16) FROM archived_sessions WHERE archived_sessions MATCH ?1 ORDER BY rank LIMIT ?2")?;
        let hits = stmt
            .query_map(params![expression, limit.min(500) as i64], |r| {
                Ok(SearchHit {
                    source_key: r.get(0)?,
                    title: r.get(1)?,
                    snippet: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !hits.is_empty() || query.len() > 256 {
            return Ok(hits);
        }
        // SQLite's default unicode61 tokenizer treats an uninterrupted CJK
        // sentence as one token. A literal substring fallback makes a short
        // Chinese query find the same archived text without interpreting SQL
        // wildcards or changing the disposable index format.
        let mut fallback = self.conn.prepare(
            "SELECT source_key,title,CASE WHEN instr(title,?1)>0 THEN title ELSE substr(body,max(1,instr(body,?1)-40),120) END \
             FROM archived_sessions WHERE instr(title,?1)>0 OR instr(body,?1)>0 LIMIT ?2",
        )?;
        let literal = fallback
            .query_map(params![query.trim(), limit.min(500) as i64], |r| {
                Ok(SearchHit {
                    source_key: r.get(0)?,
                    title: r.get(1)?,
                    snippet: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(literal)
    }
}
