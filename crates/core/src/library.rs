//! One portable file describing the whole library: `library.json` at the top
//! of each library folder. Every photo/video with its date, place,
//! people, events, tags, rating and notes, plus the label hierarchy — readable
//! by anything (a text editor, Python, Excel's JSON import) without this app.

use crate::db::{now, Catalog};
use anyhow::Result;
use serde::Serialize;
use std::collections::HashMap;
use std::io::Write;

pub const LIBRARY_FILE: &str = "library.json";

#[derive(Serialize)]
struct LibraryDoc<'a> {
    format: &'static str,
    version: u32,
    generated_at: String,
    generator: String,
    notes: &'static str,
    labels: Vec<LabelOut>,
    files: &'a [FileOut],
}

#[derive(Serialize)]
struct LabelOut {
    id: i64,
    kind: String,
    name: String,
    /// Full hierarchy, e.g. ["Brasil", "Bahia", "Salvador"].
    path: Vec<String>,
    parent_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lat: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lon: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    files: i64,
}

#[derive(Serialize)]
pub struct FileOut {
    /// Path relative to the folder holding library.json, always with "/".
    path: String,
    kind: String,
    size: i64,
    /// BLAKE3 of the file as it is now.
    blake3: Option<String>,
    /// Set when the file was compressed: its size and BLAKE3 before that
    /// (i.e. of the original that is still on Google Drive).
    #[serde(skip_serializing_if = "Option::is_none")]
    original_size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    original_blake3: Option<String>,
    /// Local time the photo was taken (cameras store no time zone).
    taken_at: Option<String>,
    /// Where the date came from: exif, sidecar, video, filename, manual, mtime.
    date_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lat: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lon: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    camera: Option<String>,
    width: Option<i64>,
    height: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration: Option<f64>,
    rating: i64,
    favorite: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    people: Vec<String>,
    places: Vec<String>,
    events: Vec<String>,
    tags: Vec<String>,
}

fn iso(t: Option<i64>) -> Option<String> {
    t.and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|d| d.format("%Y-%m-%dT%H:%M:%S").to_string())
}

impl Catalog {
    /// Write `library.json` at the top of every library folder.
    pub fn write_libraries(&self) -> Result<usize> {
        let mut n = 0;
        for r in self.roots()? {
            n += self.write_library(r.id)?;
        }
        Ok(n)
    }

    /// Write `<root>/library.json` describing every photo/video in that folder.
    /// Written to a temp file first, then renamed, so a crash never leaves a
    /// half-written library.
    pub fn write_library(&self, root_id: i64) -> Result<usize> {
        let dest = self.root_path(root_id)?;
        let media = "f.root_id=?1 AND f.status='active' AND f.kind IN ('image','raw','video')";
        // labels with full paths
        let mut st = self.conn.prepare(&format!(
            "SELECT l.id, l.kind, l.name, l.parent_id, l.lat, l.lon, l.start_at, l.end_at, l.notes,
                    (SELECT COUNT(*) FROM file_labels fl JOIN files f ON f.id=fl.file_id WHERE fl.label_id=l.id AND {media})
             FROM labels l ORDER BY l.kind, l.name_fold"
        ))?;
        #[allow(clippy::type_complexity)]
        let rows: Vec<(i64, String, String, Option<i64>, Option<f64>, Option<f64>, Option<i64>, Option<i64>, Option<String>, i64)> = st
            .query_map([root_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?)))?
            .collect::<Result<_, _>>()?;
        let by_id: HashMap<i64, (String, Option<i64>)> = rows.iter().map(|r| (r.0, (r.2.clone(), r.3))).collect();
        let path_of = |id: i64| -> Vec<String> {
            let mut p = vec![];
            let mut cur = Some(id);
            while let Some(c) = cur {
                if p.len() > 32 {
                    break;
                }
                match by_id.get(&c) {
                    Some((n, parent)) => {
                        p.insert(0, n.clone());
                        cur = *parent;
                    }
                    None => break,
                }
            }
            p
        };
        let labels: Vec<LabelOut> = rows
            .iter()
            .map(|r| LabelOut {
                id: r.0,
                kind: r.1.clone(),
                name: r.2.clone(),
                path: path_of(r.0),
                parent_id: r.3,
                lat: r.4,
                lon: r.5,
                start: iso(r.6),
                end: iso(r.7),
                notes: r.8.clone(),
                files: r.9,
            })
            .collect();

        // labels per file, in one pass
        let mut per_file: HashMap<i64, Vec<(String, String)>> = HashMap::new();
        let mut st = self.conn.prepare(&format!(
            "SELECT fl.file_id, l.kind, l.id FROM file_labels fl JOIN labels l ON l.id=fl.label_id
             JOIN files f ON f.id=fl.file_id WHERE {media} ORDER BY l.name_fold"
        ))?;
        for r in st.query_map([root_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))? {
            let (fid, kind, lid) = r?;
            // places are written with their hierarchy ("Brasil/Bahia/Salvador")
            let name = if kind == "place" { path_of(lid).join("/") } else { by_id.get(&lid).map(|x| x.0.clone()).unwrap_or_default() };
            per_file.entry(fid).or_default().push((kind, name));
        }

        let mut st = self.conn.prepare(&format!(
            "SELECT f.id, f.orig_hash, f.rel_path, f.kind, f.hash, f.size, f.taken_at, f.taken_src, f.lat, f.lon, f.camera, f.width, f.height,
                    f.duration, f.rating, f.favorite, f.notes, f.orig_size, f.compressed_at
             FROM files f WHERE {media} ORDER BY f.rel_path"
        ))?;
        let mut files = vec![];
        for r in st.query_map([root_id], |r| {
            let size: i64 = r.get(5)?;
            let orig_size: Option<i64> = r.get(17)?;
            let replaced = orig_size.map(|o| o != size).unwrap_or(false);
            Ok((
                r.get::<_, i64>(0)?,
                FileOut {
                    path: r.get(2)?,
                    kind: r.get(3)?,
                    size,
                    blake3: r.get(4)?,
                    original_size: if replaced { orig_size } else { None },
                    original_blake3: if replaced { r.get(1)? } else { None },
                    taken_at: iso(r.get(6)?),
                    date_source: r.get(7)?,
                    lat: r.get(8)?,
                    lon: r.get(9)?,
                    camera: r.get(10)?,
                    width: r.get(11)?,
                    height: r.get(12)?,
                    duration: r.get(13)?,
                    rating: r.get(14)?,
                    favorite: r.get::<_, i64>(15)? != 0,
                    notes: r.get(16)?,
                    people: vec![],
                    places: vec![],
                    events: vec![],
                    tags: vec![],
                },
            ))
        })? {
            let (id, mut f) = r?;
            for (kind, name) in per_file.remove(&id).unwrap_or_default() {
                match kind.as_str() {
                    "person" => f.people.push(name),
                    "place" => f.places.push(name),
                    "event" => f.events.push(name),
                    _ => f.tags.push(name),
                }
            }
            files.push(f);
        }

        let doc = LibraryDoc {
            format: "drive-organizer-library",
            version: 1,
            generated_at: iso(Some(now())).unwrap_or_default(),
            generator: format!("Drive Organizer {}", env!("CARGO_PKG_VERSION")),
            notes: "Dates are local camera time without time zone. 'path' is relative to this file's folder. original_* describe the file before compression (the copy kept on Google Drive).",
            labels,
            files: &files,
        };
        let tmp = dest.join(format!("{LIBRARY_FILE}.tmp"));
        {
            let mut w = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
            serde_json::to_writer_pretty(&mut w, &doc)?;
            w.write_all(b"\n")?;
            w.flush()?;
        }
        std::fs::rename(&tmp, dest.join(LIBRARY_FILE))?;
        Ok(files.len())
    }
}
