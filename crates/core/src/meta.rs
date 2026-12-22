//! Metadata extraction: EXIF, Google Takeout JSON sidecars, ffprobe, file names.

use chrono::{NaiveDate, NaiveDateTime};
use regex::Regex;
use serde_json::Value as Json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, Default, Clone)]
pub struct MediaMeta {
    pub taken_at: Option<i64>,
    pub taken_src: Option<&'static str>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub camera: Option<String>,
    pub orientation: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration: Option<f64>,
    /// People names found in metadata (Takeout sidecars from Google Photos).
    pub people: Vec<String>,
    pub description: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub software: Option<String>,
    pub iso: Option<u32>,
    /// Exposure time in seconds.
    pub exposure: Option<f64>,
    pub fnumber: Option<f64>,
    /// Focal length in mm.
    pub focal: Option<f64>,
    pub alt: Option<f64>,
    pub vcodec: Option<String>,
    pub fps: Option<f64>,
    pub acodec: Option<String>,
}

/// Where a file most likely came from, from objective clues only: its name
/// (WhatsApp, screenshots) and the camera/software recorded in it.
pub fn detect_origin(name: &str, m: &MediaMeta) -> &'static str {
    static WA: OnceLock<Regex> = OnceLock::new();
    let wa = WA.get_or_init(|| {
        Regex::new(r"(?i)^(IMG|VID|AUD|PTT|STK|DOC)-\d{8}-WA\d+|^WhatsApp (Image|Video) ").unwrap()
    });
    let lname = name.to_lowercase();
    if wa.is_match(name) {
        return "whatsapp";
    }
    if [
        "screenshot",
        "screen shot",
        "captura de tela",
        "captura de pantalla",
        "bildschirmfoto",
        "capture d",
    ]
    .iter()
    .any(|k| lname.contains(k))
    {
        return "screenshot";
    }
    let make = m.make.as_deref().unwrap_or("").to_lowercase();
    let model = m.model.as_deref().unwrap_or("").to_lowercase();
    let sw = m.software.as_deref().unwrap_or("").to_lowercase();
    let all = format!("{make} {model} {sw}");
    if [
        "scan",
        "perfection",
        "canoscan",
        "scanjet",
        "scansnap",
        "vuescan",
        "silverfast",
        "plustek",
        "opticfilm",
        "reflecta",
        "digitaldevice",
    ]
    .iter()
    .any(|k| all.contains(k))
    {
        return "scanner";
    }
    if [
        "photoshop",
        "gimp",
        "lightroom",
        "paint.net",
        "snapseed",
        "pixlr",
        "affinity",
        "photoscape",
        "corel",
        "luminar",
        "capture one",
        "darktable",
        "photo editor",
    ]
    .iter()
    .any(|k| sw.contains(k))
    {
        return "edited";
    }
    let phone_makes = [
        "apple",
        "samsung",
        "motorola",
        "lg electronics",
        "lge",
        "xiaomi",
        "redmi",
        "poco",
        "huawei",
        "honor",
        "google",
        "oneplus",
        "oppo",
        "vivo",
        "realme",
        "htc",
        "nokia",
        "sony ericsson",
        "asus",
        "lenovo",
        "zte",
        "blackberry",
        "rim",
        "alcatel",
        "positivo",
        "multilaser",
    ];
    let phone_models = [
        "iphone", "ipad", "xperia", "galaxy", "moto", "pixel", "redmi", "lumia", "sm-", "gt-",
    ];
    if phone_makes.iter().any(|k| make.starts_with(k))
        || phone_models.iter().any(|k| model.contains(k))
    {
        return "phone";
    }
    if !make.is_empty() || !model.is_empty() {
        return "camera";
    }
    "unknown"
}

impl MediaMeta {
    fn set_date(&mut self, t: Option<i64>, src: &'static str) {
        if self.taken_at.is_none() {
            if let Some(t) = t {
                self.taken_at = Some(t);
                self.taken_src = Some(src);
            }
        }
    }
    fn set_gps(&mut self, lat: f64, lon: f64) {
        if self.lat.is_none() && valid_gps(lat, lon) {
            self.lat = Some(lat);
            self.lon = Some(lon);
        }
    }
}

fn valid_gps(lat: f64, lon: f64) -> bool {
    lat.is_finite()
        && lon.is_finite()
        && lat.abs() <= 90.0
        && lon.abs() <= 180.0
        && !(lat == 0.0 && lon == 0.0)
}

/// Parse an EXIF-style or ISO-like date as naive local time → unix seconds.
pub fn parse_datetime(s: &str) -> Option<i64> {
    let s = s.trim().trim_end_matches('\0');
    if s.is_empty() || s.starts_with("0000") {
        return None;
    }
    let candidates = [
        "%Y:%m:%d %H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y:%m:%d %H:%M",
        "%Y/%m/%d %H:%M:%S",
    ];
    let head: String = s.chars().take(19).collect();
    for f in candidates {
        if let Ok(dt) = NaiveDateTime::parse_from_str(&head, f) {
            return sane(dt.and_utc().timestamp());
        }
    }
    if let Ok(d) = NaiveDate::parse_from_str(&s.chars().take(10).collect::<String>(), "%Y:%m:%d") {
        return sane(d.and_hms_opt(12, 0, 0)?.and_utc().timestamp());
    }
    None
}

/// Reject obviously broken clocks (camera reset to 1970/1980, far future).
fn sane(t: i64) -> Option<i64> {
    // 1900-01-01 .. 2100-01-01; also reject exactly-midnight 1970/1980-01-01 defaults.
    let defaults = [0i64, 315532800, 315446400];
    if (-2208988800..4102444800).contains(&t) && !defaults.contains(&t) {
        Some(t)
    } else {
        None
    }
}

// ---------------- EXIF ----------------

pub fn read_exif(bytes: &[u8], m: &mut MediaMeta) {
    use exif::{In, Tag, Value};
    let mut cur = std::io::Cursor::new(bytes);
    let Ok(ex) = exif::Reader::new()
        .continue_on_error(true)
        .read_from_container(&mut cur)
        .or_else(|e| e.distill_partial_result(|_| {}))
    else {
        return;
    };
    let ascii = |tag: Tag| -> Option<String> {
        let f = ex.get_field(tag, In::PRIMARY)?;
        match &f.value {
            Value::Ascii(v) => v
                .first()
                .map(|b| String::from_utf8_lossy(b).trim().to_string())
                .filter(|s| !s.is_empty()),
            _ => None,
        }
    };
    for tag in [Tag::DateTimeOriginal, Tag::DateTimeDigitized, Tag::DateTime] {
        if let Some(s) = ascii(tag) {
            if let Some(t) = parse_datetime(&s) {
                m.set_date(Some(t), "exif");
                break;
            }
        }
    }
    let make = ascii(Tag::Make).unwrap_or_default();
    let model = ascii(Tag::Model).unwrap_or_default();
    m.make = Some(make.clone()).filter(|s| !s.is_empty());
    m.model = Some(model.clone()).filter(|s| !s.is_empty());
    m.software = ascii(Tag::Software);
    m.lens = ascii(Tag::LensModel);
    let rat = |tag: Tag| -> Option<f64> {
        let f = ex.get_field(tag, In::PRIMARY)?;
        match &f.value {
            Value::Rational(r) if !r.is_empty() && r[0].denom != 0 => Some(r[0].to_f64()),
            Value::SRational(r) if !r.is_empty() && r[0].denom != 0 => Some(r[0].to_f64()),
            _ => None,
        }
    };
    m.exposure = rat(Tag::ExposureTime).filter(|v| *v > 0.0 && *v < 3600.0);
    m.fnumber = rat(Tag::FNumber).filter(|v| *v > 0.0 && *v < 100.0);
    m.focal = rat(Tag::FocalLength).filter(|v| *v > 0.0 && *v < 5000.0);
    m.iso = ex
        .get_field(Tag::PhotographicSensitivity, In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .filter(|v| *v > 0);
    if let Some(a) = rat(Tag::GPSAltitude) {
        let below = ex
            .get_field(Tag::GPSAltitudeRef, In::PRIMARY)
            .and_then(|f| f.value.get_uint(0))
            == Some(1);
        m.alt = Some(if below { -a } else { a });
    }
    if !model.is_empty() {
        // "Canon Canon PowerShot A520" → "Canon PowerShot A520"
        let mk = make.split_whitespace().next().unwrap_or("");
        m.camera = Some(
            if mk.is_empty() || model.to_lowercase().starts_with(&mk.to_lowercase()) {
                model
            } else {
                format!("{mk} {model}")
            },
        );
    }
    if let Some(o) = ex
        .get_field(Tag::Orientation, In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
    {
        if (1..=8).contains(&o) {
            m.orientation = Some(o);
        }
    }
    for (tag, slot) in [(Tag::PixelXDimension, 0), (Tag::PixelYDimension, 1)] {
        if let Some(v) = ex
            .get_field(tag, In::PRIMARY)
            .and_then(|f| f.value.get_uint(0))
        {
            if slot == 0 {
                m.width.get_or_insert(v);
            } else {
                m.height.get_or_insert(v);
            }
        }
    }
    let coord = |tag: Tag, rtag: Tag| -> Option<f64> {
        let f = ex.get_field(tag, In::PRIMARY)?;
        let v = match &f.value {
            Value::Rational(r) if r.len() >= 3 => {
                r[0].to_f64() + r[1].to_f64() / 60.0 + r[2].to_f64() / 3600.0
            }
            Value::Rational(r) if !r.is_empty() => r[0].to_f64(),
            _ => return None,
        };
        let neg = ascii(rtag)
            .map(|s| s.starts_with('S') || s.starts_with('W'))
            .unwrap_or(false);
        Some(if neg { -v } else { v })
    };
    if let (Some(lat), Some(lon)) = (
        coord(Tag::GPSLatitude, Tag::GPSLatitudeRef),
        coord(Tag::GPSLongitude, Tag::GPSLongitudeRef),
    ) {
        m.set_gps(lat, lon);
    }
    if let Some(d) = ascii(Tag::ImageDescription) {
        let junk = ["OLYMPUS DIGITAL CAMERA", "SONY DSC", "DCIM", "Default"];
        if !junk.iter().any(|j| d.eq_ignore_ascii_case(j)) && m.description.is_none() {
            m.description = Some(d);
        }
    }
}

// ---------------- Takeout sidecars ----------------

#[derive(Debug, Clone, Default)]
pub struct Sidecar {
    pub taken_at: Option<i64>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub people: Vec<String>,
    pub description: Option<String>,
    pub title: Option<String>,
}

pub fn parse_sidecar(path: &Path) -> Option<Sidecar> {
    let text = std::fs::read_to_string(path).ok()?;
    let j: Json = serde_json::from_str(&text).ok()?;
    let mut s = Sidecar {
        title: j["title"].as_str().map(String::from),
        ..Default::default()
    };
    let ts = |v: &Json| -> Option<i64> {
        v["timestamp"]
            .as_str()
            .and_then(|t| t.parse::<i64>().ok())
            .or_else(|| v["timestamp"].as_i64())
            .filter(|t| *t > 0)
    };
    s.taken_at = ts(&j["photoTakenTime"]).and_then(sane);
    for key in ["geoDataExif", "geoData"] {
        let g = &j[key];
        if let (Some(lat), Some(lon)) = (g["latitude"].as_f64(), g["longitude"].as_f64()) {
            if valid_gps(lat, lon) {
                s.lat = Some(lat);
                s.lon = Some(lon);
                break;
            }
        }
    }
    if let Some(arr) = j["people"].as_array() {
        s.people = arr
            .iter()
            .filter_map(|p| p["name"].as_str())
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .collect();
    }
    s.description = j["description"]
        .as_str()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(String::from);
    Some(s)
}

/// All sidecars of one directory, indexed for lookup by media file name.
#[derive(Default)]
pub struct SidecarIndex {
    by_name: HashMap<String, PathBuf>,
    by_title: HashMap<String, PathBuf>,
}

impl SidecarIndex {
    pub fn add(&mut self, sidecar_name: &str, path: PathBuf) {
        let lower = sidecar_name.to_lowercase();
        self.by_name.insert(lower, path.clone());
        if let Some(t) = parse_sidecar(&path).and_then(|s| s.title) {
            self.by_title.entry(t.to_lowercase()).or_insert(path);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    pub fn find(&self, media_name: &str) -> Option<&PathBuf> {
        let n = media_name.to_lowercase();
        let mut cands = vec![
            format!("{n}.json"),
            format!("{n}.supplemental-metadata.json"),
        ];
        // IMG(1).jpg  ->  IMG.jpg(1).json
        static DUP: OnceLock<Regex> = OnceLock::new();
        let re = DUP.get_or_init(|| Regex::new(r"^(.*)\((\d+)\)(\.[^.]+)$").unwrap());
        if let Some(c) = re.captures(&n) {
            cands.push(format!("{}{}({}).json", &c[1], &c[3], &c[2]));
            cands.push(format!(
                "{}{}.supplemental-metadata({}).json",
                &c[1], &c[3], &c[2]
            ));
        }
        // edited copies: IMG-edited.jpg -> IMG.jpg.json
        let base = n.replace("-edited", "").replace("-editado", "");
        if base != n {
            cands.push(format!("{base}.json"));
            cands.push(format!("{base}.supplemental-metadata.json"));
        }
        for c in &cands {
            if let Some(p) = self.by_name.get(c) {
                return Some(p);
            }
        }
        // Takeout truncates long names (to ~46-51 chars) before adding the suffix.
        if n.len() > 40 {
            for (k, p) in &self.by_name {
                let stem = k.trim_end_matches(".json");
                let stem = stem.split(".supplemental").next().unwrap_or(stem);
                if stem.len() >= 30 && n.starts_with(stem) {
                    return Some(p);
                }
            }
        }
        self.by_title.get(&n)
    }
}

pub fn apply_sidecar(s: &Sidecar, m: &mut MediaMeta) {
    m.set_date(s.taken_at, "sidecar");
    if let (Some(lat), Some(lon)) = (s.lat, s.lon) {
        m.set_gps(lat, lon);
    }
    for p in &s.people {
        if !m.people.contains(p) {
            m.people.push(p.clone());
        }
    }
    if m.description.is_none() {
        m.description = s.description.clone();
    }
}

// ---------------- ffprobe (videos) ----------------

pub fn has_ffprobe() -> bool {
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| {
        crate::thumbs::tool("ffprobe")
            .arg("-version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    })
}

pub fn probe_video(path: &Path, m: &mut MediaMeta) {
    if !has_ffprobe() {
        return;
    }
    let Ok(out) = crate::thumbs::tool("ffprobe")
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .output()
    else {
        return;
    };
    let Ok(j) = serde_json::from_slice::<Json>(&out.stdout) else {
        return;
    };
    let fmt = &j["format"];
    m.duration = fmt["duration"].as_str().and_then(|d| d.parse().ok());
    let tags = &fmt["tags"];
    let tag = |k: &str| -> Option<&str> {
        tags.as_object()?
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(k))
            .and_then(|(_, v)| v.as_str())
    };
    // Prefer Apple's local-time creation date, then generic creation_time (UTC).
    if let Some(t) = tag("com.apple.quicktime.creationdate").and_then(parse_datetime) {
        m.set_date(Some(t), "video");
    } else if let Some(t) = tag("creation_time").and_then(parse_datetime) {
        m.set_date(Some(t), "video");
    }
    if let Some(loc) = tag("com.apple.quicktime.location.ISO6709").or_else(|| tag("location")) {
        if let Some((lat, lon)) = parse_iso6709(loc) {
            m.set_gps(lat, lon);
        }
    }
    if m.camera.is_none() {
        let model = tag("com.apple.quicktime.model").or_else(|| tag("model"));
        let make = tag("com.apple.quicktime.make").or_else(|| tag("make"));
        m.make = make.map(String::from);
        m.model = model.map(String::from);
        m.software = tag("com.apple.quicktime.software")
            .or_else(|| tag("encoder"))
            .filter(|s| !s.starts_with("Lavf")) // ffmpeg itself (e.g. our own compression)
            .map(String::from);
        m.camera = match (make, model) {
            (Some(a), Some(b)) => Some(format!("{a} {b}")),
            (None, Some(b)) => Some(b.to_string()),
            _ => None,
        };
    }
    if let Some(streams) = j["streams"].as_array() {
        if let Some(a) = streams.iter().find(|s| s["codec_type"] == "audio") {
            m.acodec = a["codec_name"].as_str().map(String::from);
        }
        if let Some(v) = streams.iter().find(|s| s["codec_type"] == "video") {
            m.vcodec = v["codec_name"].as_str().map(String::from);
            m.fps = v["avg_frame_rate"].as_str().and_then(|r| {
                let (a, b) = r.split_once('/')?;
                let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
                (b > 0.0 && a > 0.0).then(|| (a / b * 100.0).round() / 100.0)
            });
            let (mut w, mut h) = (
                v["width"].as_u64().map(|x| x as u32),
                v["height"].as_u64().map(|x| x as u32),
            );
            let rot = v["tags"]["rotate"]
                .as_str()
                .and_then(|r| r.parse::<i64>().ok())
                .or_else(|| {
                    v["side_data_list"]
                        .as_array()?
                        .iter()
                        .find_map(|sd| sd["rotation"].as_i64())
                });
            if matches!(rot.map(|r| r.abs() % 180), Some(90)) {
                std::mem::swap(&mut w, &mut h);
            }
            m.width = w;
            m.height = h;
        }
    }
}

/// "+37.7858-122.4064+000.000/" → (37.7858, -122.4064)
pub fn parse_iso6709(s: &str) -> Option<(f64, f64)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^([+-]\d+(?:\.\d+)?)([+-]\d+(?:\.\d+)?)").unwrap());
    let c = re.captures(s.trim())?;
    Some((c[1].parse().ok()?, c[2].parse().ok()?))
}

// ---------------- file names ----------------

/// Dates embedded in names: IMG_20150812_143000.jpg, WhatsApp IMG-20150812-WA0001,
/// 2015-08-12 14.30.00.jpg, Screenshot_2015-08-12-14-30-00.png, VID_20150812...
pub fn date_from_name(name: &str) -> Option<i64> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"(?:^|\D)((?:19[5-9]|20[0-4])\d)[-_.]?(0[1-9]|1[0-2])[-_.]?(0[1-9]|[12]\d|3[01])(?:[-_ T.]?([01]\d|2[0-3])[-_.:h]?([0-5]\d)[-_.:m]?([0-5]\d))?(?:\D|$)",
        )
        .unwrap()
    });
    let c = re.captures(name)?;
    let y: i32 = c[1].parse().ok()?;
    let mo: u32 = c[2].parse().ok()?;
    let d: u32 = c[3].parse().ok()?;
    let (h, mi, s) = match (c.get(4), c.get(5), c.get(6)) {
        (Some(h), Some(mi), Some(s)) => (
            h.as_str().parse().ok()?,
            mi.as_str().parse().ok()?,
            s.as_str().parse().ok()?,
        ),
        _ => (12, 0, 0),
    };
    let dt = NaiveDate::from_ymd_opt(y, mo, d)?.and_hms_opt(h, mi, s)?;
    sane(dt.and_utc().timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn origins() {
        let m = |make: &str, model: &str, sw: &str| MediaMeta {
            make: Some(make.into()).filter(|s: &String| !s.is_empty()),
            model: Some(model.into()).filter(|s: &String| !s.is_empty()),
            software: Some(sw.into()).filter(|s: &String| !s.is_empty()),
            ..Default::default()
        };
        assert_eq!(
            detect_origin("IMG-20150812-WA0003.jpg", &m("", "", "")),
            "whatsapp"
        );
        assert_eq!(
            detect_origin("WhatsApp Image 2021-03-01 at 10.00.00.jpeg", &m("", "", "")),
            "whatsapp"
        );
        assert_eq!(
            detect_origin("Screenshot_20200101-101010.png", &m("", "", "")),
            "screenshot"
        );
        assert_eq!(
            detect_origin("img001.jpg", &m("EPSON", "Perfection V600", "")),
            "scanner"
        );
        assert_eq!(
            detect_origin("img001.jpg", &m("", "", "VueScan 9.7")),
            "scanner"
        );
        assert_eq!(
            detect_origin("a.jpg", &m("Canon", "Canon EOS 5D", "Adobe Photoshop CS6")),
            "edited"
        );
        assert_eq!(
            detect_origin("IMG_0001.JPG", &m("Apple", "iPhone 6", "12.1")),
            "phone"
        );
        assert_eq!(
            detect_origin("DSC00001.JPG", &m("SAMSUNG", "SM-G930F", "")),
            "phone"
        );
        assert_eq!(
            detect_origin("DSC00001.JPG", &m("Canon", "PowerShot A520", "")),
            "camera"
        );
        assert_eq!(detect_origin("x.jpg", &m("", "", "")), "unknown");
    }
    fn ymd(t: i64) -> String {
        chrono::DateTime::from_timestamp(t, 0)
            .unwrap()
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    }
    #[test]
    fn names() {
        assert_eq!(
            ymd(date_from_name("IMG_20150812_143000.jpg").unwrap()),
            "2015-08-12 14:30:00"
        );
        assert_eq!(
            ymd(date_from_name("IMG-20150812-WA0001.jpg").unwrap()),
            "2015-08-12 12:00:00"
        );
        assert_eq!(
            ymd(date_from_name("2009-12-25 18.04.11.jpg").unwrap()),
            "2009-12-25 18:04:11"
        );
        assert!(date_from_name("DSC01234.JPG").is_none());
        assert!(date_from_name("IMG_1234.JPG").is_none());
    }
    #[test]
    fn exif_dates() {
        assert_eq!(
            ymd(parse_datetime("2008:12:25 18:30:00").unwrap()),
            "2008-12-25 18:30:00"
        );
        assert!(parse_datetime("0000:00:00 00:00:00").is_none());
        assert!(parse_datetime("1970:01:01 00:00:00").is_none());
        assert_eq!(
            ymd(parse_datetime("2019-07-01T10:00:00.000000Z").unwrap()),
            "2019-07-01 10:00:00"
        );
    }
    #[test]
    fn iso6709() {
        assert_eq!(
            parse_iso6709("+37.7858-122.4064+000.000/"),
            Some((37.7858, -122.4064))
        );
        assert_eq!(
            parse_iso6709("-23.5505-046.6333/"),
            Some((-23.5505, -46.6333))
        );
    }
}
