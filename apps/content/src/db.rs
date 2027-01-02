//! SQLite FTS5 (`trigram`) index with `LIKE` fallback for 1–2 char terms.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params, params_from_iter};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContentHit {
    pub path: String,
    pub name: String,
    pub snippet: String,
    pub score: f64,
}

pub struct ContentDb {
    conn: Connection,
}

fn init_conn(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_millis(500))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -8000;
         CREATE TABLE IF NOT EXISTS files (
             path TEXT PRIMARY KEY,
             mtime INTEGER NOT NULL,
             size INTEGER NOT NULL
         );
         CREATE VIRTUAL TABLE IF NOT EXISTS docs_fts USING fts5(
             path UNINDEXED,
             title,
             body,
             tokenize = 'trigram'
         );",
    )?;
    Ok(())
}

/// Default database path: `%LOCALAPPDATA%\Winova\content-index.db`.
#[must_use]
pub fn default_db_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Winova").join("content-index.db")
}

fn file_name_of(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned())
}

impl ContentDb {
    pub fn open_default() -> Result<Self> {
        let path = default_db_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Self::open_at(&path)
    }

    pub fn open_at(path: &Path) -> Result<Self> {
        let conn = Connection::open(path).with_context(|| format!("open sqlite {}", path.display()))?;
        init_conn(&conn)?;
        Ok(Self { conn })
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        init_conn(&conn)?;
        Ok(Self { conn })
    }

    /// Read-only connection for pipe search threads (WAL allows concurrent reads
    /// while the indexer holds the single write connection).
    pub fn open_readonly_at(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(Duration::from_millis(200))?;
        conn.execute_batch("PRAGMA query_only = ON; PRAGMA temp_store = MEMORY;")?;
        Ok(Self { conn })
    }

    pub fn needs_index(&self, path: &str, mtime: i64, size: i64) -> bool {
        self.conn
            .query_row(
                "SELECT mtime, size FROM files WHERE path = ?1",
                params![path],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()
            .ok()
            .flatten()
            != Some((mtime, size))
    }

    pub fn upsert_doc(
        &mut self,
        path: &str,
        title: &str,
        body: &str,
        mtime: i64,
        size: i64,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM docs_fts WHERE path = ?1", params![path])?;
        tx.execute(
            "INSERT INTO docs_fts(path, title, body) VALUES (?1, ?2, ?3)",
            params![path, title, body],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO files(path, mtime, size) VALUES (?1, ?2, ?3)",
            params![path, mtime, size],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_doc(&mut self, path: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM docs_fts WHERE path = ?1", params![path])?;
        tx.execute("DELETE FROM files WHERE path = ?1", params![path])?;
        tx.commit()?;
        Ok(())
    }

    pub fn prune_missing(&mut self, live_paths: &HashSet<String>) -> Result<usize> {
        let live_lower: HashSet<String> = live_paths.iter().map(|p| p.to_ascii_lowercase()).collect();
        let mut stmt = self.conn.prepare("SELECT path FROM files")?;
        let existing: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let mut removed = 0usize;
        for p in existing {
            if !live_lower.contains(&p.to_ascii_lowercase()) {
                self.delete_doc(&p)?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    pub fn indexed_count(&self) -> u64 {
        self.conn
            .query_row("SELECT COUNT(*) FROM files", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0)
            .max(0) as u64
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<ContentHit>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let terms: Vec<&str> = trimmed.split_whitespace().collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 200) as i64;
        let all_trigram = terms.iter().all(|t| t.chars().count() >= 3);
        if all_trigram {
            self.search_trigram(&terms, limit)
        } else {
            self.search_like(&terms, limit)
        }
    }

    fn search_trigram(&self, terms: &[&str], limit: i64) -> Result<Vec<ContentHit>> {
        let expr = terms
            .iter()
            .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" AND ");
        let mut stmt = self.conn.prepare(
            "SELECT path, snippet(docs_fts, 2, '【', '】', '…', 18), bm25(docs_fts, 0.0, 4.0, 1.0)
             FROM docs_fts
             WHERE docs_fts MATCH ?1
             ORDER BY bm25(docs_fts, 0.0, 4.0, 1.0)
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![expr, limit], |row| {
            let path: String = row.get(0)?;
            let snippet: String = row.get(1)?;
            let raw_bm25: f64 = row.get(2)?;
            let name = file_name_of(&path);
            // bm25 in SQLite is negative (more negative = better); negate so
            // callers see positive higher-is-better scores.
            let score = if raw_bm25.is_finite() { -raw_bm25 } else { 0.0 };
            Ok(ContentHit {
                path,
                name,
                snippet,
                score,
            })
        })?;
        let hits = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(hits)
    }

    fn search_like(&self, terms: &[&str], limit: i64) -> Result<Vec<ContentHit>> {
        let mut clauses = Vec::new();
        let mut params_list: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        for term in terms {
            let escaped = term
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let pattern = format!("%{escaped}%");
            let idx1 = params_list.len() + 1;
            params_list.push(Box::new(pattern.clone()));
            let idx2 = params_list.len() + 1;
            params_list.push(Box::new(pattern));
            clauses.push(format!("(body LIKE ?{idx1} ESCAPE '\\' OR title LIKE ?{idx2} ESCAPE '\\')"));
        }
        let limit_idx = params_list.len() + 1;
        params_list.push(Box::new(limit));
        let sql = format!(
            "SELECT path, title, body FROM docs_fts WHERE {} LIMIT ?{limit_idx}",
            clauses.join(" AND ")
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let param_refs: Vec<&dyn rusqlite::ToSql> =
            params_list.iter().map(|b| b.as_ref()).collect();
        let rows = stmt.query_map(params_from_iter(param_refs.iter().copied()), |row| {
            let path: String = row.get(0)?;
            let title: String = row.get(1)?;
            let body: String = row.get(2)?;
            Ok((path, title, body))
        })?;
        let mut hits = Vec::new();
        for r in rows {
            let (path, title, body) = r?;
            let mut total_hits = 0usize;
            let mut best_snippet = String::new();
            for term in terms {
                if let Some(pos) = body.find(term) {
                    let cnt = body.matches(term).count().min(50);
                    total_hits += cnt;
                    if best_snippet.is_empty() {
                        best_snippet = snippet_around(&body, pos, term);
                    }
                } else if title.contains(term) {
                    total_hits += 1;
                }
            }
            if best_snippet.is_empty() {
                best_snippet = body.chars().take(48).collect();
            }
            let name = file_name_of(&path);
            hits.push((
                total_hits as f64,
                ContentHit {
                    path,
                    name,
                    snippet: best_snippet,
                    score: 0.0,
                },
            ));
        }
        hits.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let max_score = hits.first().map(|(s, _)| *s).unwrap_or(1.0).max(1.0);
        Ok(hits
            .into_iter()
            .map(|(rank, mut h)| {
                h.score = rank.max(1.0) / max_score;
                h
            })
            .collect())
    }
}

fn snippet_around(body: &str, byte_pos: usize, term: &str) -> String {
    let before: String = body[..byte_pos]
        .chars()
        .rev()
        .take(28)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let after_start = (byte_pos + term.len()).min(body.len());
    let after: String = body[after_start..].chars().take(28).collect();
    format!("…{before}【{term}】{after}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract;

    fn sample_db() -> ContentDb {
        let mut db = ContentDb::open_in_memory().expect("memory db");
        db.upsert_doc(
            r"C:\Users\A\Desktop\contract.docx",
            "contract.docx",
            "本合同约定关于合同违约金的计算方式，违约金不得超过实际损失的百分之三十。",
            100,
            50,
        )
        .unwrap();
        db.upsert_doc(
            r"C:\Users\A\Documents\notes.md",
            "notes.md",
            "AI 助手可以辅助检索本地文档全文内容，支持快速定位。",
            100,
            60,
        )
        .unwrap();
        db
    }

    #[test]
    fn trigram_3plus_chinese_hit_and_snippet() {
        let db = sample_db();
        let hits = db.search("违约金", 12).expect("trigram search");
        assert!(!hits.is_empty(), "expected trigram hit for 违约金");
        assert!(hits[0].path.ends_with("contract.docx"));
        assert!(hits[0].snippet.contains("【违约金】"), "snippet: {}", hits[0].snippet);
        assert_eq!(hits[0].name, "contract.docx");

        // 4-char phrase that exists in notes.md.
        let hits2 = db.search("本地文档全文", 5).expect("search2");
        assert_eq!(hits2.len(), 1);
        assert!(hits2[0].name == "notes.md");

        assert!(db.search("", 5).unwrap().is_empty());
        assert!(db.search("   ", 5).unwrap().is_empty());
    }

    #[test]
    fn short_2char_term_falls_back_to_like() {
        let db = sample_db();
        let hits = db.search("合同", 10).expect("like search");
        assert_eq!(hits.len(), 1, "got {hits:?}");
        assert!(hits[0].snippet.contains("【合同】"), "snippet: {}", hits[0].snippet);
        assert!(hits[0].snippet.starts_with('…'));

        let ai_hits = db.search("AI", 10).expect("ascii short");
        assert_eq!(ai_hits.len(), 1);

        // Multi-term AND: short + long term.
        let both = db.search("合同 违约金", 10).expect("mixed");
        assert_eq!(both.len(), 1);

        // LIKE wildcard chars must be escaped, never treated as `%` wildcards.
        assert!(db.search("%", 10).unwrap().is_empty());
        assert!(db.search("_", 10).unwrap().is_empty());
    }

    #[test]
    fn incremental_needs_index_and_delete_and_prune() {
        let mut db = sample_db();
        assert_eq!(db.indexed_count(), 2);
        assert!(!db.needs_index(r"C:\Users\A\Desktop\contract.docx", 100, 50));
        assert!(db.needs_index(r"C:\Users\A\Desktop\contract.docx", 101, 50));
        assert!(db.needs_index(r"C:\new\file.txt", 1, 10));

        db.delete_doc(r"C:\Users\A\Documents\notes.md").unwrap();
        assert_eq!(db.indexed_count(), 1);
        assert!(db.search("本地文档全文", 5).unwrap().is_empty());

        let mut live = HashSet::new();
        live.insert(r"c:\users\a\desktop\contract.docx".to_owned());
        let removed = db.prune_missing(&live).unwrap();
        assert_eq!(removed, 0, "case-insensitive live set should keep the file");

        live.clear();
        let removed = db.prune_missing(&live).unwrap();
        assert_eq!(removed, 1);
        assert_eq!(db.indexed_count(), 0);
    }

    #[test]
    fn like_escapes_sql_injection_quotes_safely() {
        let mut db = ContentDb::open_in_memory().unwrap();
        db.upsert_doc(r"C:\t\a.txt", "a.txt", "plain body text", 1, 1).unwrap();
        assert!(db.search("' OR 1=1 --", 10).unwrap().is_empty());
        assert!(db.search("\" ) MATCH", 10).is_ok());
    }

    #[test]
    fn filename_helper_used_in_tests() {
        let _ = extract::is_supported(Path::new("a.docx"));
        assert_eq!(file_name_of(r"C:\dir\报告.pdf"), "报告.pdf");
    }
}
