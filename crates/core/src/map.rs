//! Map view: photo positions for a search, and locations set by hand.

use crate::db::Catalog;
use crate::query::compile;
use anyhow::{bail, Result};
use rusqlite::{params, params_from_iter};
use serde::Serialize;

/// One photo on the map, kept small because there can be tens of thousands.
#[derive(Debug, Clone, Serialize)]
pub struct MapPoint {
    pub id: i64,
    pub lat: f64,
    pub lon: f64,
    /// Absolute thumbnail path.
    pub t: Option<String>,
    /// taken_at (naive local unix seconds).
    pub d: Option<i64>,
    /// 2 = favourite, else the rating scaled down — used to pick cluster covers.
    pub s: i64,
    /// Location set by hand.
    pub m: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MapData {
    pub points: Vec<MapPoint>,
    /// Files matching the search that have no location.
    pub without_location: i64,
}

impl Catalog {
    /// Every file of `query` that has a location.
    pub fn map_points(&self, query: &str) -> Result<MapData> {
        let (c, _) = compile(query)?;
        let sql = format!(
            "SELECT f.id, f.lat, f.lon, f.thumb, f.taken_at, f.favorite*10 + f.rating, f.gps_src='manual'
             FROM files f WHERE ({}) AND f.lat IS NOT NULL AND f.lon IS NOT NULL ORDER BY {}",
            c.where_sql, c.order_sql
        );
        let mut st = self.conn.prepare(&sql)?;
        let points = st
            .query_map(params_from_iter(c.params.iter()), |r| {
                let t: Option<String> = r.get(3)?;
                Ok(MapPoint {
                    id: r.get(0)?,
                    lat: r.get(1)?,
                    lon: r.get(2)?,
                    t: t.map(|t| self.thumbs_dir.join(t).to_string_lossy().to_string()),
                    d: r.get(4)?,
                    s: r.get(5)?,
                    m: r.get::<_, Option<bool>>(6)?.unwrap_or(false),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let without_location: i64 = self.conn.query_row(
            &format!("SELECT COUNT(*) FROM files f WHERE ({}) AND f.lat IS NULL", c.where_sql),
            params_from_iter(c.params.iter()),
            |r| r.get(0),
        )?;
        Ok(MapData { points, without_location })
    }

    /// Set (or with `None`, remove) the location of files by hand. Hand-set
    /// locations survive rescans, even when the file's own GPS says otherwise.
    pub fn set_location(&self, ids: &[i64], at: Option<(f64, f64)>) -> Result<usize> {
        if let Some((lat, lon)) = at {
            if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
                bail!("location out of range: {lat}, {lon}");
            }
        }
        let (lat, lon) = at.map(|(a, b)| (Some(a), Some(b))).unwrap_or((None, None));
        let tx = self.conn.unchecked_transaction()?;
        let mut n = 0;
        {
            let mut st = tx.prepare("UPDATE files SET lat=?1, lon=?2, gps_src='manual' WHERE id=?3")?;
            for id in ids {
                n += st.execute(params![lat, lon, id])?;
            }
        }
        tx.commit()?;
        Ok(n)
    }
}
