//! The search language.
//!
//! ```text
//! person:mom person:"Tia Ana"      both people in the picture
//! person:mom|dad                    either of them
//! place:bahia event:"Natal 2008"    labels (child labels match too: place:brasil finds Bahia)
//! place:bahia* -event:natal*        prefix match, negation
//! year:2005..2008 month:12 date:2009-12-24..2010-01-02 before:2000 after:2015-06
//! type:video ext:mov camera:canon   file properties
//! has:gps has:people no:place       presence / absence of things
//! is:dup is:untagged is:unreviewed is:approx is:trashed size:>20mb
//! origin:whatsapp lens:50mm iso:>=800 f:1.8 focal:50 codec:hevc   recorded facts
//! near:-12.97,-38.50,10             within 10 km of a coordinate
//! bbox:south,west,north,east        inside a map rectangle; is:pinned = location set by hand
//! path:"Fotos antigas" sort:-size   folder text, ordering
//! was:"Natal 2008"                  folder before re-filing
//! praia natal                       free text: path (now and before re-filing), notes, label names, camera
//! ```

use crate::fold::fold;
use crate::kind::Kind;
use crate::model::LabelKind;
use anyhow::{anyhow, bail, Result};
use chrono::NaiveDate;
use rusqlite::types::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Term {
    pub negate: bool,
    pub key: Option<String>,
    pub values: Vec<String>,
}

pub fn tokenize(q: &str) -> Vec<Term> {
    let mut terms = vec![];
    let chars: Vec<char> = q.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let mut negate = false;
        if chars[i] == '-' && i + 1 < chars.len() && !chars[i + 1].is_whitespace() {
            negate = true;
            i += 1;
        }
        // read a token: segments of quoted / unquoted text until whitespace
        let mut raw = String::new();
        let mut key: Option<String> = None;
        while i < chars.len() && !chars[i].is_whitespace() {
            if chars[i] == '"' {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    raw.push(chars[i]);
                    i += 1;
                }
                i += 1; // closing quote
            } else if chars[i] == ':'
                && key.is_none()
                && !raw.is_empty()
                && raw.chars().all(|c| c.is_alphanumeric() || c == '_')
            {
                key = Some(raw.to_lowercase());
                raw.clear();
                i += 1;
            } else {
                raw.push(chars[i]);
                i += 1;
            }
        }
        let values: Vec<String> = if key.is_some() {
            raw.split('|')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        } else {
            vec![raw]
        };
        if values.is_empty() || values.iter().all(|v| v.is_empty()) {
            continue;
        }
        terms.push(Term {
            negate,
            key,
            values,
        });
    }
    terms
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Status {
    Active,
    Trashed,
    Missing,
    All,
}

#[derive(Debug)]
pub struct Compiled {
    pub where_sql: String,
    pub params: Vec<Value>,
    pub order_sql: String,
}

fn day_start(y: i32, m: u32, d: u32) -> Option<i64> {
    Some(
        NaiveDate::from_ymd_opt(y, m, d)?
            .and_hms_opt(0, 0, 0)?
            .and_utc()
            .timestamp(),
    )
}

/// Parse "2008", "2008-12", "2008-12-25" into [start, end) unix seconds.
pub fn date_span(s: &str) -> Result<(i64, i64)> {
    let parts: Vec<&str> = s.trim().split(['-', '/', '.']).collect();
    let bad = || anyhow!("bad date \"{s}\" (use 2008, 2008-12 or 2008-12-25)");
    let y: i32 = parts.first().and_then(|p| p.parse().ok()).ok_or_else(bad)?;
    match parts.len() {
        1 => Ok((
            day_start(y, 1, 1).ok_or_else(bad)?,
            day_start(y + 1, 1, 1).ok_or_else(bad)?,
        )),
        2 => {
            let m: u32 = parts[1].parse().map_err(|_| bad())?;
            let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
            Ok((
                day_start(y, m, 1).ok_or_else(bad)?,
                day_start(ny, nm, 1).ok_or_else(bad)?,
            ))
        }
        3 => {
            let m: u32 = parts[1].parse().map_err(|_| bad())?;
            let d: u32 = parts[2].parse().map_err(|_| bad())?;
            let st = day_start(y, m, d).ok_or_else(bad)?;
            Ok((st, st + 86400))
        }
        _ => Err(bad()),
    }
}

/// "2008" or "2008..2010" or "2008-12-20..2009-01-05" or "..2000" or "2015.."
pub fn date_range(s: &str) -> Result<(Option<i64>, Option<i64>)> {
    if let Some((a, b)) = s.split_once("..") {
        let start = if a.trim().is_empty() {
            None
        } else {
            Some(date_span(a)?.0)
        };
        let end = if b.trim().is_empty() {
            None
        } else {
            Some(date_span(b)?.1)
        };
        Ok((start, end))
    } else {
        let (a, b) = date_span(s)?;
        Ok((Some(a), Some(b)))
    }
}

fn month_num(s: &str) -> Option<u32> {
    if let Ok(n) = s.parse::<u32>() {
        return (1..=12).contains(&n).then_some(n);
    }
    let f = fold(s);
    let names = [
        ["jan", "jan"],
        ["feb", "fev"],
        ["mar", "mar"],
        ["apr", "abr"],
        ["may", "mai"],
        ["jun", "jun"],
        ["jul", "jul"],
        ["aug", "ago"],
        ["sep", "set"],
        ["oct", "out"],
        ["nov", "nov"],
        ["dec", "dez"],
    ];
    names
        .iter()
        .position(|n| n.iter().any(|p| f.starts_with(p)))
        .map(|i| i as u32 + 1)
}

fn parse_size(s: &str) -> Result<i64> {
    let l = s.to_lowercase();
    let (num, mult) = if let Some(n) = l.strip_suffix("gb") {
        (n, 1u64 << 30)
    } else if let Some(n) = l.strip_suffix("mb") {
        (n, 1 << 20)
    } else if let Some(n) = l.strip_suffix("kb") {
        (n, 1 << 10)
    } else if let Some(n) = l.strip_suffix('b') {
        (n, 1)
    } else {
        (l.as_str(), 1 << 20) // bare numbers are MB
    };
    let v: f64 = num
        .trim()
        .parse()
        .map_err(|_| anyhow!("bad size \"{s}\" (try 10mb)"))?;
    Ok((v * mult as f64) as i64)
}

/// "<=3" → ("<=", "3"); "4" → ("=", "4")
fn comparison(s: &str) -> (&'static str, &str) {
    for op in [">=", "<=", "!=", ">", "<", "="] {
        if let Some(rest) = s.strip_prefix(op) {
            let op: &'static str = match op {
                ">=" => ">=",
                "<=" => "<=",
                "!=" => "<>",
                ">" => ">",
                "<" => "<",
                _ => "=",
            };
            return (op, rest);
        }
    }
    ("=", s)
}

fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn label_match(kind: Option<LabelKind>, values: &[String], params: &mut Vec<Value>) -> String {
    let any = values
        .iter()
        .any(|v| v == "*" || v.eq_ignore_ascii_case("any"));
    let kind_sql = match kind {
        Some(k) => {
            params.push(Value::Text(k.as_str().into()));
            "kind=?".to_string()
        }
        None => "1".to_string(),
    };
    if any {
        return format!("f.id IN (SELECT fl.file_id FROM file_labels fl JOIN labels l ON l.id=fl.label_id WHERE l.{kind_sql})");
    }
    let mut ors = vec![];
    for v in values {
        let fv = fold(v);
        if fv.contains('*') {
            params.push(Value::Text(like_escape(&fv).replace('*', "%")));
            ors.push("name_fold LIKE ? ESCAPE '\\'".to_string());
        } else {
            params.push(Value::Text(fv));
            ors.push("name_fold=?".to_string());
        }
    }
    format!(
        "f.id IN (SELECT fl.file_id FROM file_labels fl WHERE fl.label_id IN (
            WITH RECURSIVE sub(id) AS (SELECT id FROM labels WHERE {kind_sql} AND ({})
                                     UNION SELECT l.id FROM labels l JOIN sub ON l.parent_id=sub.id)
            SELECT id FROM sub))",
        ors.join(" OR ")
    )
}

/// `age:5`, `age:3..6`, `age:>=80` — age of a pictured person with a birth date.
fn age_clause(v: &str, people: &[String], params: &mut Vec<Value>) -> Result<String> {
    let bad = || anyhow!("bad age \"{v}\" — try age:5, age:3..6 or age:>=80");
    let mut who = String::new();
    if !people.is_empty() {
        let mut ors = vec![];
        for p in people {
            let fp = fold(p);
            if fp.contains('*') {
                params.push(Value::Text(like_escape(&fp).replace('*', "%")));
                ors.push("name_fold LIKE ? ESCAPE '\\'");
            } else {
                params.push(Value::Text(fp));
                ors.push("name_fold=?");
            }
        }
        who = format!(
            " AND l.id IN (WITH RECURSIVE sub(id) AS (SELECT id FROM labels WHERE kind='person' AND ({})
                           UNION SELECT c.id FROM labels c JOIN sub ON c.parent_id=sub.id) SELECT id FROM sub)",
            ors.join(" OR ")
        );
    }
    let cond = if let Some((a, b)) = v.split_once("..") {
        let lo: Option<i64> = if a.is_empty() {
            None
        } else {
            Some(a.parse().map_err(|_| bad())?)
        };
        let hi: Option<i64> = if b.is_empty() {
            None
        } else {
            Some(b.parse().map_err(|_| bad())?)
        };
        let mut c = vec![];
        if let Some(lo) = lo {
            params.push(Value::Integer(lo));
            c.push("age_at(l.birth_date, f.taken_at)>=?");
        }
        if let Some(hi) = hi {
            params.push(Value::Integer(hi));
            c.push("age_at(l.birth_date, f.taken_at)<=?");
        }
        if c.is_empty() {
            return Err(bad());
        }
        c.join(" AND ")
    } else {
        let (op, n) = comparison(v);
        let n: i64 = n.parse().map_err(|_| bad())?;
        params.push(Value::Integer(n));
        format!("age_at(l.birth_date, f.taken_at){op}?")
    };
    Ok(format!(
        "EXISTS (SELECT 1 FROM file_labels fl JOIN labels l ON l.id=fl.label_id
                 WHERE fl.file_id=f.id AND l.kind='person' AND l.birth_date IS NOT NULL{who} AND {cond})"
    ))
}

/// `iso:800`, `iso:>=1600`, `f:1.8..2.8`
fn num_clause(col: &str, v: &str, params: &mut Vec<Value>) -> Result<String> {
    let bad = || anyhow!("bad number \"{v}\"");
    if let Some((a, b)) = v.split_once("..") {
        let mut c = vec![];
        if !a.is_empty() {
            params.push(Value::Real(a.parse().map_err(|_| bad())?));
            c.push(format!("{col}>=?"));
        }
        if !b.is_empty() {
            params.push(Value::Real(b.parse().map_err(|_| bad())?));
            c.push(format!("{col}<=?"));
        }
        if c.is_empty() {
            return Err(bad());
        }
        return Ok(format!("({})", c.join(" AND ")));
    }
    let (op, n) = comparison(v);
    let n: f64 = n.parse().map_err(|_| bad())?;
    if op == "=" {
        // f:2.8 also finds 2.79…2.81 (cameras round differently)
        params.push(Value::Real(n * 0.995));
        params.push(Value::Real(n * 1.005));
        return Ok(format!("{col} BETWEEN ? AND ?"));
    }
    params.push(Value::Real(n));
    Ok(format!("{col}{op}?"))
}

fn has_clause(what: &str) -> Result<String> {
    let label_kind = |k: &str| {
        format!("f.id IN (SELECT fl.file_id FROM file_labels fl JOIN labels l ON l.id=fl.label_id WHERE l.kind='{k}')")
    };
    Ok(match what.to_lowercase().as_str() {
        "gps" | "location" | "coords" => "f.lat IS NOT NULL".into(),
        "date" => "(f.taken_at IS NOT NULL AND f.taken_src NOT IN ('mtime'))".into(),
        "people" | "person" | "faces" => label_kind("person"),
        "place" | "places" => label_kind("place"),
        "event" | "events" => label_kind("event"),
        "label" | "labels" => "f.id IN (SELECT file_id FROM file_labels)".into(),
        "notes" | "note" | "caption" => "f.notes IS NOT NULL".into(),
        "thumb" | "thumbnail" => "f.thumb IS NOT NULL".into(),
        "error" | "errors" => "f.error IS NOT NULL".into(),
        "camera" => "f.camera IS NOT NULL".into(),
        "lens" => "f.lens IS NOT NULL".into(),
        "exposure" | "exif" => "(f.iso IS NOT NULL OR f.exposure IS NOT NULL OR f.fnumber IS NOT NULL)".into(),
        "compressed" => "f.compressed_at IS NOT NULL".into(),
        other => bail!("unknown has:{other} (try gps, date, people, place, event, labels, notes, camera, lens, exif, error)"),
    })
}

pub fn compile(q: &str) -> Result<(Compiled, Status)> {
    let mut wh: Vec<String> = vec![];
    let mut params: Vec<Value> = vec![];
    let mut status = Status::Active;
    let mut order = "f.taken_at IS NULL, f.taken_at DESC, f.id DESC".to_string();

    let terms = tokenize(q);
    // `age:` is about the people named in the same query (person:Ana age:5 →
    // photos where Ana is 5); without any person: it means "anyone pictured".
    let age_people: Vec<String> = terms
        .iter()
        .filter(|t| {
            !t.negate
                && matches!(
                    t.key.as_deref().map(LabelKind::parse),
                    Some(Some(LabelKind::Person))
                )
        })
        .flat_map(|t| t.values.iter().cloned())
        .filter(|v| v != "*" && !v.eq_ignore_ascii_case("any"))
        .collect();

    for t in terms {
        let key = t.key.as_deref();
        let mut ors: Vec<String> = vec![];
        let mut negate = t.negate;
        match key {
            None => {
                for v in &t.values {
                    let like = format!("%{}%", like_escape(&fold(v)));
                    for _ in 0..5 {
                        params.push(Value::Text(like.clone()));
                    }
                    ors.push("(fold(f.rel_path) LIKE ? ESCAPE '\\' OR fold(f.orig_path) LIKE ? ESCAPE '\\' OR fold(f.notes) LIKE ? ESCAPE '\\' OR fold(f.camera) LIKE ? ESCAPE '\\'
                              OR f.id IN (SELECT fl.file_id FROM file_labels fl JOIN labels l ON l.id=fl.label_id WHERE l.name_fold LIKE ? ESCAPE '\\'))".into());
                }
            }
            Some(k) if LabelKind::parse(k).is_some() => ors.push(label_match(LabelKind::parse(k), &t.values, &mut params)),
            Some("label" | "l" | "any") => ors.push(label_match(None, &t.values, &mut params)),
            Some("type" | "kind" | "is_a") => {
                for v in &t.values {
                    let kinds: Vec<&str> = match v.to_lowercase().as_str() {
                        "photo" | "photos" | "pic" | "still" => vec!["image", "raw"],
                        "media" => vec!["image", "raw", "video"],
                        other => vec![Kind::parse(other).ok_or_else(|| anyhow!("unknown type \"{other}\""))?.as_str()],
                    };
                    for k in kinds {
                        params.push(Value::Text(k.into()));
                        ors.push("f.kind=?".into());
                    }
                }
            }
            Some("ext" | "format") => {
                for v in &t.values {
                    params.push(Value::Text(v.trim_start_matches('.').to_lowercase()));
                    ors.push("f.ext=?".into());
                }
            }
            Some("year" | "date" | "on" | "y") => {
                for v in &t.values {
                    let (a, b) = date_range(v)?;
                    let mut parts = vec!["f.taken_at IS NOT NULL".to_string()];
                    if let Some(a) = a {
                        params.push(Value::Integer(a));
                        parts.push("f.taken_at>=?".into());
                    }
                    if let Some(b) = b {
                        params.push(Value::Integer(b));
                        parts.push("f.taken_at<?".into());
                    }
                    ors.push(format!("({})", parts.join(" AND ")));
                }
            }
            Some("before") => {
                let (a, _) = date_span(&t.values[0])?;
                params.push(Value::Integer(a));
                ors.push("f.taken_at<?".into());
            }
            Some("after" | "since") => {
                let (_, b) = date_span(&t.values[0])?;
                params.push(Value::Integer(b));
                ors.push("f.taken_at>=?".into());
            }
            Some("month" | "m") => {
                for v in &t.values {
                    let m = month_num(v).ok_or_else(|| anyhow!("bad month \"{v}\""))?;
                    params.push(Value::Text(format!("{m:02}")));
                    ors.push("strftime('%m', f.taken_at, 'unixepoch')=?".into());
                }
            }
            Some("camera" | "cam") => {
                for v in &t.values {
                    params.push(Value::Text(format!("%{}%", like_escape(&fold(v)))));
                    ors.push("fold(f.camera) LIKE ? ESCAPE '\\'".into());
                }
            }
            Some("path" | "folder" | "in" | "dir") => {
                for v in &t.values {
                    params.push(Value::Text(format!("%{}%", like_escape(&fold(v)))));
                    ors.push("fold(f.rel_path) LIKE ? ESCAPE '\\'".into());
                }
            }
            Some("was" | "from-path" | "oldpath") => {
                // the folder a file was in before re-filing (or still is)
                for v in &t.values {
                    params.push(Value::Text(format!("%{}%", like_escape(&fold(v)))));
                    ors.push("fold(COALESCE(f.orig_path, f.rel_path)) LIKE ? ESCAPE '\\'".into());
                }
            }
            Some("name" | "file" | "filename") => {
                for v in &t.values {
                    let fv = like_escape(&fold(v));
                    let pat = if fv.contains('*') { fv.replace('*', "%") } else { format!("%{fv}%") };
                    params.push(Value::Text(pat));
                    ors.push("fold(f.file_name) LIKE ? ESCAPE '\\'".into());
                }
            }
            Some("has") => {
                for v in &t.values {
                    ors.push(has_clause(v)?);
                }
            }
            Some("no" | "missing" | "without") => {
                negate = !negate;
                for v in &t.values {
                    ors.push(has_clause(v)?);
                }
            }
            Some("is") => {
                for v in &t.values {
                    match v.to_lowercase().as_str() {
                        "trashed" | "trash" | "deleted" => status = Status::Trashed,
                        "missing" => status = Status::Missing,
                        "all" | "any" => status = Status::All,
                        "dup" | "duplicate" | "dupe" => ors.push(
                            "f.hash IN (SELECT hash FROM files WHERE status='active' AND hash IS NOT NULL GROUP BY hash HAVING COUNT(*)>1)".into(),
                        ),
                        "untagged" | "unlabeled" | "unlabelled" | "new" => ors.push("f.id NOT IN (SELECT file_id FROM file_labels)".into()),
                        "portrait" | "vertical" => ors.push("f.height>f.width".into()),
                        "landscape" | "horizontal" => ors.push("f.width>f.height".into()),
                        "square" => ors.push("f.width=f.height".into()),
                        "media" => ors.push("f.kind IN ('image','raw','video')".into()),
                        "photo" | "image" => ors.push("f.kind IN ('image','raw')".into()),
                        "video" => ors.push("f.kind='video'".into()),
                        "compressed" => ors.push("f.compressed_at IS NOT NULL".into()),
                        "approx" | "approximate" | "circa" => ors.push("f.date_prec IN ('month','year','decade')".into()),
                        "reviewed" | "done" => ors.push("f.reviewed_at IS NOT NULL".into()),
                        "unreviewed" | "todo" => ors.push("f.reviewed_at IS NULL".into()),
                        "edited" => ors.push("f.edited_at IS NOT NULL".into()),
                        "scan" | "scanned" => ors.push("f.origin='scanner'".into()),
                        "pinned" | "located" => ors.push("(f.gps_src='manual' AND f.lat IS NOT NULL)".into()),
                        "uncompressed" => ors.push("(f.compressed_at IS NULL AND f.size>0 AND f.kind IN ('image','raw','video'))".into()),
                        "small" | "tiny" => ors.push("(f.width IS NOT NULL AND MAX(f.width,f.height)<400)".into()),
                        other => bail!("unknown is:{other}"),
                    }
                }
                if ors.is_empty() {
                    continue;
                }
            }
            Some("age" | "aged") => {
                for v in &t.values {
                    ors.push(age_clause(v, &age_people, &mut params)?);
                }
            }
            Some("tag" | "tags" | "rating" | "stars") => {
                bail!("tags and ratings are not part of this archive — use person:, place:, event: or notes (free words)")
            }
            Some("iso") => {
                for v in &t.values {
                    ors.push(num_clause("f.iso", v, &mut params)?);
                }
            }
            Some("f" | "aperture" | "fnumber") => {
                for v in &t.values {
                    ors.push(num_clause("f.fnumber", v, &mut params)?);
                }
            }
            Some("focal" | "mm") => {
                for v in &t.values {
                    ors.push(num_clause("f.focal", v, &mut params)?);
                }
            }
            Some("lens") => {
                for v in &t.values {
                    params.push(Value::Text(format!("%{}%", like_escape(&fold(v)))));
                    ors.push("fold(f.lens) LIKE ? ESCAPE '\\'".into());
                }
            }
            Some("codec") => {
                for v in &t.values {
                    params.push(Value::Text(v.to_lowercase()));
                    params.push(Value::Text(v.to_lowercase()));
                    ors.push("(f.vcodec=? OR f.acodec=?)".into());
                }
            }
            Some("origin" | "source" | "from") => {
                for v in &t.values {
                    let o = match v.to_lowercase().as_str() {
                        "wa" | "whatsapp" | "zap" => "whatsapp".to_string(),
                        "scan" | "scanned" | "scanner" => "scanner".to_string(),
                        "screenshot" | "print" | "screen" => "screenshot".to_string(),
                        "phone" | "cell" | "mobile" | "celular" => "phone".to_string(),
                        other => other.to_string(),
                    };
                    if !crate::model::ORIGINS.contains(&o.as_str()) {
                        bail!("unknown origin:{v} (try {})", crate::model::ORIGINS.join(", "));
                    }
                    params.push(Value::Text(o));
                    ors.push("f.origin=?".into());
                }
            }
            Some("size") => {
                for v in &t.values {
                    let (op, n) = comparison(v);
                    params.push(Value::Integer(parse_size(n)?));
                    ors.push(format!("f.size{op}?"));
                }
            }
            Some("width" | "w" | "height" | "h") => {
                let col = if matches!(key, Some("width" | "w")) { "width" } else { "height" };
                for v in &t.values {
                    let (op, n) = comparison(v);
                    params.push(Value::Integer(n.parse().map_err(|_| anyhow!("bad number \"{v}\""))?));
                    ors.push(format!("f.{col}{op}?"));
                }
            }
            Some("datesrc" | "datesource") => {
                for v in &t.values {
                    params.push(Value::Text(v.to_lowercase()));
                    ors.push("f.taken_src=?".into());
                }
            }
            Some("near") => {
                let nums: Vec<f64> = t.values.join("").split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if nums.len() < 2 {
                    bail!("near:lat,lon[,km] e.g. near:-12.97,-38.50,5");
                }
                let km = nums.get(2).copied().unwrap_or(1.0);
                let dlat = km / 111.0;
                let dlon = km / (111.0 * nums[0].to_radians().cos().abs().max(0.01));
                params.extend([nums[0] - dlat, nums[0] + dlat, nums[1] - dlon, nums[1] + dlon].map(Value::Real));
                ors.push("(f.lat BETWEEN ? AND ? AND f.lon BETWEEN ? AND ?)".into());
            }
            Some("bbox" | "box" | "area") => {
                let n: Vec<f64> = t.values.join("").split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if n.len() != 4 || n[0] > n[2] {
                    bail!("bbox:south,west,north,east e.g. bbox:-13.1,-38.6,-12.8,-38.3");
                }
                params.extend([n[0], n[2]].map(Value::Real));
                if n[1] <= n[3] {
                    params.extend([n[1], n[3]].map(Value::Real));
                    ors.push("(f.lat BETWEEN ? AND ? AND f.lon BETWEEN ? AND ?)".into());
                } else {
                    // crosses the 180° meridian
                    params.extend([n[1], n[3]].map(Value::Real));
                    ors.push("(f.lat BETWEEN ? AND ? AND (f.lon>=? OR f.lon<=?))".into());
                }
            }
            Some("id") => {
                for v in &t.values {
                    params.push(Value::Integer(v.parse().map_err(|_| anyhow!("bad id"))?));
                    ors.push("f.id=?".into());
                }
            }
            Some("root") => {
                for v in &t.values {
                    params.push(Value::Integer(v.parse().map_err(|_| anyhow!("bad root id"))?));
                    ors.push("f.root_id=?".into());
                }
            }
            Some("sort" | "order") => {
                let v = t.values[0].to_lowercase();
                let (desc, field) = match v.strip_prefix('-') { Some(r) => (true, r.to_string()), None => (t.negate, v.clone()) };
                let dir = if desc { "DESC" } else { "ASC" };
                order = match field.as_str() {
                    "date" | "taken" | "time" => format!("f.taken_at IS NULL, f.taken_at {dir}, f.id {dir}"),
                    "name" => format!("f.file_name COLLATE NOCASE {dir}"),
                    "path" => format!("f.rel_path COLLATE NOCASE {dir}"),
                    "size" => format!("f.size {dir}"),
                    "added" | "scanned" | "id" => format!("f.id {dir}"),
                    "random" | "shuffle" => "random()".into(),
                    other => bail!("unknown sort:{other} (date, name, path, size, added, random)"),
                };
                continue;
            }
            Some(other) => bail!(
                "unknown filter \"{other}:\" — try person, age, place, event, year, month, type, has, is, origin, camera, lens, iso, path, size, near, sort"
            ),
        }
        if ors.is_empty() {
            continue;
        }
        let clause = if ors.len() == 1 {
            ors.remove(0)
        } else {
            format!("({})", ors.join(" OR "))
        };
        wh.push(if negate {
            format!("NOT COALESCE({clause}, 0)")
        } else {
            clause
        });
    }
    match status {
        Status::Active => wh.insert(0, "f.status='active'".into()),
        Status::Trashed => wh.insert(0, "f.status='trashed'".into()),
        Status::Missing => wh.insert(0, "f.status='missing'".into()),
        Status::All => {}
    }
    if wh.is_empty() {
        wh.push("1".into());
    }
    Ok((
        Compiled {
            where_sql: wh.join(" AND "),
            params,
            order_sql: order,
        },
        status,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tokenizes() {
        let t = tokenize(r#"person:"Tia Ana" -tag:blurry praia person:mom|dad "natal 2008""#);
        assert_eq!(t.len(), 5);
        assert_eq!(
            t[0],
            Term {
                negate: false,
                key: Some("person".into()),
                values: vec!["Tia Ana".into()]
            }
        );
        assert_eq!(
            t[1],
            Term {
                negate: true,
                key: Some("tag".into()),
                values: vec!["blurry".into()]
            }
        );
        assert_eq!(t[2].key, None);
        assert_eq!(t[3].values, vec!["mom", "dad"]);
        assert_eq!(t[4].values, vec!["natal 2008"]);
    }
    #[test]
    fn dates() {
        let (a, b) = date_range("2008..2009").unwrap();
        assert_eq!(b.unwrap() - a.unwrap(), (366 + 365) * 86400);
        assert!(date_range("..2000").unwrap().0.is_none());
        assert_eq!(month_num("dezembro"), Some(12));
        assert_eq!(month_num("Feb"), Some(2));
    }
    #[test]
    fn compiles() {
        assert!(compile("person:mom year:2008 has:gps -is:dup size:>2mb sort:-size").is_ok());
        assert!(compile("tag:x").is_err() && compile("rating:3").is_err());
        let (c, _) = compile("origin:wa iso:100..400 f:2.8 is:unreviewed").unwrap();
        assert_eq!(c.params.len(), 5);
        assert!(compile("bogus:thing").is_err());
        let (c, _) = compile("person:\"Tia Ana\" age:3..6").unwrap();
        assert!(c.where_sql.contains("age_at"));
        assert_eq!(c.params.len(), 1 + 1 + 1 + 2); // label kind, name, age name, lo, hi
        assert!(compile("age:>=80").is_ok());
        let (c, _) = compile("bbox:-13.1,-38.6,-12.8,-38.3 is:pinned").unwrap();
        assert_eq!(c.params.len(), 4);
        assert!(compile("bbox:1,2,3").is_err());
        assert!(compile("age:old").is_err());
        let (_, st) = compile("is:trashed").unwrap();
        assert_eq!(st, Status::Trashed);
    }
}
