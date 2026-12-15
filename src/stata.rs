use crate::catalog;
use crate::filler::{Filled, Kind, Socketable};
use crate::looks;
use crate::pipeline::{Capture, D2Item, TextColor};
use crate::realm::Realm;
use crate::site::{self, Site};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use stata_catalog::{LineMatch, Param, Status, normalize};
use stata_client::{Item, Line, LineBox};

fn color_name(color: Option<TextColor>) -> String {
    color.map_or_else(|| "mixed".to_string(), |c| format!("{c:?}"))
}

pub fn item(capture: &Capture, shown: &D2Item, realm: Realm) -> Item {
    Item {
        overlay_version: env!("CARGO_PKG_VERSION").into(),
        parse: parse(shown),
        look: None,
        look_score: None,
        economy: realm.economy(),
        lines: (capture.lines.iter())
            .map(|line| {
                let (x, y, w, h) = line.bbox;
                Line {
                    raw: line.text.clone(),
                    color: color_name(line.color),
                    bounds: LineBox { x, y, w, h },
                }
            })
            .collect(),
        capture: capture.record.as_ref().and_then(crate::capture_record::Record::json),
    }
}

pub fn read_report(
    report: stata_client::Report,
    capture: &Capture,
    ocr_input: &[u8],
) -> Result<stata_client::ReadReport, String> {
    let hdr = capture.record.as_ref().and_then(|record| record.hdr) == Some(true);
    let screen_crop = hdr.then(|| screen_png(capture)).transpose()?;
    Ok(stata_client::ReadReport::new(report, ocr_input.to_vec(), screen_crop))
}

fn screen_png(capture: &Capture) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    let rgb = image::DynamicImage::ImageRgba8(capture.crop.clone()).to_rgb8();
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(rgb.as_raw(), rgb.width(), rgb.height(), image::ColorType::Rgb8)
        .map_err(|e| format!("the screen's crop as PNG: {e}"))?;
    Ok(png)
}

pub fn has_unknown_lines(item: &Item) -> bool {
    item.parse["unmatched"].as_array().is_some_and(|lines| !lines.is_empty())
}

pub fn set_look(item: &mut Item, capture: &Capture, looks: &stata_client::Looks) {
    let Some(patch) = &capture.item_patch else {
        return;
    };
    let Some((key, base)) = looks::looks_for(&item.parse, looks) else {
        return;
    };
    let started = std::time::Instant::now();
    let Some(found) = looks::match_look(patch, base) else {
        return;
    };
    println!(
        "[Look] {} look {} (score {:.2}, {} art, fits {}) in {} ms",
        key,
        found.look.map_or("unsure".to_string(), |l| l.to_string()),
        found.score,
        found.graphics,
        (found.fits.iter())
            .map(|f| format!("{f:.2}"))
            .collect::<Vec<_>>()
            .join(" "),
        started.elapsed().as_millis()
    );
    item.look = found.look;
    item.look_score = Some(found.score);
}

fn parse(item: &D2Item) -> Value {
    let rolls: Vec<Value> = (item.rolls.iter())
        .map(|roll| match roll {
            Some(r) => json!({ "value": r.value, "min": r.min, "max": r.max }),
            None => Value::Null,
        })
        .collect();
    let name = match (&item.base_item, item.catalog_id.is_some() && item.unidentified()) {
        (Some(base), true) => base,
        _ => &item.name,
    };
    let mut parse = json!({
        "name": name,
        "rarity": item.rarity,
        "baseName": item.base_item,
        "requiredLevel": item.required_level,
        "defense": item.defense,
        "damage": item.damage,
        "speed": item.speed,
        "maxSockets": item.max_sockets,
        "stats": item.stats,
        "rolls": rolls,
    });
    if let (Some(site), Value::Object(fields)) = (site::get(), &mut parse) {
        fields.extend(catalog_parse(site, item));
    }
    parse
}

fn misc_id(site: &Site, name: &str) -> Option<String> {
    let name = normalize(name);
    (site.items().iter())
        .find(|i| i.kind == "misc" && normalize(&i.name) == name)
        .map(|i| i.id.clone())
}

pub fn currency_id(item: &D2Item) -> Option<String> {
    let id = match &item.catalog_id {
        Some(id) => Some(id.clone()),
        None => misc_id(site::get()?, &item.name),
    };
    id.filter(|id| id.starts_with("misc:"))
}

fn catalog_parse(site: &Site, item: &D2Item) -> Map<String, Value> {
    let unidentified = item.unidentified();
    let known = (item.catalog_id.as_deref())
        .filter(|_| !unidentified)
        .and_then(catalog::known);
    let mut ethereal = false;
    let mut sockets = 0;
    let mut properties = Vec::new();
    let mut stat_of = Vec::new();
    for (i, stat) in item.stats.iter().enumerate() {
        let line = normalize(stat);
        if line == "ETHEREAL (CANNOT BE REPAIRED)" {
            ethereal = true;
        } else if line == "UNIDENTIFIED" {
        } else if let Some(n) = (line.strip_prefix("SOCKETED ("))
            .and_then(|rest| rest.strip_suffix(')'))
            .and_then(|n| n.parse().ok())
        {
            sockets = n;
        } else {
            properties.push(line);
            stat_of.push(i);
        }
    }

    let id = known.map(|k| k.catalog_id.clone()).or_else(|| misc_id(site, &item.name));
    let quality = quality(item, id.as_deref());
    let base = match known.and_then(|k| site.item(&k.catalog_id)) {
        Some(catalog_item) if catalog_item.base.is_some() => catalog_item.base.clone(),
        _ if quality == Some("misc") => None,
        _ => (item.base_item.as_deref())
            .and_then(|name| site.base_named(name))
            .map(|base| base.id.clone()),
    };

    let matches = site.matcher.match_lines(&properties);
    let on_item = known.map(|k| k.on_item(&properties, item.base_item.as_deref()));
    let from_below = sockets > 0 && matches!(quality, Some("unique" | "set"));
    let (socketed, marks) = socketed(site, item, sockets, &matches, &stat_of);
    let mut lines = Vec::new();
    let mut unmatched = Vec::new();
    let mut charges = Vec::new();
    for (found, marks) in matches.iter().zip(marks) {
        let raw = (found.indexes.iter())
            .map(|&i| properties[i].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let status = match found.status {
            Status::Unknown => {
                unmatched.push(raw.clone());
                "unknown"
            }
            _ if out_of_range(on_item.as_deref(), found, from_below) => "out-of-range",
            Status::Ok => "ok",
            Status::Corrected => "corrected",
        };
        if found.template.as_deref() == Some("stat:item_charged_skill") {
            charges.push(json!({
                "skill": param_key(found.params.get("skill")),
                "current": found.values.get("charges"),
                "max": found.values.get("maxCharges"),
            }));
        }
        let mut line = json!({
            "raw": raw,
            "template": found.template,
            "values": found.values,
            "params": (found.params.iter())
                .map(|(name, param)| (name.clone(), param_key(Some(param))))
                .collect::<Map<String, Value>>(),
            "status": status,
        });
        if let Some(slot) = found.slot {
            line["slot"] = json!(slot);
        }
        if !marks.filler.is_empty() {
            line["filler"] = json!(marks.filler);
        }
        if let Some(own) = marks.own {
            line["own"] = own;
        }
        lines.push(line);
    }
    let templates: Vec<&str> = (matches.iter())
        .filter_map(|m| m.template.as_deref())
        .collect();

    let mut parse = Map::new();
    parse.insert("catalogVersion".into(), json!(site.version));
    parse.insert("item".into(), json!(id));
    parse.insert("base".into(), json!(base));
    parse.insert("quality".into(), json!(quality));
    parse.insert("ethereal".into(), json!(ethereal));
    parse.insert("sockets".into(), json!(sockets));
    parse.insert("socketed".into(), Value::Array(socketed));
    let attributes = site.attributes(id.as_deref(), base.as_deref(), quality, &templates);
    parse.insert("attributes".into(), json!(attributes));
    parse.insert("lines".into(), Value::Array(lines));
    parse.insert("charges".into(), Value::Array(charges));
    parse.insert("unmatched".into(), json!(unmatched));
    parse
}

use stata_quote::JEWEL_BASE;
pub use stata_quote::{facet_attributes, socketed_ids};

#[derive(Clone, Default)]
struct Marks {
    filler: Vec<usize>,
    own: Option<Value>,
}

fn socketed(
    site: &Site,
    item: &D2Item,
    sockets: usize,
    matches: &[LineMatch],
    stat_of: &[usize],
) -> (Vec<Value>, Vec<Marks>) {
    let none = || (Vec::new(), vec![Marks::default(); matches.len()]);
    let Some(filled) = item.filler.as_ref().and_then(|f| f.filled.as_ref()) else {
        return none();
    };
    let mut named: Vec<(&Socketable, Vec<usize>)> = (filled.socketables.iter())
        .map(|s| {
            let added = (filled.added.iter())
                .filter(|a| a.by == s.name && a.own_range.is_none())
                .map(|a| a.line);
            (s, s.lines.iter().copied().chain(added).collect())
        })
        .collect();
    named.sort_by_key(|(_, lines)| lines.iter().min().copied().unwrap_or(usize::MAX));

    let marks: Vec<Marks> = (matches.iter())
        .map(|found| {
            let stats: Vec<usize> = found.indexes.iter().map(|&i| stat_of[i]).collect();
            let filler: Vec<usize> = (named.iter().enumerate())
                .filter(|(_, (_, lines))| stats.iter().any(|i| lines.contains(i)))
                .map(|(n, _)| n)
                .collect();
            let own = (!filler.is_empty())
                .then(|| own_values(filled, found, &stats))
                .flatten();
            Marks { filler, own }
        })
        .collect();

    let mut entries = Vec::new();
    for (n, (socketable, _)) in named.iter().enumerate() {
        let id = match (socketable.kind, socketable.catalog_id.as_deref()) {
            (Kind::Jewel, _) => JEWEL_BASE,
            (_, Some(id)) => id,
            (_, None) => return none(),
        };
        let own_lines: Vec<&LineMatch> = (matches.iter().zip(&marks))
            .filter(|(_, marks)| marks.filler.contains(&n))
            .map(|(found, _)| found)
            .collect();
        if own_lines.is_empty() {
            return none();
        }
        let attributes = if socketable.kind == Kind::Facet {
            let templates: Vec<&str> = (own_lines.iter())
                .filter_map(|found| found.template.as_deref())
                .collect();
            let attributes = site.attributes(Some(id), None, None, &templates);
            if !(attributes.contains_key("element") && attributes.contains_key("trigger")) {
                return none();
            }
            attributes
        } else {
            BTreeMap::new()
        };
        entries.push(json!({ "item": id, "attributes": attributes }));
    }
    if entries.len() > sockets {
        return none();
    }
    (entries, marks)
}

fn own_values(filled: &Filled, found: &LineMatch, stats: &[usize]) -> Option<Value> {
    let mut values = found.values.iter();
    let (&[stat], Some((key, &total)), None) = (stats, values.next(), values.next()) else {
        return None;
    };
    let added = (filled.added.iter())
        .find(|a| a.line == stat)
        .filter(|a| a.own_range.is_none())?;
    let own = i64::from(added.own);
    (total - own == i64::from(added.amount)).then(|| json!({ key.as_str(): own }))
}

fn param_key(param: Option<&Param>) -> Value {
    match param {
        Some(Param::One(key)) => json!(key),
        Some(Param::Shared(keys)) => json!(keys.first()),
        None => Value::Null,
    }
}

fn out_of_range(on_item: Option<&[catalog::OnItem]>, found: &LineMatch, from_below: bool) -> bool {
    let (Some(on_item), &[i]) = (on_item, &found.indexes[..]) else {
        return false;
    };
    let line = on_item[i];
    match line.roll {
        _ if !line.found => !from_below,
        Some(roll) => roll.value < roll.min || (roll.value > roll.max && !from_below),
        None => false,
    }
}

fn quality(item: &D2Item, id: Option<&str>) -> Option<&'static str> {
    if id.is_some_and(|id| id.starts_with("misc:")) {
        return Some("misc");
    }
    let name = normalize(&item.name);
    Some(match item.rarity.as_str() {
        "Unique" => "unique",
        "Set" => "set",
        "Runeword" => "runeword",
        "Rune" | "Misc" => "misc",
        "Magic" => "magic",
        "Rare" => "rare",
        "Crafted" => "crafted",
        "Normal" if name.starts_with("SUPERIOR ") => "superior",
        "Normal"
            if ["LOW QUALITY ", "CRUDE ", "DAMAGED ", "CRACKED "]
                .iter()
                .any(|prefix| name.starts_with(prefix)) =>
        {
            "lowQuality"
        }
        "Normal" => "normal",
        _ => return None,
    })
}
