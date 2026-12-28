use crate::model::{FileDescriptor, ParsedFile};
use anyhow::Result;
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const PARSER_VERSION: i64 = 5;

#[derive(Debug, Clone)]
struct CachedEntry {
    dev: u64,
    ino: u64,
    mtime_ns: i64,
    size: u64,
    wal_mtime_ns: i64,
    wal_size: u64,
    parsed: ParsedFile,
}

/// Persistent SQLite + in-memory file-level incremental cache.
pub struct ScanCache {
    conn: Connection,
    mem: HashMap<String, CachedEntry>,
}

impl ScanCache {
    pub fn open(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(db_path)?;
        Self::init_conn(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init_conn(conn)
    }

    fn init_conn(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS file_cache (
                 path_key TEXT PRIMARY KEY,
                 source TEXT NOT NULL,
                 dev INTEGER NOT NULL,
                 ino INTEGER NOT NULL,
                 mtime_ns INTEGER NOT NULL,
                 size INTEGER NOT NULL,
                 wal_mtime_ns INTEGER NOT NULL,
                 wal_size INTEGER NOT NULL,
                 parser_version INTEGER NOT NULL,
                 payload_json TEXT NOT NULL
             );",
        )?;

        let mut mem = HashMap::new();
        {
            let mut stmt = conn.prepare(
                "SELECT path_key, dev, ino, mtime_ns, size, wal_mtime_ns, wal_size, payload_json
                 FROM file_cache WHERE parser_version = ?1",
            )?;
            let rows = stmt.query_map([PARSER_VERSION], |row| {
                let path_key: String = row.get(0)?;
                let dev: i64 = row.get(1)?;
                let ino: i64 = row.get(2)?;
                let mtime_ns: i64 = row.get(3)?;
                let size: i64 = row.get(4)?;
                let wal_mtime_ns: i64 = row.get(5)?;
                let wal_size: i64 = row.get(6)?;
                let payload_json: String = row.get(7)?;
                Ok((
                    path_key,
                    dev as u64,
                    ino as u64,
                    mtime_ns,
                    size as u64,
                    wal_mtime_ns,
                    wal_size as u64,
                    payload_json,
                ))
            })?;
            for row in rows.flatten() {
                if let Ok(parsed) = serde_json::from_str::<ParsedFile>(&row.7) {
                    mem.insert(
                        row.0,
                        CachedEntry {
                            dev: row.1,
                            ino: row.2,
                            mtime_ns: row.3,
                            size: row.4,
                            wal_mtime_ns: row.5,
                            wal_size: row.6,
                            parsed,
                        },
                    );
                }
            }
        }

        Ok(Self { conn, mem })
    }

    pub fn get_if_fresh(&self, desc: &FileDescriptor) -> Option<&ParsedFile> {
        let entry = self.mem.get(&desc.path_key)?;
        if entry.dev == desc.dev
            && entry.ino == desc.ino
            && entry.mtime_ns == desc.mtime_ns
            && entry.size == desc.size
            && entry.wal_mtime_ns == desc.wal_mtime_ns
            && entry.wal_size == desc.wal_size
        {
            Some(&entry.parsed)
        } else {
            None
        }
    }

    pub fn upsert_batch(&mut self, items: &[(FileDescriptor, ParsedFile)]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO file_cache (
                    path_key, source, dev, ino, mtime_ns, size, wal_mtime_ns, wal_size, parser_version, payload_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(path_key) DO UPDATE SET
                    source=excluded.source,
                    dev=excluded.dev,
                    ino=excluded.ino,
                    mtime_ns=excluded.mtime_ns,
                    size=excluded.size,
                    wal_mtime_ns=excluded.wal_mtime_ns,
                    wal_size=excluded.wal_size,
                    parser_version=excluded.parser_version,
                    payload_json=excluded.payload_json",
            )?;
            for (desc, parsed) in items {
                let json = serde_json::to_string(parsed)?;
                stmt.execute(params![
                    desc.path_key,
                    desc.source,
                    desc.dev as i64,
                    desc.ino as i64,
                    desc.mtime_ns,
                    desc.size as i64,
                    desc.wal_mtime_ns,
                    desc.wal_size as i64,
                    PARSER_VERSION,
                    json
                ])?;
                self.mem.insert(
                    desc.path_key.clone(),
                    CachedEntry {
                        dev: desc.dev,
                        ino: desc.ino,
                        mtime_ns: desc.mtime_ns,
                        size: desc.size,
                        wal_mtime_ns: desc.wal_mtime_ns,
                        wal_size: desc.wal_size,
                        parsed: parsed.clone(),
                    },
                );
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    pub fn prune_stale(&mut self, active_keys: &HashSet<String>) -> Result<usize> {
        let stale: Vec<String> = self
            .mem
            .keys()
            .filter(|k| !active_keys.contains(*k))
            .cloned()
            .collect();
        if stale.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached("DELETE FROM file_cache WHERE path_key = ?1")?;
            for k in &stale {
                stmt.execute([k])?;
                self.mem.remove(k);
            }
        }
        tx.commit()?;
        Ok(stale.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AdapterKind, UsageRecord};
    use std::path::PathBuf;

    #[test]
    fn cache_hit_invalidation_and_prune() {
        let mut cache = ScanCache::open_in_memory().unwrap();
        let mut desc = FileDescriptor {
            path: PathBuf::from("/tmp/a.jsonl"),
            path_key: "/tmp/a.jsonl".to_string(),
            source: "codex".to_string(),
            kind: AdapterKind::Codex,
            dev: 1,
            ino: 100,
            mtime_ns: 1000,
            size: 200,
            wal_mtime_ns: 0,
            wal_size: 0,
            extra_key: String::new(),
        };
        let mut pf = ParsedFile::default();
        pf.records.push(UsageRecord {
            ts: 1700000000,
            source: "codex".into(),
            session_id: "s1".into(),
            dedup_key: "r1".into(),
            model: "GPT-6.2 Astra".into(),
            model_id: "gpt-6.2-astra".into(),
            input_tokens: 100,
            cache_read_tokens: 50,
            cache_write_tokens: 0,
            output_tokens: 20,
            thinking_tokens: 0,
            img_count: 0,
            stream_sec: 0.0,
            turn_idx: None,
        });

        cache.upsert_batch(&[(desc.clone(), pf)]).unwrap();
        assert_eq!(cache.get_if_fresh(&desc).unwrap().records.len(), 1);

        desc.size = 250;
        assert!(cache.get_if_fresh(&desc).is_none());

        let mut active = HashSet::new();
        active.insert("/tmp/other.jsonl".to_string());
        assert_eq!(cache.prune_stale(&active).unwrap(), 1);
    }
}
