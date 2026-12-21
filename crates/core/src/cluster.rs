//! Suggestions: group photos into likely *events* (bursts of activity in time)
//! and likely *places* (GPS clusters), so you can name hundreds of photos at once.

use crate::db::Catalog;
use anyhow::Result;
use rusqlite::params;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct EventSuggestion {
    pub start_at: i64,
    pub end_at: i64,
    pub count: i64,
    /// A few thumbnails to recognise the moment.
    pub samples: Vec<String>,
    /// Most common folder among the photos — often already a good name.
    pub folder_hint: Option<String>,
    /// Existing event label on most of these photos, if any.
    pub existing_event: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PlaceSuggestion {
    pub lat: f64,
    pub lon: f64,
    pub min_lat: f64,
    pub max_lat: f64,
    pub min_lon: f64,
    pub max_lon: f64,
    pub count: i64,
    pub first_at: Option<i64>,
    pub last_at: Option<i64>,
    pub samples: Vec<String>,
    pub existing_place: Option<String>,
}

impl Catalog {
    /// Split the timeline wherever there is a gap longer than `gap_hours`.
    /// Only reliable dates are used (not file modification times).
    pub fn event_suggestions(
        &self,
        gap_hours: f64,
        min_files: usize,
        only_unlabelled: bool,
    ) -> Result<Vec<EventSuggestion>> {
        let mut st = self.conn.prepare(
            "SELECT id, taken_at, thumb, dir FROM files WHERE status='active' AND kind IN ('image','raw','video')
             AND taken_at IS NOT NULL AND taken_src IN ('exif','sidecar','video','filename','manual') ORDER BY taken_at",
        )?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let gap = (gap_hours * 3600.0) as i64;
        let mut clusters: Vec<Vec<usize>> = vec![];
        for (i, r) in rows.iter().enumerate() {
            match clusters.last_mut() {
                Some(c) if r.1 - rows[*c.last().unwrap()].1 <= gap => c.push(i),
                _ => clusters.push(vec![i]),
            }
        }
        let mut out = vec![];
        for c in clusters.into_iter().filter(|c| c.len() >= min_files) {
            let first = &rows[c[0]];
            let last = &rows[*c.last().unwrap()];
            let existing: Option<(String, i64)> = self
                .conn
                .query_row(
                    "SELECT l.name, COUNT(*) n FROM file_labels fl JOIN labels l ON l.id=fl.label_id JOIN files f ON f.id=fl.file_id
                     WHERE l.kind='event' AND f.status='active' AND f.taken_at BETWEEN ?1 AND ?2 GROUP BY l.id ORDER BY n DESC LIMIT 1",
                    params![first.1, last.1],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();
            let existing_event = existing
                .filter(|(_, n)| *n * 2 >= c.len() as i64)
                .map(|(n, _)| n);
            if only_unlabelled && existing_event.is_some() {
                continue;
            }
            let mut dirs: std::collections::HashMap<&str, usize> = Default::default();
            for i in &c {
                *dirs.entry(rows[*i].3.as_str()).or_default() += 1;
            }
            let folder_hint = dirs
                .into_iter()
                .max_by_key(|(_, n)| *n)
                .map(|(d, _)| d.rsplit('/').next().unwrap_or(d).to_string())
                .filter(|d| !d.is_empty());
            let step = (c.len() / 6).max(1);
            let samples = c
                .iter()
                .step_by(step)
                .filter_map(|i| rows[*i].2.as_ref())
                .take(6)
                .map(|t| self.thumbs_dir.join(t).to_string_lossy().to_string())
                .collect();
            out.push(EventSuggestion {
                start_at: first.1,
                end_at: last.1,
                count: c.len() as i64,
                samples,
                folder_hint,
                existing_event,
            });
        }
        out.reverse(); // newest first
        Ok(out)
    }

    /// Bucket GPS positions into cells of roughly `cell_km` and merge neighbours.
    pub fn place_suggestions(
        &self,
        cell_km: f64,
        min_files: usize,
        only_unlabelled: bool,
    ) -> Result<Vec<PlaceSuggestion>> {
        let mut st = self.conn.prepare(
            "SELECT id, lat, lon, taken_at, thumb FROM files WHERE status='active' AND lat IS NOT NULL AND lon IS NOT NULL",
        )?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, f64>(1)?,
                    r.get::<_, f64>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let deg = cell_km.max(0.05) / 111.0;
        let key = |lat: f64, lon: f64| {
            (
                (lat / deg).floor() as i64,
                (lon / (deg / lat.to_radians().cos().abs().max(0.05))).floor() as i64,
            )
        };
        let mut cells: std::collections::HashMap<(i64, i64), Vec<usize>> = Default::default();
        for (i, r) in rows.iter().enumerate() {
            cells.entry(key(r.1, r.2)).or_default().push(i);
        }
        // merge 8-connected cells (flood fill)
        let mut seen = std::collections::HashSet::new();
        let keys: Vec<_> = cells.keys().copied().collect();
        let mut out = vec![];
        for k in keys {
            if !seen.insert(k) {
                continue;
            }
            let mut stack = vec![k];
            let mut members = vec![];
            while let Some(c) = stack.pop() {
                members.extend(cells[&c].iter().copied());
                for dx in -1..=1 {
                    for dy in -1..=1 {
                        let n = (c.0 + dx, c.1 + dy);
                        if cells.contains_key(&n) && seen.insert(n) {
                            stack.push(n);
                        }
                    }
                }
            }
            if members.len() < min_files {
                continue;
            }
            let n = members.len() as f64;
            let lat = members.iter().map(|i| rows[*i].1).sum::<f64>() / n;
            let lon = members.iter().map(|i| rows[*i].2).sum::<f64>() / n;
            let fold =
                |f: fn(f64, f64) -> f64,
                 init: f64,
                 sel: fn(&(i64, f64, f64, Option<i64>, Option<String>)) -> f64| {
                    members.iter().map(|i| sel(&rows[*i])).fold(init, f)
                };
            let (min_lat, max_lat) = (
                fold(f64::min, f64::MAX, |r| r.1),
                fold(f64::max, f64::MIN, |r| r.1),
            );
            let (min_lon, max_lon) = (
                fold(f64::min, f64::MAX, |r| r.2),
                fold(f64::max, f64::MIN, |r| r.2),
            );
            let ids = members
                .iter()
                .map(|i| rows[*i].0.to_string())
                .collect::<Vec<_>>()
                .join(",");
            let existing: Option<(String, i64)> = self
                .conn
                .query_row(
                    &format!("SELECT l.name, COUNT(*) c FROM file_labels fl JOIN labels l ON l.id=fl.label_id WHERE l.kind='place' AND fl.file_id IN ({ids}) GROUP BY l.id ORDER BY c DESC LIMIT 1"),
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();
            let existing_place = existing
                .filter(|(_, c)| (*c as f64) * 2.0 >= n)
                .map(|(name, _)| name);
            if only_unlabelled && existing_place.is_some() {
                continue;
            }
            let step = (members.len() / 6).max(1);
            let samples = members
                .iter()
                .step_by(step)
                .filter_map(|i| rows[*i].4.as_ref())
                .take(6)
                .map(|t| self.thumbs_dir.join(t).to_string_lossy().to_string())
                .collect();
            let times: Vec<i64> = members.iter().filter_map(|i| rows[*i].3).collect();
            out.push(PlaceSuggestion {
                lat,
                lon,
                min_lat,
                max_lat,
                min_lon,
                max_lon,
                count: members.len() as i64,
                first_at: times.iter().min().copied(),
                last_at: times.iter().max().copied(),
                samples,
                existing_place,
            });
        }
        out.sort_by_key(|p| std::cmp::Reverse(p.count));
        Ok(out)
    }

    /// Label all media taken between two instants (inclusive).
    pub fn assign_time_range(&self, start_at: i64, end_at: i64, label_id: i64) -> Result<usize> {
        self.conn.execute("UPDATE labels SET start_at=COALESCE(start_at, ?1), end_at=COALESCE(end_at, ?2) WHERE id=?3 AND kind='event'", params![start_at, end_at, label_id])?;
        Ok(self.conn.execute(
            "INSERT OR IGNORE INTO file_labels(file_id, label_id, source)
             SELECT id, ?3, 'auto' FROM files WHERE status='active' AND kind IN ('image','raw','video')
             AND taken_at BETWEEN ?1 AND ?2 AND taken_src<>'mtime'",
            params![start_at, end_at, label_id],
        )?)
    }

    /// Label all media whose GPS falls in a box, and remember the place's centre.
    pub fn assign_gps_box(
        &self,
        min_lat: f64,
        max_lat: f64,
        min_lon: f64,
        max_lon: f64,
        label_id: i64,
    ) -> Result<usize> {
        let pad = 0.0005;
        self.conn.execute(
            "UPDATE labels SET lat=COALESCE(lat, ?1), lon=COALESCE(lon, ?2) WHERE id=?3",
            params![
                (min_lat + max_lat) / 2.0,
                (min_lon + max_lon) / 2.0,
                label_id
            ],
        )?;
        Ok(self.conn.execute(
            "INSERT OR IGNORE INTO file_labels(file_id, label_id, source)
             SELECT id, ?5, 'auto' FROM files WHERE status='active' AND lat BETWEEN ?1 AND ?2 AND lon BETWEEN ?3 AND ?4",
            params![min_lat - pad, max_lat + pad, min_lon - pad, max_lon + pad, label_id],
        )?)
    }

    /// For every place label with coordinates, tag nearby photos (within `radius_km`)
    /// that don't have a place yet.
    pub fn apply_places_by_gps(&self, radius_km: f64) -> Result<usize> {
        let mut st = self.conn.prepare("SELECT id, lat, lon FROM labels WHERE kind='place' AND lat IS NOT NULL AND lon IS NOT NULL")?;
        let places = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, f64>(1)?,
                    r.get::<_, f64>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut n = 0;
        for (id, lat, lon) in places {
            let dlat = radius_km / 111.0;
            let dlon = radius_km / (111.0 * lat.to_radians().cos().abs().max(0.01));
            n += self.conn.execute(
                "INSERT OR IGNORE INTO file_labels(file_id, label_id, source)
                 SELECT f.id, ?5, 'auto' FROM files f WHERE f.status='active' AND f.lat BETWEEN ?1 AND ?2 AND f.lon BETWEEN ?3 AND ?4
                 AND f.id NOT IN (SELECT fl.file_id FROM file_labels fl JOIN labels l ON l.id=fl.label_id WHERE l.kind='place')",
                params![lat - dlat, lat + dlat, lon - dlon, lon + dlon, id],
            )?;
        }
        Ok(n)
    }
}
