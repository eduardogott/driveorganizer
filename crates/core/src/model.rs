use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Root {
    pub id: i64,
    pub path: String,
    pub added_at: i64,
    pub file_count: i64,
    pub total_size: i64,
}

/// What the grid needs for one tile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileSummary {
    pub id: i64,
    pub root_id: i64,
    pub rel_path: String,
    pub abs_path: String,
    pub file_name: String,
    pub kind: String,
    pub size: i64,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration: Option<f64>,
    pub taken_at: Option<i64>,
    pub thumb: Option<String>,
    pub status: String,
    /// None = date as recorded; "day" | "month" | "year" | "decade" when only roughly known.
    pub date_prec: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileDetail {
    #[serde(flatten)]
    pub summary: FileSummary,
    pub ext: String,
    pub mtime: i64,
    pub hash: Option<String>,
    pub phash: Option<i64>,
    pub taken_src: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub camera: Option<String>,
    pub orientation: Option<i64>,
    pub notes: Option<String>,
    /// Size before compression (None = never compressed).
    pub orig_size: Option<i64>,
    pub compressed_at: Option<i64>,
    pub error: Option<String>,
    /// "manual" when the location was set on the map.
    pub gps_src: Option<String>,
    pub sha256: Option<String>,
    /// SHA-256 of the original before compression (the copy on Google Drive).
    pub orig_sha256: Option<String>,
    /// Where the file was before the first re-file (its place on Google Drive).
    pub orig_path: Option<String>,
    pub origin: Option<String>,
    pub origin_src: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub software: Option<String>,
    pub iso: Option<i64>,
    pub exposure: Option<f64>,
    pub fnumber: Option<f64>,
    pub focal: Option<f64>,
    pub alt: Option<f64>,
    pub vcodec: Option<String>,
    pub fps: Option<f64>,
    pub acodec: Option<String>,
    pub orig_name: Option<String>,
    pub compress_params: Option<String>,
    /// When the file first entered the catalog.
    pub first_seen: Option<i64>,
    pub reviewed_at: Option<i64>,
    pub edited_at: Option<i64>,
    pub labels: Vec<Label>,
    /// Other files with exactly the same bytes.
    pub duplicates: Vec<FileSummary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum LabelKind {
    Person,
    Place,
    Event,
}

impl LabelKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            LabelKind::Person => "person",
            LabelKind::Place => "place",
            LabelKind::Event => "event",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "person" | "people" | "who" => LabelKind::Person,
            "place" | "where" | "location" | "loc" => LabelKind::Place,
            "event" | "when" => LabelKind::Event,
            _ => return None,
        })
    }
    pub const ALL: [LabelKind; 3] = [LabelKind::Person, LabelKind::Place, LabelKind::Event];
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Label {
    pub id: i64,
    pub kind: LabelKind,
    pub name: String,
    pub parent_id: Option<i64>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub start_at: Option<i64>,
    pub end_at: Option<i64>,
    pub notes: Option<String>,
    /// People only: "1950", "1950-03" or "1950-03-21".
    pub birth_date: Option<String>,
    /// Number of active files carrying this label (directly).
    pub count: i64,
    /// Cover thumbnail (first labelled file's thumb), if any.
    pub cover: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stats {
    pub total_files: i64,
    pub total_size: i64,
    pub by_kind: Vec<KindStat>,
    pub trashed_files: i64,
    pub trashed_size: i64,
    pub with_date: i64,
    pub with_gps: i64,
    pub labelled: i64,
    pub media_files: i64,
    /// Media files already processed by "Compress" (whether or not they shrank).
    pub compressed: i64,
    pub saved_bytes: i64,
    pub labels: Vec<(String, i64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KindStat {
    pub kind: String,
    pub count: i64,
    pub size: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FileUpdate {
    pub notes: Option<String>,
    /// Override the capture date (unix seconds, naive local time), exact.
    pub taken_at: Option<i64>,
    /// Override the capture date as text, possibly partial: "1985",
    /// "1985-06", "1985-06-12", "1985-06-12 14:30", "1980s".
    pub date: Option<String>,
    /// camera | phone | whatsapp | scanner | screenshot | edited | download | unknown
    pub origin: Option<String>,
    /// Mark as done (or not) in Review.
    pub reviewed: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HistoryEntry {
    pub id: i64,
    pub at: i64,
    pub action: String,
    pub root: Option<String>,
    /// JSON
    pub details: Option<String>,
}

pub const ORIGINS: [&str; 8] = [
    "camera",
    "phone",
    "whatsapp",
    "scanner",
    "screenshot",
    "edited",
    "download",
    "unknown",
];
