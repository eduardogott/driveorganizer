//! In-place compression of the library (the extracted Takeout folder).
//!
//! The originals are safe on Google Drive, so the local copy is made smaller
//! where it stands:
//!
//! * photos (JPEG/PNG/BMP/TIFF/WebP) are re-encoded as JPEG, optionally
//!   downscaled; EXIF (date, GPS, camera, orientation) and the colour profile
//!   are kept;
//! * videos are re-encoded as H.265 MP4 with ffmpeg;
//! * a file is only replaced if the result is meaningfully smaller,
//!   otherwise it stays exactly as it was;
//! * every file is processed at most once (no repeated quality loss);
//! * the replaced original is moved to `.organizer-originals/` (same path)
//!   until you choose to delete those, or deleted right away if you prefer;
//! * labels and notes follow the file even when its extension
//!   changes (photo.png → photo.jpg, clip.avi → clip.mp4);
//! * the file keeps its original modification time.

use crate::db::{now, Catalog};
use crate::job::{CancelFlag, Progress, ProgressFn};
use crate::scan::{ORIGINALS_DIR, TMP_MARK};
use crate::thumbs::{has_ffmpeg, tool};
use anyhow::{anyhow, bail, Context, Result};
use image::{imageops::FilterType, DynamicImage, GenericImageView};
use img_parts::{ImageEXIF, ImageICC};
use rayon::prelude::*;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CompressOptions {
    /// Which files: any search query (default: all photos & videos).
    pub query: String,
    pub jpeg_quality: u8,
    /// Longest edge in pixels; 0 keeps the original size.
    pub max_dimension: u32,
    pub compress_photos: bool,
    pub compress_videos: bool,
    /// x265 CRF: 23 = very good, 26 = good, 28 = small.
    pub video_crf: u8,
    /// Short side limit for videos (1080 = Full HD); 0 keeps resolution.
    pub video_max_short_side: u32,
    /// Replace only if the new file is at most this % of the original.
    pub max_ratio_percent: u8,
    /// Move replaced originals to `.organizer-originals` instead of deleting them.
    pub keep_originals: bool,
}

impl Default for CompressOptions {
    fn default() -> Self {
        CompressOptions {
            query: "type:media".into(),
            jpeg_quality: 82,
            max_dimension: 3840,
            compress_photos: true,
            compress_videos: true,
            video_crf: 26,
            video_max_short_side: 1080,
            max_ratio_percent: 85,
            keep_originals: true,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct CompressReport {
    pub processed: u64,
    pub replaced: u64,
    pub kept: u64,
    pub skipped: u64,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub errors: Vec<String>,
    pub cancelled: bool,
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct OriginalsInfo {
    pub files: u64,
    pub bytes: u64,
}

struct Job {
    id: i64,
    root: PathBuf,
    rel: String,
    kind: String,
    ext: String,
    size: i64,
    mtime: i64,
}

/// What happened to one file.
enum Done {
    /// Replaced: new relative path, new size, new hash.
    Replaced {
        rel: String,
        size: i64,
        hash: String,
        sha256: String,
        params: String,
    },
    /// Not worth it (or not compressible): left untouched.
    Kept,
}

const JPEGABLE: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "bmp", "tif", "tiff", "webp",
];

fn tmp_path(src: &Path, ext: &str) -> PathBuf {
    let name = src
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    src.with_file_name(format!(".{name}{TMP_MARK}.{ext}"))
}

fn set_mtime(p: &Path, t: i64) {
    if t > 0 {
        if let Ok(f) = std::fs::File::options().write(true).open(p) {
            let _ =
                f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(t as u64));
        }
    }
}

fn rel_of(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Swap `tmp` in for `src`. The final name gets `new_ext`; if that name is
/// taken by another file, " (2)" etc. is appended.
fn install(
    root: &Path,
    src: &Path,
    tmp: &Path,
    new_ext: &str,
    keep_originals: bool,
    mtime: i64,
) -> Result<PathBuf> {
    let same_ext = src
        .extension()
        .map(|e| e.to_string_lossy().eq_ignore_ascii_case(new_ext))
        .unwrap_or(false);
    let mut fin = if same_ext {
        src.to_path_buf()
    } else {
        src.with_extension(new_ext)
    };
    if !same_ext {
        let stem = src
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut n = 2;
        while fin.exists() {
            fin = src.with_file_name(format!("{stem} ({n}).{new_ext}"));
            n += 1;
        }
    }
    // 1. move (or delete) the original
    if keep_originals {
        let dst = root
            .join(ORIGINALS_DIR)
            .join(src.strip_prefix(root).unwrap_or(src));
        if let Some(p) = dst.parent() {
            std::fs::create_dir_all(p)?;
        }
        if dst.exists() {
            std::fs::remove_file(&dst)?;
        }
        std::fs::rename(src, &dst)
            .with_context(|| format!("moving original to {}", dst.display()))?;
    } else {
        std::fs::remove_file(src)?;
    }
    // 2. put the new file in place
    std::fs::rename(tmp, &fin)?;
    set_mtime(&fin, mtime);
    Ok(fin)
}

/// What was done to a file, kept in the catalog for the record.
fn photo_params(o: &CompressOptions) -> String {
    let size = if o.max_dimension > 0 {
        format!(", max {} px", o.max_dimension)
    } else {
        String::new()
    };
    format!(
        "JPEG quality {}{size}, EXIF and colour profile kept (Drive Organizer {})",
        o.jpeg_quality,
        env!("CARGO_PKG_VERSION")
    )
}
fn video_params(o: &CompressOptions) -> String {
    let size = if o.video_max_short_side > 0 {
        format!(", max {}p", o.video_max_short_side)
    } else {
        String::new()
    };
    format!(
        "H.265 (x265 CRF {}, preset medium){size}, AAC 128k (Drive Organizer {})",
        o.video_crf,
        env!("CARGO_PKG_VERSION")
    )
}

fn compress_photo(j: &Job, o: &CompressOptions) -> Result<Done> {
    let src = j.root.join(&j.rel);
    if !o.compress_photos || j.kind != "image" || !JPEGABLE.contains(&j.ext.as_str()) {
        return Ok(Done::Kept);
    }
    let bytes = std::fs::read(&src)?;
    let Ok(img) = image::load_from_memory(&bytes) else {
        return Ok(Done::Kept);
    };
    if has_real_alpha(&img) {
        return Ok(Done::Kept); // logos/graphics with transparency: JPEG would ruin them
    }
    let img = if o.max_dimension > 0 && img.width().max(img.height()) > o.max_dimension {
        img.resize(o.max_dimension, o.max_dimension, FilterType::Lanczos3)
    } else {
        img
    };
    let mut enc = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut enc, o.jpeg_quality.clamp(40, 100))
        .encode_image(&img.to_rgb8())?;
    let (exif, icc) = read_meta_segments(&bytes, &j.ext);
    let mut jpeg =
        img_parts::jpeg::Jpeg::from_bytes(enc.into()).map_err(|e| anyhow!("jpeg: {e}"))?;
    if exif.is_some() {
        jpeg.set_exif(exif);
    }
    if icc.is_some() {
        jpeg.set_icc_profile(icc);
    }
    let mut data = Vec::new();
    jpeg.encoder().write_to(&mut data)?;
    if data.len() as f64 > bytes.len() as f64 * o.max_ratio_percent as f64 / 100.0 {
        return Ok(Done::Kept);
    }
    // sanity check: the new file must decode
    image::load_from_memory(&data).context("compressed photo does not decode")?;
    let tmp = tmp_path(&src, "jpg");
    std::fs::write(&tmp, &data)?;
    let h = crate::hashing::hash_bytes(&data);
    match install(&j.root, &src, &tmp, "jpg", o.keep_originals, j.mtime) {
        Ok(fin) => Ok(Done::Replaced {
            rel: rel_of(&j.root, &fin),
            size: data.len() as i64,
            hash: h.blake3,
            sha256: h.sha256,
            params: photo_params(o),
        }),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn probe_duration(p: &Path) -> Option<f64> {
    let out = tool("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(p)
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

fn compress_video(j: &Job, o: &CompressOptions) -> Result<Done> {
    let src = j.root.join(&j.rel);
    if !o.compress_videos {
        return Ok(Done::Kept);
    }
    if !has_ffmpeg() {
        bail!("ffmpeg not found");
    }
    let tmp = tmp_path(&src, "mp4");
    let mut cmd = tool("ffmpeg");
    cmd.args(["-v", "error", "-y", "-i"]).arg(&src);
    cmd.args(["-map", "0:v:0", "-map", "0:a?", "-map_metadata", "0"]);
    if o.video_max_short_side > 0 {
        let s = o.video_max_short_side;
        cmd.args(["-vf", &format!("scale=w='if(gt(iw\\,ih)\\,-2\\,min({s}\\,iw))':h='if(gt(iw\\,ih)\\,min({s}\\,ih)\\,-2)'")]);
    }
    cmd.args([
        "-c:v",
        "libx265",
        "-crf",
        &o.video_crf.to_string(),
        "-preset",
        "medium",
        "-tag:v",
        "hvc1",
        "-pix_fmt",
        "yuv420p",
    ]);
    cmd.args([
        "-c:a",
        "aac",
        "-b:a",
        "128k",
        "-movflags",
        "+faststart+use_metadata_tags",
    ]);
    cmd.arg(&tmp);
    let res = cmd.output()?;
    let cleanup = |e: anyhow::Error| -> Result<Done> {
        let _ = std::fs::remove_file(&tmp);
        Err(e)
    };
    if !res.status.success() {
        return cleanup(anyhow!(
            "ffmpeg: {}",
            String::from_utf8_lossy(&res.stderr)
                .lines()
                .last()
                .unwrap_or("failed")
        ));
    }
    let new_size = std::fs::metadata(&tmp)?.len() as i64;
    if new_size as f64 > j.size as f64 * o.max_ratio_percent as f64 / 100.0 {
        let _ = std::fs::remove_file(&tmp);
        return Ok(Done::Kept);
    }
    // sanity check: same length as the original (±1.5 s)
    if let (Some(a), Some(b)) = (probe_duration(&src), probe_duration(&tmp)) {
        if (a - b).abs() > 1.5 {
            return cleanup(anyhow!(
                "re-encoded video is {b:.1}s long, original {a:.1}s — kept the original"
            ));
        }
    }
    let h = crate::hashing::hash_file(&tmp)?;
    match install(&j.root, &src, &tmp, "mp4", o.keep_originals, j.mtime) {
        Ok(fin) => Ok(Done::Replaced {
            rel: rel_of(&j.root, &fin),
            size: new_size,
            hash: h.blake3,
            sha256: h.sha256,
            params: video_params(o),
        }),
        Err(e) => cleanup(e),
    }
}

impl Catalog {
    /// How many files to compress and how big they are right now.
    pub fn compress_preview(&self, query: &str) -> Result<(i64, i64)> {
        let ids = self.search_ids(&format!("{query} is:uncompressed"))?;
        let mut size = 0;
        for chunk in ids.chunks(500) {
            let list = chunk
                .iter()
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(",");
            size += self.conn.query_row(
                &format!("SELECT COALESCE(SUM(size),0) FROM files WHERE id IN ({list})"),
                [],
                |r| r.get::<_, i64>(0),
            )?;
        }
        Ok((ids.len() as i64, size))
    }

    pub fn compress(
        &self,
        o: &CompressOptions,
        cancel: &CancelFlag,
        progress: ProgressFn,
    ) -> Result<CompressReport> {
        let mut rep = CompressReport::default();
        let ids = self.search_ids(&format!("{} is:uncompressed", o.query))?;
        let mut jobs = vec![];
        for id in ids {
            let (root, rel, kind, ext, size, mtime): (String, String, String, String, i64, i64) = self.conn.query_row(
                "SELECT r.path, f.rel_path, f.kind, f.ext, f.size, f.mtime FROM files f JOIN roots r ON r.id=f.root_id WHERE f.id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )?;
            if size == 0 {
                continue;
            }
            // The file must still be the one we catalogued.
            let p = Path::new(&root).join(&rel);
            match std::fs::metadata(&p) {
                Ok(m) if m.len() as i64 == size => {}
                _ => {
                    rep.skipped += 1;
                    continue;
                }
            }
            jobs.push(Job {
                id,
                root: PathBuf::from(root),
                rel,
                kind,
                ext,
                size,
                mtime,
            });
        }
        let total = jobs.len() as u64;
        let mut done = 0u64;
        let (videos, stills): (Vec<Job>, Vec<Job>) =
            jobs.into_iter().partition(|j| j.kind == "video");
        let mut stills = stills.into_iter();
        loop {
            let batch: Vec<Job> = stills.by_ref().take(48).collect();
            if batch.is_empty() {
                break;
            }
            if cancel.is_cancelled() {
                rep.cancelled = true;
                break;
            }
            let results: Vec<Result<Done>> =
                batch.par_iter().map(|j| compress_photo(j, o)).collect();
            for (j, r) in batch.iter().zip(results) {
                self.record_compression(&mut rep, j, r)?;
            }
            done += batch.len() as u64;
            progress(Progress {
                job: "compress".into(),
                phase: "photos".into(),
                done,
                total,
                current: batch.last().map(|j| j.rel.clone()),
                message: None,
            });
        }
        for j in videos {
            if cancel.is_cancelled() {
                rep.cancelled = true;
                break;
            }
            progress(Progress {
                job: "compress".into(),
                phase: "videos".into(),
                done,
                total,
                current: Some(j.rel.clone()),
                message: None,
            });
            let r = compress_video(&j, o);
            self.record_compression(&mut rep, &j, r)?;
            done += 1;
        }
        progress(Progress {
            job: "compress".into(),
            phase: "done".into(),
            done,
            total,
            current: None,
            message: None,
        });
        self.log(
            "compress",
            None,
            &serde_json::json!({
                "options": o, "photos": photo_params(o), "videos": video_params(o),
                "processed": rep.processed, "replaced": rep.replaced, "kept": rep.kept,
                "bytes_before": rep.bytes_before, "bytes_after": rep.bytes_after,
                "errors": rep.errors.len(), "cancelled": rep.cancelled
            }),
        )?;
        Ok(rep)
    }

    fn record_compression(&self, rep: &mut CompressReport, j: &Job, r: Result<Done>) -> Result<()> {
        match r {
            Ok(Done::Replaced {
                rel,
                size,
                hash,
                sha256,
                params: how,
            }) => {
                let name = rel.rsplit('/').next().unwrap_or(&rel).to_string();
                let ext = crate::kind::extension_of(&name);
                self.conn.execute(
                    "UPDATE files SET orig_name=COALESCE(orig_name, file_name), rel_path=?1, file_name=?2, ext=?3, size=?4,
                            orig_hash=COALESCE(orig_hash, hash), hash=?5, orig_sha256=COALESCE(orig_sha256, sha256), sha256=?6,
                            orig_size=COALESCE(orig_size, ?7), compressed_at=?8, compress_params=?9 WHERE id=?10",
                    params![rel, name, ext, size, hash, sha256, j.size, now(), how, j.id],
                )?;
                rep.processed += 1;
                rep.replaced += 1;
                rep.bytes_before += j.size as u64;
                rep.bytes_after += size as u64;
            }
            Ok(Done::Kept) => {
                self.conn.execute("UPDATE files SET orig_size=COALESCE(orig_size, size), compressed_at=?1 WHERE id=?2", params![now(), j.id])?;
                rep.processed += 1;
                rep.kept += 1;
                rep.bytes_before += j.size as u64;
                rep.bytes_after += j.size as u64;
            }
            Err(e) => rep.errors.push(format!("{}: {e:#}", j.rel)),
        }
        Ok(())
    }

    /// Size of the replaced originals still waiting in `.organizer-originals`.
    pub fn originals_info(&self) -> Result<OriginalsInfo> {
        let mut info = OriginalsInfo::default();
        for r in self.roots()? {
            let d = Path::new(&r.path).join(ORIGINALS_DIR);
            if d.exists() {
                for e in walkdir::WalkDir::new(&d).into_iter().flatten() {
                    if e.file_type().is_file() {
                        info.files += 1;
                        info.bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
                    }
                }
            }
        }
        Ok(info)
    }

    /// Delete `.organizer-originals` in every library folder.
    pub fn delete_originals(&self) -> Result<OriginalsInfo> {
        let info = self.originals_info()?;
        for r in self.roots()? {
            let d = Path::new(&r.path).join(ORIGINALS_DIR);
            if d.exists() {
                std::fs::remove_dir_all(&d).with_context(|| format!("deleting {}", d.display()))?;
            }
        }
        Ok(info)
    }
}

fn read_meta_segments(
    bytes: &[u8],
    ext: &str,
) -> (Option<img_parts::Bytes>, Option<img_parts::Bytes>) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::CancelFlag;

    fn noisy(w: u32, h: u32) -> image::RgbImage {
        image::RgbImage::from_fn(w, h, |x, y| {
            let v = ((x * 7 + y * 13) ^ (x * y)) as u8;
            image::Rgb([v, v.wrapping_mul(3), (x / 4) as u8])
        })
    }

    #[test]
    fn compresses_in_place_and_keeps_labels() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        std::fs::create_dir_all(lib.join("Fotos")).unwrap();
        // a high-quality "camera" JPEG and a PNG photo
        {
            let mut f = std::fs::File::create(lib.join("Fotos/cam.jpg")).unwrap();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut f, 100)
                .encode_image(&noisy(1200, 900))
                .unwrap();
        }
        noisy(800, 600).save(lib.join("Fotos/scan.png")).unwrap();

        let cat = Catalog::open_dir(&dir.path().join("data")).unwrap();
        let root = cat.add_root(&lib).unwrap();
        let none = |_p: crate::job::Progress| {};
        crate::scan::scan_root(&cat, root, &Default::default(), &CancelFlag::new(), &none).unwrap();
        let l = cat.ensure_label(crate::LabelKind::Person, "Vovó").unwrap();
        cat.assign_query("name:scan", l.id).unwrap();

        let dump = |cat: &Catalog| -> String {
            let mut st = cat
                .conn
                .prepare("SELECT rel_path, kind, size, status, error, compressed_at FROM files")
                .unwrap();
            let rows: Vec<String> = st
                .query_map([], |r| {
                    Ok(format!(
                        "{:?}",
                        (
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, Option<String>>(4)?,
                            r.get::<_, Option<i64>>(5)?
                        )
                    ))
                })
                .unwrap()
                .map(|x| x.unwrap())
                .collect();
            rows.join("\n")
        };
        assert_eq!(
            cat.search_ids("type:media is:uncompressed").unwrap().len(),
            2,
            "catalog:\n{}",
            dump(&cat)
        );
        let r = cat
            .compress(&CompressOptions::default(), &CancelFlag::new(), &none)
            .unwrap();
        assert_eq!(r.replaced, 2, "{r:?}\ncatalog:\n{}", dump(&cat));
        assert!(r.bytes_after < r.bytes_before);
        assert!(lib.join("Fotos/scan.jpg").exists() && !lib.join("Fotos/scan.png").exists());
        assert!(lib.join(ORIGINALS_DIR).join("Fotos/scan.png").exists());
        // the label followed the renamed file
        let found = cat.search("person:vovo", 0, 10).unwrap();
        assert_eq!(found.items[0].rel_path, "Fotos/scan.jpg");
        // provenance: original name / checksum, how it was compressed
        let d = cat.file(found.items[0].id).unwrap();
        assert_eq!(d.orig_name.as_deref(), Some("scan.png"));
        assert!(d
            .compress_params
            .as_deref()
            .unwrap()
            .starts_with("JPEG quality 82"));
        assert_eq!(
            d.sha256.as_deref().unwrap(),
            crate::hashing::hash_file(&lib.join("Fotos/scan.jpg"))
                .unwrap()
                .sha256
        );
        assert!(d.orig_sha256.is_some() && d.orig_sha256 != d.sha256);
        assert!(d.first_seen.is_some() && d.edited_at.is_some()); // labelled by hand above
        let acts: Vec<String> = cat
            .history(10)
            .unwrap()
            .into_iter()
            .map(|h| h.action)
            .collect();
        assert_eq!(acts, ["compress", "scan"]);
        // second run: nothing left to do; rescan: nothing changed
        assert_eq!(
            cat.compress(&CompressOptions::default(), &CancelFlag::new(), &none)
                .unwrap()
                .processed,
            0
        );
        let s = crate::scan::scan_root(&cat, root, &Default::default(), &CancelFlag::new(), &none)
            .unwrap();
        assert_eq!((s.new_or_changed, s.missing), (0, 0));
        // birth date + age search
        let vovo = cat
            .labels(Some(crate::model::LabelKind::Person))
            .unwrap()
            .into_iter()
            .find(|l| l.name == "Vovó")
            .unwrap();
        let taken = cat.search("person:vovo", 0, 1).unwrap().items[0]
            .taken_at
            .unwrap();
        let year: i64 = chrono::DateTime::from_timestamp(taken, 0)
            .unwrap()
            .format("%Y")
            .to_string()
            .parse()
            .unwrap();
        let patch = crate::labels::LabelPatch {
            birth_date: Some(format!("{}-1-1", year - 70)),
            ..Default::default()
        };
        cat.update_label(vovo.id, &patch).unwrap();
        assert_eq!(
            cat.label(vovo.id).unwrap().birth_date.as_deref(),
            Some(format!("{}-01-01", year - 70).as_str())
        );
        assert_eq!(cat.search("person:vovo age:70", 0, 10).unwrap().total, 1);
        assert_eq!(cat.search("age:60..80", 0, 10).unwrap().total, 1);
        assert_eq!(cat.search("person:vovo age:<70", 0, 10).unwrap().total, 0);
        assert!(cat
            .update_label(
                vovo.id,
                &crate::labels::LabelPatch {
                    birth_date: Some("soon".into()),
                    ..Default::default()
                }
            )
            .is_err());
        // library.sqlite
        std::fs::write(lib.join("library.json"), "{}").unwrap();
        cat.write_libraries().unwrap();
        assert!(!lib.join("library.json").exists());
        let l = rusqlite::Connection::open(lib.join("library.sqlite")).unwrap();
        let n: i64 = l
            .query_row("SELECT COUNT(*) FROM photos", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2);
        let (who, age): (String, i64) = l
            .query_row("SELECT person, age FROM people_in_photos", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((who.as_str(), age), ("Vovó", 70));
        let (name, sha, prec): (String, String, String) = l
            .query_row("SELECT original_name, original_sha256, date_precision FROM files WHERE path='Fotos/scan.jpg'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        assert_eq!(
            (name.as_str(), sha.len(), prec.as_str()),
            ("scan.png", 64, "unknown")
        ); // only the file time is known
        drop(l);
        let sum = std::fs::read_to_string(lib.join("library.sqlite.sha256")).unwrap();
        assert!(sum.starts_with(
            &crate::hashing::hash_file(&lib.join("library.sqlite"))
                .unwrap()
                .sha256
        ));
        assert_eq!(
            std::fs::read_dir(lib.join(crate::library::BACKUPS_DIR))
                .unwrap()
                .count(),
            1
        );
        // partial dates and review state
        let id = found.items[0].id;
        let upd = |u: crate::FileUpdate| cat.update_file(id, &u);
        upd(crate::FileUpdate {
            date: Some("1980s".into()),
            reviewed: Some(true),
            ..Default::default()
        })
        .unwrap();
        assert!(upd(crate::FileUpdate {
            date: Some("someday".into()),
            ..Default::default()
        })
        .is_err());
        assert_eq!(
            cat.search("is:approx is:reviewed year:1985", 0, 10)
                .unwrap()
                .total,
            1
        );
        assert_eq!(
            cat.file(id).unwrap().summary.date_prec.as_deref(),
            Some("decade")
        );
        upd(crate::FileUpdate {
            origin: Some("scanner".into()),
            reviewed: Some(false),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            cat.search("origin:scan is:unreviewed", 0, 10)
                .unwrap()
                .total,
            1
        );
        assert!(upd(crate::FileUpdate {
            origin: Some("fax".into()),
            ..Default::default()
        })
        .is_err());
        // locations set by hand: on the map, kept by rescans, searchable
        let scan_id = cat.search("person:vovo", 0, 1).unwrap().items[0].id;
        assert_eq!(
            cat.set_location(&[scan_id], Some((-12.97, -38.5))).unwrap(),
            1
        );
        assert!(cat.set_location(&[scan_id], Some((95.0, 0.0))).is_err());
        let m = cat.map_points("type:media").unwrap();
        assert!(m.points.iter().any(|p| p.id == scan_id && p.m));
        assert_eq!(
            cat.search("is:pinned bbox:-13.1,-38.6,-12.8,-38.3", 0, 10)
                .unwrap()
                .total,
            1
        );
        // a rescan ignores library.sqlite
        let s = crate::scan::scan_root(&cat, root, &Default::default(), &CancelFlag::new(), &none)
            .unwrap();
        assert_eq!(s.new_or_changed, 0);
        assert_eq!(cat.file(scan_id).unwrap().lat, Some(-12.97));
        // …and a forced rescan keeps what was set by hand
        let force = crate::scan::ScanOptions {
            force: true,
            ..Default::default()
        };
        crate::scan::scan_root(&cat, root, &force, &CancelFlag::new(), &none).unwrap();
        let d = cat.file(scan_id).unwrap();
        assert_eq!(
            (d.summary.date_prec.as_deref(), d.origin.as_deref(), d.lat),
            (Some("decade"), Some("scanner"), Some(-12.97))
        );
        // delete originals
        assert_eq!(cat.delete_originals().unwrap().files, 2);
        assert!(!lib.join(ORIGINALS_DIR).exists());
    }
}
