//! People, places, events and tags.

use crate::db::{now, Catalog};
use crate::fold::fold;
use crate::model::*;
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;

/// Find or create a label. `name` may be a path ("Brasil/Bahia/Salvador") to
/// create a hierarchy; the returned id is the leaf.
pub fn ensure_label_tx(conn: &Connection, kind: LabelKind, name: &str) -> Result<i64> {
    let mut parent: Option<i64> = None;
    let parts: Vec<&str> = name
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        bail!("empty label name");
    }
    for part in parts {
        let f = fold(part);
        let found: Option<(i64, Option<i64>)> = conn
            .query_row(
                "SELECT id, parent_id FROM labels WHERE kind=?1 AND name_fold=?2",
                params![kind.as_str(), f],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let id = match found {
            Some((id, p)) => {
                if p.is_none() && parent.is_some() {
                    conn.execute(
                        "UPDATE labels SET parent_id=?1 WHERE id=?2",
                        params![parent, id],
                    )?;
                }
                id
            }
            None => {
                conn.execute(
                    "INSERT INTO labels(kind, name, name_fold, parent_id, created_at) VALUES (?1,?2,?3,?4,?5)",
                    params![kind.as_str(), part, f, parent, now()],
                )?;
                conn.last_insert_rowid()
            }
        };
        parent = Some(id);
    }
    Ok(parent.unwrap())
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LabelPatch {
    pub name: Option<String>,
    /// Some(None) clears the parent. Use 0 from the UI to clear.
    pub parent_id: Option<i64>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub start_at: Option<i64>,
    pub end_at: Option<i64>,
    pub notes: Option<String>,
    /// "1950", "1950-03" or "1950-03-21"; empty string clears it.
    pub birth_date: Option<String>,
}

const LABEL_COLS: &str = "l.id, l.kind, l.name, l.parent_id, l.lat, l.lon, l.start_at, l.end_at, l.notes, l.birth_date,
    (SELECT COUNT(*) FROM file_labels fl JOIN files f ON f.id=fl.file_id WHERE fl.label_id=l.id AND f.status='active'),
    (SELECT f.thumb FROM file_labels fl JOIN files f ON f.id=fl.file_id WHERE fl.label_id=l.id AND f.thumb IS NOT NULL AND f.status='active' ORDER BY f.taken_at LIMIT 1)";

impl Catalog {
    fn label_from_row(&self, r: &rusqlite::Row) -> rusqlite::Result<Label> {
        let kind: String = r.get(1)?;
        let cover: Option<String> = r.get(11)?;
        Ok(Label {
            id: r.get(0)?,
            kind: LabelKind::parse(&kind).unwrap_or(LabelKind::Event),
            name: r.get(2)?,
            parent_id: r.get(3)?,
            lat: r.get(4)?,
            lon: r.get(5)?,
            start_at: r.get(6)?,
            end_at: r.get(7)?,
            notes: r.get(8)?,
            birth_date: r.get(9)?,
            count: r.get(10)?,
            cover: cover.map(|c| self.thumbs_dir.join(c).to_string_lossy().to_string()),
        })
    }

    pub fn labels(&self, kind: Option<LabelKind>) -> Result<Vec<Label>> {
        let sql = format!("SELECT {LABEL_COLS} FROM labels l WHERE (?1 IS NULL OR l.kind=?1) ORDER BY l.kind, l.name_fold");
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map([kind.map(|k| k.as_str())], |r| self.label_from_row(r))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn label(&self, id: i64) -> Result<Label> {
        let sql = format!("SELECT {LABEL_COLS} FROM labels l WHERE l.id=?1");
        Ok(self
            .conn
            .query_row(&sql, [id], |r| self.label_from_row(r))?)
    }

    pub fn labels_of_file(&self, file_id: i64) -> Result<Vec<Label>> {
        let sql = format!("SELECT {LABEL_COLS} FROM labels l JOIN file_labels x ON x.label_id=l.id WHERE x.file_id=?1 ORDER BY l.kind, l.name_fold");
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map([file_id], |r| self.label_from_row(r))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn ensure_label(&self, kind: LabelKind, name: &str) -> Result<Label> {
        let id = ensure_label_tx(&self.conn, kind, name)?;
        self.label(id)
    }

    pub fn update_label(&self, id: i64, p: &LabelPatch) -> Result<Label> {
        if let Some(name) = &p.name {
            let name = name.trim();
            if name.is_empty() {
                bail!("empty name");
            }
            let kind: String =
                self.conn
                    .query_row("SELECT kind FROM labels WHERE id=?1", [id], |r| r.get(0))?;
            let clash: Option<i64> = self
                .conn
                .query_row(
                    "SELECT id FROM labels WHERE kind=?1 AND name_fold=?2 AND id<>?3",
                    params![kind, fold(name), id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(other) = clash {
                bail!("a {kind} named \"{name}\" already exists (id {other}) — use merge instead");
            }
            self.conn.execute(
                "UPDATE labels SET name=?1, name_fold=?2 WHERE id=?3",
                params![name, fold(name), id],
            )?;
        }
        if let Some(pid) = p.parent_id {
            if pid == 0 {
                self.conn
                    .execute("UPDATE labels SET parent_id=NULL WHERE id=?1", [id])?;
            } else {
                // prevent cycles
                let mut cur = Some(pid);
                while let Some(c) = cur {
                    if c == id {
                        bail!("a label cannot be inside itself");
                    }
                    cur = self
                        .conn
                        .query_row("SELECT parent_id FROM labels WHERE id=?1", [c], |r| {
                            r.get(0)
                        })
                        .optional()?
                        .flatten();
                }
                self.conn.execute(
                    "UPDATE labels SET parent_id=?1 WHERE id=?2",
                    params![pid, id],
                )?;
            }
        }
        if p.lat.is_some() || p.lon.is_some() {
            self.conn.execute(
                "UPDATE labels SET lat=?1, lon=?2 WHERE id=?3",
                params![p.lat, p.lon, id],
            )?;
        }
        if p.start_at.is_some() || p.end_at.is_some() {
            self.conn.execute(
                "UPDATE labels SET start_at=?1, end_at=?2 WHERE id=?3",
                params![p.start_at, p.end_at, id],
            )?;
        }
        if let Some(b) = &p.birth_date {
            let b = b.trim();
            if b.is_empty() {
                self.conn
                    .execute("UPDATE labels SET birth_date=NULL WHERE id=?1", [id])?;
            } else {
                let Some(b) = crate::db::normalize_birth(b) else {
                    bail!("birth date \"{b}\" not understood — use 1950, 1950-03 or 1950-03-21");
                };
                self.conn.execute(
                    "UPDATE labels SET birth_date=?1 WHERE id=?2",
                    params![b, id],
                )?;
            }
        }
        if let Some(n) = &p.notes {
            self.conn.execute(
                "UPDATE labels SET notes=?1 WHERE id=?2",
                params![Some(n.as_str()).filter(|s| !s.trim().is_empty()), id],
            )?;
        }
        self.label(id)
    }

    pub fn delete_label(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM labels WHERE id=?1", [id])?;
        Ok(())
    }

    /// Move everything from `from` into `into` and delete `from`
    /// (e.g. "Mae", "Mãe" and "Mom" are the same person).
    pub fn merge_labels(&self, from: i64, into: i64) -> Result<()> {
        if from == into {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("INSERT OR IGNORE INTO file_labels(file_id, label_id, source) SELECT file_id, ?2, source FROM file_labels WHERE label_id=?1", params![from, into])?;
        tx.execute(
            "UPDATE labels SET parent_id=?2 WHERE parent_id=?1",
            params![from, into],
        )?;
        tx.execute("DELETE FROM labels WHERE id=?1", [from])?;
        tx.commit()?;
        Ok(())
    }

    /// Labels of a kind used most recently by hand — for quick picks in Review.
    pub fn recent_labels(&self, kind: LabelKind, limit: i64) -> Result<Vec<Label>> {
        let sql = format!(
            "SELECT {LABEL_COLS} FROM labels l WHERE l.kind=?1 AND l.id IN (
               SELECT fl.label_id FROM file_labels fl JOIN files f ON f.id=fl.file_id
               WHERE f.edited_at IS NOT NULL GROUP BY fl.label_id ORDER BY MAX(f.edited_at) DESC, COUNT(*) DESC LIMIT ?2)"
        );
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(params![kind.as_str(), limit], |r| self.label_from_row(r))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn assign(&self, file_ids: &[i64], label_id: i64, source: &str) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        let mut n = 0;
        {
            let mut st = tx.prepare(
                "INSERT OR IGNORE INTO file_labels(file_id, label_id, source) VALUES (?1,?2,?3)",
            )?;
            for id in file_ids {
                n += st.execute(params![id, label_id, source])?;
            }
        }
        tx.commit()?;
        if n > 0 {
            self.touch(file_ids)?;
        }
        Ok(n)
    }

    pub fn unassign(&self, file_ids: &[i64], label_id: i64) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        let mut n = 0;
        {
            let mut st = tx.prepare("DELETE FROM file_labels WHERE file_id=?1 AND label_id=?2")?;
            for id in file_ids {
                n += st.execute(params![id, label_id])?;
            }
        }
        tx.commit()?;
        if n > 0 {
            self.touch(file_ids)?;
        }
        Ok(n)
    }

    /// Label every file matching a search query.
    pub fn assign_query(&self, query: &str, label_id: i64) -> Result<usize> {
        let ids = self.search_ids(query)?;
        self.assign(&ids, label_id, "bulk")
    }

    /// Label every media file in a folder (optionally including subfolders).
    pub fn assign_folder(
        &self,
        root_id: i64,
        dir: &str,
        recursive: bool,
        label_id: i64,
    ) -> Result<usize> {
        let like = format!("{}/%", dir.replace('%', "\\%").replace('_', "\\_"));
        Ok(self.conn.execute(
            "INSERT OR IGNORE INTO file_labels(file_id, label_id, source)
             SELECT id, ?1, 'folder' FROM files WHERE root_id=?2 AND status='active' AND kind IN ('image','raw','video')
               AND (dir=?3 OR (?4 AND (?3='' OR dir LIKE ?5 ESCAPE '\\')))",
            params![label_id, root_id, dir, recursive, like],
        )?)
    }
}
