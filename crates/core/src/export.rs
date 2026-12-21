//! Build the compact, organised copy of the library.
//!
//! Photos are re-encoded as JPEG (EXIF + colour profile preserved, optional
//! downscale), videos re-encoded with H.265 via ffmpeg. Whenever the result
//! would not be meaningfully smaller the original is copied instead, so the
//! export never loses quality for nothing. Files are laid out by a template
//! like `{year}/{year}-{month} {event}/{name}` and an XMP sidecar with all
//! labels is written next to each one. The export is resumable.

use crate::db::Catalog;
use crate::job::{CancelFlag, Progress, ProgressFn};
use crate::thumbs::has_ffmpeg;
use anyhow::{anyhow, Context, Result};
use image::{imageops::FilterType, DynamicImage, GenericImageView};
use img_parts::{ImageEXIF, ImageICC};
use rayon::prelude::*;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportOptions {
    pub dest: String,
    /// Which files: any search query. Default: all photos & videos.
    pub query: String,
    /// Tokens: {year} {month} {day} {event} {place} {people} {folder} {name} {stem} {ext}
    pub layout: String,
    pub jpeg_quality: u8,
    /// Longest edge in pixels; 0 keeps the original size.
    pub max_dimension: u32,
    pub compress_videos: bool,
    /// x265 CRF: 23 = very good, 26 = good (default), 28 = small.
    pub video_crf: u8,
    /// Short side limit for videos (1080 = Full HD); 0 keeps resolution.
    pub video_max_short_side: u32,
    pub write_xmp: bool,
    /// Keep only one copy of exact duplicates.
    pub skip_duplicates: bool,
    /// Use the file-modified time for folder layout when nothing better is known.
    /// Off by default: copies/uploads often reset it, so such files go to "Undated".
    pub trust_file_dates: bool,
    /// Re-export even if already exported.
    pub overwrite: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions {
            dest: String::new(),
            query: "type:media".into(),
            layout: "{year}/{year}-{month} {event}/{name}".into(),
            jpeg_quality: 82,
            max_dimension: 3840,
            compress_videos: true,
            video_crf: 26,
            video_max_short_side: 1080,
            write_xmp: true,
            skip_duplicates: true,
            trust_file_dates: false,
            overwrite: false,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct ExportReport {
    pub files: u64,
    pub compressed: u64,
    pub copied: u64,
    pub skipped: u64,
    pub errors: Vec<String>,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub cancelled: bool,
}

struct Job {
    id: i64,
    src: PathBuf,
    dst: PathBuf,
    kind: String,
    ext: String,
    taken_at: Option<i64>,
}

/// Bytes written and the actual output path (the extension may differ from the plan).
enum Outcome {
    Compressed(u64, PathBuf),
    Copied(u64, PathBuf),
}

fn sanitize(s: &str) -> String {
    let cleaned: String = s.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { ' ' } else { c }).collect();
    let mut out = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    while out.ends_with('.') || out.ends_with(' ') {
        out.pop();
    }
    out.chars().take(120).collect()
}

pub fn render_layout(layout: &str, vars: &HashMap<&str, String>) -> PathBuf {
    let mut p = PathBuf::new();
    for seg in layout.split('/') {
        let mut s = seg.to_string();
        for (k, v) in vars {
            s = s.replace(&format!("{{{k}}}"), &sanitize(v));
        }
        let s = sanitize(s.trim_matches(|c: char| c == '-' || c == ' ' || c == '_'));
        if !s.is_empty() {
            p.push(s);
        }
    }
    p
}

impl Catalog {
    fn export_vars(&self, id: i64, trust_file_dates: bool) -> Result<(HashMap<&'static str, String>, Option<i64>)> {
        let d = self.file(id)?;
        let mut v: HashMap<&'static str, String> = HashMap::new();
        let usable = d.summary.taken_at.filter(|_| trust_file_dates || d.taken_src.as_deref() != Some("mtime"));
        if let Some(dt) = usable.and_then(|t| chrono::DateTime::from_timestamp(t, 0)) {
            v.insert("year", dt.format("%Y").to_string());
            v.insert("month", dt.format("%m").to_string());
            v.insert("day", dt.format("%d").to_string());
        } else {
            v.insert("year", "Undated".into());
            v.insert("month", String::new());
            v.insert("day", String::new());
        }
        let pick = |k: crate::LabelKind| d.labels.iter().filter(|l| l.kind == k).map(|l| l.name.clone()).collect::<Vec<_>>();
        v.insert("event", pick(crate::LabelKind::Event).first().cloned().unwrap_or_default());
        v.insert("place", pick(crate::LabelKind::Place).first().cloned().unwrap_or_default());
        v.insert("people", pick(crate::LabelKind::Person).into_iter().take(3).collect::<Vec<_>>().join(", "));
        let rel = Path::new(&d.summary.rel_path);
        v.insert("folder", rel.parent().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
        let stem = rel.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        v.insert("stem", stem);
        v.insert("ext", d.ext.clone());
        v.insert("name", d.summary.file_name.clone());
        Ok((v, d.summary.taken_at))
    }

    pub fn export(&self, opts: &ExportOptions, cancel: &CancelFlag, progress: ProgressFn) -> Result<ExportReport> {
        let dest = PathBuf::from(&opts.dest);
        anyhow::ensure!(!opts.dest.trim().is_empty(), "choose a destination folder");
        std::fs::create_dir_all(&dest).with_context(|| format!("creating {}", dest.display()))?;
        let dest = std::fs::canonicalize(&dest)?;
        for r in self.roots()? {
            anyhow::ensure!(!dest.starts_with(&r.path), "the export folder must not be inside a scanned folder ({})", r.path);
        }
        let mut rep = ExportReport::default();
        let ids = self.search_ids(&opts.query)?;
        let mut seen_hash: HashSet<String> = HashSet::new();
        let mut used: HashSet<PathBuf> = HashSet::new();
        let mut jobs = vec![];
        let mut index_rows = vec![];
        for id in &ids {
            let (root, rel, kind, ext, hash, export_path, size): (String, String, String, String, Option<String>, Option<String>, i64) = self.conn.query_row(
                "SELECT r.path, f.rel_path, f.kind, f.ext, f.hash, f.export_path, f.size FROM files f JOIN roots r ON r.id=f.root_id WHERE f.id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
            )?;
            if !matches!(kind.as_str(), "image" | "raw" | "video") || size == 0 {
                continue;
            }
            if opts.skip_duplicates {
                if let Some(h) = &hash {
                    if !seen_hash.insert(h.clone()) {
                        rep.skipped += 1;
                        continue;
                    }
                }
            }
            let (vars, taken_at) = self.export_vars(*id, opts.trust_file_dates)?;
            // Undated files keep their original folder name, which is usually the best clue.
            let layout = if vars["year"] == "Undated" { "Undated/{folder}/{name}" } else { opts.layout.as_str() };
            let mut rel_out = render_layout(layout, &vars);
            // output extension
            let will_jpeg = kind == "image" && matches!(ext.as_str(), "jpg" | "jpeg" | "jpe" | "jfif" | "png" | "bmp" | "tif" | "tiff" | "webp");
            let will_video = kind == "video" && opts.compress_videos && has_ffmpeg();
            if will_jpeg {
                rel_out.set_extension("jpg");
            } else if will_video {
                rel_out.set_extension("mp4");
            }
            // collision handling
            let mut candidate = rel_out.clone();
            let mut n = 2;
            while used.contains(&candidate) || (export_path.as_deref() != Some(candidate.to_string_lossy().as_ref()) && dest.join(&candidate).exists() && !opts.overwrite && export_path.is_none()) {
                let stem = rel_out.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                let e = rel_out.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
                candidate = rel_out.with_file_name(format!("{stem} ({n}){e}"));
                n += 1;
            }
            used.insert(candidate.clone());
            index_rows.push((candidate.clone(), *id));
            let already = export_path.as_ref().map(|p| dest.join(p).exists()).unwrap_or(false);
            if already && !opts.overwrite {
                rep.skipped += 1;
                continue;
            }
            jobs.push(Job { id: *id, src: Path::new(&root).join(&rel), dst: candidate, kind, ext, taken_at });
        }

        let total = jobs.len() as u64;
        let mut done = 0u64;
        let (videos, stills): (Vec<Job>, Vec<Job>) = jobs.into_iter().partition(|j| j.kind == "video");
        let mut stills = stills.into_iter();
        loop {
            let batch: Vec<Job> = stills.by_ref().take(64).collect();
            if batch.is_empty() {
                break;
            }
            if cancel.is_cancelled() {
                rep.cancelled = true;
                break;
            }
            let results: Vec<(i64, PathBuf, u64, Result<Outcome>)> = batch
                .par_iter()
                .map(|j| {
                    let size_in = std::fs::metadata(&j.src).map(|m| m.len()).unwrap_or(0);
                    (j.id, j.dst.clone(), size_in, export_still(j, &dest, opts))
                })
                .collect();
            for (id, dst, size_in, r) in results {
                self.record(&mut rep, id, &dst, size_in, r, &dest, opts)?;
            }
            done += batch.len() as u64;
            progress(Progress { job: "export".into(), phase: "photos".into(), done, total, current: batch.last().map(|j| j.dst.to_string_lossy().to_string()), message: None });
        }
        for j in videos {
            if cancel.is_cancelled() {
                rep.cancelled = true;
                break;
            }
            progress(Progress { job: "export".into(), phase: "videos".into(), done, total, current: Some(j.dst.to_string_lossy().to_string()), message: None });
            let size_in = std::fs::metadata(&j.src).map(|m| m.len()).unwrap_or(0);
            let r = export_video(&j, &dest, opts);
            self.record(&mut rep, j.id, &j.dst, size_in, r, &dest, opts)?;
            done += 1;
        }
        // a portable index next to the files
        self.write_index(&dest, &index_rows)?;
        progress(Progress { job: "export".into(), phase: "done".into(), done, total, current: None, message: None });
        Ok(rep)
    }

    #[allow(clippy::too_many_arguments)]
    fn record(&self, rep: &mut ExportReport, id: i64, dst: &Path, size_in: u64, r: Result<Outcome>, dest: &Path, opts: &ExportOptions) -> Result<()> {
        match r {
            Ok(o) => {
                let (out, path) = match o {
                    Outcome::Compressed(n, p) => {
                        rep.compressed += 1;
                        (n, p)
                    }
                    Outcome::Copied(n, p) => {
                        rep.copied += 1;
                        (n, p)
                    }
                };
                rep.files += 1;
                rep.bytes_in += size_in;
                rep.bytes_out += out;
                let rel = path.strip_prefix(dest).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                self.conn.execute("UPDATE files SET export_path=?1 WHERE id=?2", params![rel, id])?;
                if opts.write_xmp {
                    let xmp = self.xmp_for(id)?;
                    let mut p = path.into_os_string();
                    p.push(".xmp");
                    std::fs::write(p, xmp)?;
                }
            }
            Err(e) => rep.errors.push(format!("{}: {e:#}", dst.display())),
        }
        Ok(())
    }

    /// Re-write XMP sidecars of already exported files (after more labelling).
    pub fn refresh_xmp(&self, dest: &Path) -> Result<usize> {
        let mut st = self.conn.prepare("SELECT id, export_path FROM files WHERE export_path IS NOT NULL AND status='active'")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        let mut n = 0;
        for (id, rel) in rows {
            let p = dest.join(&rel);
            if p.exists() {
                std::fs::write(format!("{}.xmp", p.display()), self.xmp_for(id)?)?;
                n += 1;
            }
        }
        Ok(n)
    }

    fn write_index(&self, dest: &Path, rows: &[(PathBuf, i64)]) -> Result<()> {
        let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        let mut out = String::from("path,taken_at,people,places,events,tags,rating,favorite,notes,original\n");
        for (p, id) in rows {
            let d = self.file(*id)?;
            let names = |k: crate::LabelKind| d.labels.iter().filter(|l| l.kind == k).map(|l| l.name.as_str()).collect::<Vec<_>>().join("; ");
            let date = d.summary.taken_at.and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default();
            out.push_str(&format!(
                "{},{},{},{},{},{},{},{},{},{}\n",
                q(&p.to_string_lossy()), date, q(&names(crate::LabelKind::Person)), q(&names(crate::LabelKind::Place)),
                q(&names(crate::LabelKind::Event)), q(&names(crate::LabelKind::Tag)), d.summary.rating, d.summary.favorite as u8,
                q(d.notes.as_deref().unwrap_or("")), q(&d.summary.rel_path)
            ));
        }
        std::fs::write(dest.join("organizer-index.csv"), out)?;
        Ok(())
    }
}

fn set_time(p: &Path, t: Option<i64>) {
    if let Some(t) = t.filter(|t| *t > 0) {
        if let Ok(f) = std::fs::File::options().write(true).open(p) {
            let _ = f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(t as u64));
        }
    }
}

fn copy_original(j: &Job, out: &Path) -> Result<Outcome> {
    // When copying, keep the original extension.
    let out = out.with_extension(j.ext.as_str());
    let n = std::fs::copy(&j.src, &out)?;
    set_time(&out, j.taken_at);
    Ok(Outcome::Copied(n, out))
}

fn export_still(j: &Job, dest: &Path, o: &ExportOptions) -> Result<Outcome> {
    let out = dest.join(&j.dst);
    if let Some(p) = out.parent() {
        std::fs::create_dir_all(p)?;
    }
    let jpegable = j.kind == "image" && matches!(j.ext.as_str(), "jpg" | "jpeg" | "jpe" | "jfif" | "png" | "bmp" | "tif" | "tiff" | "webp");
    if !jpegable {
        return copy_original(j, &out);
    }
    let bytes = std::fs::read(&j.src)?;
    let img = match image::load_from_memory(&bytes) {
        Ok(i) => i,
        Err(_) => return copy_original(j, &out),
    };
    if has_real_alpha(&img) {
        return copy_original(j, &out);
    }
    let img = if o.max_dimension > 0 && img.width().max(img.height()) > o.max_dimension {
        img.resize(o.max_dimension, o.max_dimension, FilterType::Lanczos3)
    } else {
        img
    };
    let mut enc = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut enc, o.jpeg_quality.clamp(40, 100)).encode_image(&img.to_rgb8())?;
    // carry EXIF + ICC across
    let (exif, icc) = read_meta_segments(&bytes, &j.ext);
    let mut jpeg = img_parts::jpeg::Jpeg::from_bytes(enc.into()).map_err(|e| anyhow!("jpeg: {e}"))?;
    if exif.is_some() {
        jpeg.set_exif(exif);
    }
    if icc.is_some() {
        jpeg.set_icc_profile(icc);
    }
    let mut data = Vec::new();
    jpeg.encoder().write_to(&mut data)?;
    // not worth it? keep the original bytes (only possible if it was a JPEG already)
    let is_jpeg = matches!(j.ext.as_str(), "jpg" | "jpeg" | "jpe" | "jfif");
    if is_jpeg && data.len() as f64 > bytes.len() as f64 * 0.9 {
        std::fs::write(&out, &bytes)?;
        set_time(&out, j.taken_at);
        return Ok(Outcome::Copied(bytes.len() as u64, out));
    }
    std::fs::write(&out, &data)?;
    set_time(&out, j.taken_at);
    Ok(Outcome::Compressed(data.len() as u64, out))
}

fn read_meta_segments(bytes: &[u8], ext: &str) -> (Option<img_parts::Bytes>, Option<img_parts::Bytes>) {
    let b = img_parts::Bytes::copy_from_slice(bytes);
    match ext {
        "jpg" | "jpeg" | "jpe" | "jfif" => match img_parts::jpeg::Jpeg::from_bytes(b) {
            Ok(j) => (j.exif(), j.icc_profile()),
            Err(_) => (None, None),
        },
        "png" => match img_parts::png::Png::from_bytes(b) {
            Ok(p) => (p.exif(), p.icc_profile()),
            Err(_) => (None, None),
        },
        "webp" => match img_parts::webp::WebP::from_bytes(b) {
            Ok(w) => (w.exif(), w.icc_profile()),
            Err(_) => (None, None),
        },
        _ => (None, None),
    }
}

fn has_real_alpha(img: &DynamicImage) -> bool {
    if !img.color().has_alpha() {
        return false;
    }
    let (w, h) = img.dimensions();
    let step = ((w as u64 * h as u64) / 20000).max(1) as usize;
    img.to_rgba8().pixels().step_by(step).any(|p| p[3] < 250)
}

fn export_video(j: &Job, dest: &Path, o: &ExportOptions) -> Result<Outcome> {
    let out = dest.join(&j.dst);
    if let Some(p) = out.parent() {
        std::fs::create_dir_all(p)?;
    }
    if !(o.compress_videos && has_ffmpeg()) {
        return copy_original(j, &out);
    }
    let tmp = out.with_extension("partial.mp4");
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y", "-i"]).arg(&j.src);
    cmd.args(["-map", "0:v:0", "-map", "0:a?", "-map_metadata", "0"]);
    if o.video_max_short_side > 0 {
        let s = o.video_max_short_side;
        cmd.args(["-vf", &format!("scale=w='if(gt(iw\\,ih)\\,-2\\,min({s}\\,iw))':h='if(gt(iw\\,ih)\\,min({s}\\,ih)\\,-2)'")]);
    }
    cmd.args(["-c:v", "libx265", "-crf", &o.video_crf.to_string(), "-preset", "medium", "-tag:v", "hvc1", "-pix_fmt", "yuv420p"]);
    cmd.args(["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart+use_metadata_tags"]);
    cmd.arg(&tmp);
    let res = cmd.output()?;
    let in_size = std::fs::metadata(&j.src)?.len();
    if !res.status.success() {
        let _ = std::fs::remove_file(&tmp);
        // fall back to a straight copy so nothing is lost
        return copy_original(j, &out);
    }
    let out_size = std::fs::metadata(&tmp)?.len();
    if out_size as f64 > in_size as f64 * 0.9 {
        let _ = std::fs::remove_file(&tmp);
        return copy_original(j, &out);
    }
    std::fs::rename(&tmp, &out)?;
    set_time(&out, j.taken_at);
    Ok(Outcome::Compressed(out_size, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layout() {
        let mut v = HashMap::new();
        v.insert("year", "2008".to_string());
        v.insert("month", "12".to_string());
        v.insert("event", "".to_string());
        v.insert("name", "IMG_1.jpg".to_string());
        assert_eq!(render_layout("{year}/{year}-{month} {event}/{name}", &v), PathBuf::from("2008/2008-12/IMG_1.jpg"));
        v.insert("event", "Natal: família".to_string());
        assert_eq!(render_layout("{year}/{year}-{month} {event}/{name}", &v), PathBuf::from("2008/2008-12 Natal família/IMG_1.jpg"));
    }
}
