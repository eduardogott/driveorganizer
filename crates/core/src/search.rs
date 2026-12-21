use crate::db::Catalog;
use crate::model::FileSummary;
use crate::query::compile;
use anyhow::Result;
use rusqlite::params_from_iter;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct SearchResult {
    pub total: i64,
    pub total_size: i64,
    pub offset: i64,
    pub items: Vec<FileSummary>,
    /// (year, count) histogram of the whole result set, for the timeline.
    pub years: Vec<(i64, i64)>,
}

impl Catalog {
    pub fn search(&self, query: &str, offset: i64, limit: i64) -> Result<SearchResult> {
        let (c, _) = compile(query)?;
        let base = "FROM files f JOIN roots r ON r.id=f.root_id";
        let (total, total_size): (i64, i64) = self.conn.query_row(
            &format!(
                "SELECT COUNT(*), COALESCE(SUM(f.size),0) {base} WHERE {}",
                c.where_sql
            ),
            params_from_iter(c.params.iter()),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let sql = format!(
            "SELECT {} {base} WHERE {} ORDER BY {} LIMIT {} OFFSET {}",
            Catalog::SUMMARY_COLS,
            c.where_sql,
            c.order_sql,
            limit.clamp(1, 5000),
            offset.max(0)
        );
        let mut st = self.conn.prepare(&sql)?;
        let items = st
            .query_map(params_from_iter(c.params.iter()), |r| {
                self.summary_from_row(r)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut st = self.conn.prepare(&format!(
            "SELECT CAST(strftime('%Y', f.taken_at, 'unixepoch') AS INTEGER) y, COUNT(*) {base}
             WHERE {} AND f.taken_at IS NOT NULL GROUP BY y ORDER BY y",
            c.where_sql
        ))?;
        let years = st
            .query_map(params_from_iter(c.params.iter()), |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(SearchResult {
            total,
            total_size,
            offset,
            items,
            years,
        })
    }

    pub fn search_ids(&self, query: &str) -> Result<Vec<i64>> {
        let (c, _) = compile(query)?;
        let sql = format!(
            "SELECT f.id FROM files f WHERE {} ORDER BY {}",
            c.where_sql, c.order_sql
        );
        let mut st = self.conn.prepare(&sql)?;
        let ids = st
            .query_map(params_from_iter(c.params.iter()), |r| r.get(0))?
            .collect::<Result<Vec<i64>, _>>()?;
        Ok(ids)
    }
}
