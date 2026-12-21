//! XMP sidecars, so your labels are readable by other software (digiKam,
//! Lightroom, darktable, Immich, PhotoPrism, Windows Explorer...) and never
//! locked inside this app.

use crate::db::Catalog;
use crate::model::{Label, LabelKind};
use anyhow::Result;
use std::collections::HashMap;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn gps(v: f64, pos: char, neg: char) -> String {
    let a = v.abs();
    let d = a.trunc();
    let m = (a - d) * 60.0;
    format!("{},{:.6}{}", d as i64, m, if v < 0.0 { neg } else { pos })
}

impl Catalog {
    /// Full path of a label ("Brasil|Bahia|Salvador").
    pub fn label_path(&self, l: &Label, cache: &mut HashMap<i64, (String, Option<i64>)>) -> Result<Vec<String>> {
        let mut path = vec![l.name.clone()];
        let mut cur = l.parent_id;
        let mut guard = 0;
        while let Some(id) = cur {
            guard += 1;
            if guard > 32 {
                break;
            }
            let entry = match cache.get(&id) {
                Some(e) => e.clone(),
                None => {
                    let e: (String, Option<i64>) = self.conn.query_row("SELECT name, parent_id FROM labels WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
                    cache.insert(id, e.clone());
                    e
                }
            };
            path.insert(0, entry.0);
            cur = entry.1;
        }
        Ok(path)
    }

    pub fn xmp_for(&self, file_id: i64) -> Result<String> {
        let d = self.file(file_id)?;
        let mut cache = HashMap::new();
        let mut subjects = vec![];
        let mut hier = vec![];
        let mut people = vec![];
        let mut events = vec![];
        let mut places = vec![];
        for l in &d.labels {
            let path = self.label_path(l, &mut cache)?;
            let top = match l.kind {
                LabelKind::Person => "People",
                LabelKind::Place => "Places",
                LabelKind::Event => "Events",
                LabelKind::Tag => "Tags",
            };
            hier.push(format!("{top}|{}", path.join("|")));
            subjects.push(l.name.clone());
            match l.kind {
                LabelKind::Person => people.push(l.name.clone()),
                LabelKind::Event => events.push(l.name.clone()),
                LabelKind::Place => places.push(path.join(", ")),
                LabelKind::Tag => {}
            }
        }
        let bag = |tag: &str, items: &[String]| -> String {
            if items.is_empty() {
                return String::new();
            }
            let lis: String = items.iter().map(|i| format!("      <rdf:li>{}</rdf:li>\n", esc(i))).collect();
            format!("   <{tag}>\n    <rdf:Bag>\n{lis}    </rdf:Bag>\n   </{tag}>\n")
        };
        let mut attrs = String::new();
        if d.summary.rating > 0 {
            attrs.push_str(&format!("\n    xmp:Rating=\"{}\"", d.summary.rating));
        }
        if let Some(t) = d.summary.taken_at {
            if let Some(dt) = chrono::DateTime::from_timestamp(t, 0) {
                let s = dt.format("%Y-%m-%dT%H:%M:%S");
                attrs.push_str(&format!("\n    photoshop:DateCreated=\"{s}\"\n    exif:DateTimeOriginal=\"{s}\""));
            }
        }
        if let (Some(lat), Some(lon)) = (d.lat, d.lon) {
            attrs.push_str(&format!("\n    exif:GPSLatitude=\"{}\"\n    exif:GPSLongitude=\"{}\"", gps(lat, 'N', 'S'), gps(lon, 'E', 'W')));
        }
        if let Some(e) = events.first() {
            attrs.push_str(&format!("\n    Iptc4xmpExt:Event=\"{}\"", esc(e)));
        }
        if let Some(p) = places.first() {
            attrs.push_str(&format!("\n    photoshop:City=\"{}\"", esc(p)));
        }
        if d.summary.favorite {
            attrs.push_str("\n    xmp:Label=\"Favorite\"");
        }
        let desc = d
            .notes
            .as_ref()
            .map(|n| format!("   <dc:description>\n    <rdf:Alt>\n     <rdf:li xml:lang=\"x-default\">{}</rdf:li>\n    </rdf:Alt>\n   </dc:description>\n", esc(n)))
            .unwrap_or_default();
        Ok(format!(
            r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Drive Organizer">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:exif="http://ns.adobe.com/exif/1.0/"
    xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/"
    xmlns:lr="http://ns.adobe.com/lightroom/1.0/"
    xmlns:digiKam="http://www.digikam.org/ns/1.0/"
    xmlns:Iptc4xmpExt="http://iptc.org/std/Iptc4xmpExt/2008-02-29/"{attrs}>
{}{}{}{}{desc}  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>
"#,
            bag("dc:subject", &subjects),
            bag("lr:hierarchicalSubject", &hier),
            bag("digiKam:TagsList", &hier.iter().map(|h| h.replace('|', "/")).collect::<Vec<_>>()),
            bag("Iptc4xmpExt:PersonInImage", &people),
        ))
    }
}
