//! Classify files by extension / name.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Image,
    Raw,
    Video,
    Audio,
    Design,
    Document,
    Archive,
    System,
    Other,
}

impl Kind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Kind::Image => "image",
            Kind::Raw => "raw",
            Kind::Video => "video",
            Kind::Audio => "audio",
            Kind::Design => "design",
            Kind::Document => "document",
            Kind::Archive => "archive",
            Kind::System => "system",
            Kind::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Some(match s.to_ascii_lowercase().as_str() {
            "image" | "photo" | "img" | "picture" => Kind::Image,
            "raw" => Kind::Raw,
            "video" | "movie" => Kind::Video,
            "audio" | "music" => Kind::Audio,
            "design" | "vector" => Kind::Design,
            "document" | "doc" => Kind::Document,
            "archive" | "zip" => Kind::Archive,
            "system" => Kind::System,
            "other" => Kind::Other,
            _ => return None,
        })
    }

    /// Is this something we display as a picture/video in the library?
    pub fn is_media(&self) -> bool {
        matches!(self, Kind::Image | Kind::Raw | Kind::Video)
    }
}

pub const IMAGE_EXT: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "gif", "bmp", "tif", "tiff", "webp", "heic", "heif",
    "avif",
];
pub const RAW_EXT: &[&str] = &[
    "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "orf", "rw2", "raf", "dng", "pef",
    "srw", "x3f", "3fr", "kdc", "mrw",
];
pub const VIDEO_EXT: &[&str] = &[
    "mp4", "m4v", "mov", "avi", "mkv", "wmv", "mpg", "mpeg", "3gp", "3g2", "mts", "m2ts", "ts",
    "vob", "flv", "webm", "asf", "dv", "mod", "tod",
];
pub const AUDIO_EXT: &[&str] = &[
    "mp3", "wav", "m4a", "aac", "ogg", "flac", "wma", "amr", "opus", "mid", "midi",
];
pub const DESIGN_EXT: &[&str] = &[
    "psd", "psb", "ai", "eps", "cdr", "indd", "idml", "xcf", "sketch", "fig", "svg", "fla", "swf",
    "abr", "pat", "atn", "grd", "asl", "csh", "aco", "ase", "ttf", "otf", "fon", "pfb", "pfm",
    "cpt", "pdd", "afdesign", "afphoto", "kra", "cdt", "cmx",
];
pub const DOCUMENT_EXT: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "pps", "ppsx", "odt", "ods", "odp", "txt",
    "rtf", "csv", "html", "htm", "xml", "md", "pub",
];
pub const ARCHIVE_EXT: &[&str] = &[
    "zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "xz", "iso", "cab",
];
pub const SYSTEM_EXT: &[&str] = &[
    "db", "ini", "tmp", "temp", "bak", "lnk", "url", "dll", "exe", "msi", "sys", "log", "dat",
    "cache", "ds_store", "thm", "ctg", "lrv", "aae", "xmp", "picasa",
];

const SYSTEM_NAMES: &[&str] = &[
    "thumbs.db",
    "desktop.ini",
    ".ds_store",
    "picasa.ini",
    ".picasa.ini",
    "ehthumbs.db",
    "zbthumbnail.info",
];

pub fn extension_of(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext.to_ascii_lowercase(),
        _ => String::new(),
    }
}

pub fn classify(file_name: &str) -> Kind {
    let lower = file_name.to_ascii_lowercase();
    if SYSTEM_NAMES.contains(&lower.as_str()) || lower.starts_with("._") || lower.starts_with("~$")
    {
        return Kind::System;
    }
    let ext = extension_of(&lower);
    let e = ext.as_str();
    if IMAGE_EXT.contains(&e) {
        Kind::Image
    } else if RAW_EXT.contains(&e) {
        Kind::Raw
    } else if VIDEO_EXT.contains(&e) {
        Kind::Video
    } else if AUDIO_EXT.contains(&e) {
        Kind::Audio
    } else if DESIGN_EXT.contains(&e) {
        Kind::Design
    } else if DOCUMENT_EXT.contains(&e) {
        Kind::Document
    } else if ARCHIVE_EXT.contains(&e) {
        Kind::Archive
    } else if SYSTEM_EXT.contains(&e) {
        Kind::System
    } else {
        Kind::Other
    }
}

/// Google Takeout writes metadata next to each media file as JSON. These are
/// consumed by the scanner but are not catalogued as files of their own.
pub fn is_takeout_sidecar(file_name: &str) -> bool {
    let l = file_name.to_ascii_lowercase();
    l.ends_with(".json")
        && (l.contains(".supplemental-metadata")
            || l.contains(".supplemental-")
            || has_media_ext_before_json(&l)
            || l == "metadata.json"
            || l == "print-subscriptions.json"
            || l == "shared_album_comments.json"
            || l == "user-generated-memory-titles.json")
}

fn has_media_ext_before_json(l: &str) -> bool {
    let stem = &l[..l.len() - 5];
    let stem = stem.trim_end_matches(|c: char| c == ')' || c.is_ascii_digit() || c == '(');
    let ext = extension_of(stem);
    IMAGE_EXT.contains(&ext.as_str())
        || VIDEO_EXT.contains(&ext.as_str())
        || RAW_EXT.contains(&ext.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classifies() {
        assert_eq!(classify("IMG_0001.JPG"), Kind::Image);
        assert_eq!(classify("logo final.PSD"), Kind::Design);
        assert_eq!(classify("Thumbs.db"), Kind::System);
        assert_eq!(classify("._IMG_1.jpg"), Kind::System);
        assert_eq!(classify("video.MOV"), Kind::Video);
        assert_eq!(classify("DSC_1.NEF"), Kind::Raw);
        assert_eq!(classify("README"), Kind::Other);
        assert!(is_takeout_sidecar("IMG_1.jpg.json"));
        assert!(is_takeout_sidecar("IMG_1.jpg.supplemental-metadata.json"));
        assert!(is_takeout_sidecar("IMG_1.jpg(1).json"));
        assert!(!is_takeout_sidecar("settings.json"));
    }
}
