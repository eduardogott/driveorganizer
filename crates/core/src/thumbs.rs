//! Thumbnail generation (pure Rust for common formats; embedded previews for
//! RAW files; ffmpeg for videos and anything else, when installed).

use anyhow::{anyhow, Result};
use image::DynamicImage;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub const THUMB_SIZE: u32 = 360;

/// Where an external tool lives: next to our executable (the Windows
/// download ships `ffmpeg\ffmpeg.exe`), else whatever is on PATH.
fn tool_path(name: &str) -> PathBuf {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        for cand in [
            dir.join("ffmpeg").join(&exe),
            dir.join(&exe),
            dir.join("ffmpeg").join("bin").join(&exe),
        ] {
            if cand.is_file() {
                return cand;
            }
        }
    }
    PathBuf::from(name)
}

/// An external tool (ffmpeg/ffprobe). On Windows, without a console window
/// popping up for every file.
pub fn tool(name: &str) -> Command {
    static PATHS: OnceLock<std::sync::Mutex<std::collections::HashMap<String, PathBuf>>> =
        OnceLock::new();
    let path = PATHS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .entry(name.to_string())
        .or_insert_with(|| tool_path(name))
        .clone();
    #[allow(unused_mut)]
    let mut c = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

pub fn has_ffmpeg() -> bool {
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| {
        tool("ffmpeg")
            .arg("-version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    })
}

/// Relative thumbnail path for a content hash: "ab/abcdef….jpg".
pub fn thumb_rel(hash: &str) -> String {
    format!("{}/{}.jpg", &hash[..2.min(hash.len())], hash)
}

/// Apply EXIF orientation (1..=8) to pixels.
pub fn orient(img: DynamicImage, orientation: Option<u32>) -> DynamicImage {
    match orientation.unwrap_or(1) {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

/// Decode an in-memory image with the pure-Rust decoders.
pub fn decode(bytes: &[u8]) -> Result<DynamicImage> {
    Ok(image::load_from_memory(bytes)?)
}

/// RAW files nearly always embed a full-size JPEG preview; find the biggest one.
pub fn decode_raw_preview(bytes: &[u8]) -> Result<DynamicImage> {
    let mut best: Option<DynamicImage> = None;
    let mut tries = 0;
    let mut i = 0;
    while i + 3 < bytes.len() && tries < 12 {
        if bytes[i] == 0xFF && bytes[i + 1] == 0xD8 && bytes[i + 2] == 0xFF {
            tries += 1;
            if let Ok(img) =
                image::load_from_memory_with_format(&bytes[i..], image::ImageFormat::Jpeg)
            {
                let px = img.width() as u64 * img.height() as u64;
                if best
                    .as_ref()
                    .map(|b| (b.width() as u64 * b.height() as u64) < px)
                    .unwrap_or(true)
                {
                    best = Some(img);
                }
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    best.ok_or_else(|| anyhow!("no embedded preview found"))
}

pub fn save_thumb(img: &DynamicImage, orientation: Option<u32>, out: &Path) -> Result<()> {
    if let Some(p) = out.parent() {
        std::fs::create_dir_all(p)?;
    }
    let t = orient(img.thumbnail(THUMB_SIZE, THUMB_SIZE), orientation);
    let rgb = t.to_rgb8();
    let mut f = std::io::BufWriter::new(std::fs::File::create(out)?);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut f, 78).encode_image(&rgb)?;
    Ok(())
}

/// Let ffmpeg render a frame (videos, HEIC, odd formats).
pub fn ffmpeg_thumb(src: &Path, out: &Path, is_video: bool, duration: Option<f64>) -> Result<()> {
    if !has_ffmpeg() {
        return Err(anyhow!("ffmpeg not installed"));
    }
    if let Some(p) = out.parent() {
        std::fs::create_dir_all(p)?;
    }
    let seek = if is_video {
        duration.map(|d| (d * 0.1).min(3.0)).unwrap_or(1.0)
    } else {
        0.0
    };
    let scale = format!("scale={THUMB_SIZE}:{THUMB_SIZE}:force_original_aspect_ratio=decrease");
    let mut cmd = tool("ffmpeg");
    cmd.args(["-v", "error", "-y"]);
    if seek > 0.0 {
        cmd.args(["-ss", &format!("{seek:.2}")]);
    }
    let st = cmd
        .arg("-i")
        .arg(src)
        .args(["-frames:v", "1", "-vf", &scale, "-q:v", "5"])
        .arg(out)
        .output()?;
    if !st.status.success() || !out.exists() {
        // Some files fail when seeking; retry from the first frame.
        let st = tool("ffmpeg")
            .args(["-v", "error", "-y", "-i"])
            .arg(src)
            .args(["-frames:v", "1", "-vf", &scale, "-q:v", "5"])
            .arg(out)
            .output()?;
        if !st.status.success() || !out.exists() {
            return Err(anyhow!(
                "ffmpeg: {}",
                String::from_utf8_lossy(&st.stderr).trim()
            ));
        }
    }
    Ok(())
}

pub fn thumb_path(thumbs_dir: &Path, hash: &str) -> PathBuf {
    thumbs_dir.join(thumb_rel(hash))
}
