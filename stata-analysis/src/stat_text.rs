use crate::site::{self, Site};
use stata_catalog::{LineMatch, Param, Status, normalize, slot_label};
use std::collections::BTreeMap;

pub fn display(lines: &[String]) -> Vec<Option<String>> {
    let mut shown = vec![None; lines.len()];
    let Some(site) = site::get() else {
        return shown;
    };
    let mut by_line: BTreeMap<usize, Vec<&LineMatch>> = BTreeMap::new();
    let matches = site.matcher.match_lines(lines);
    for found in &matches {
        if let [line] = found.indexes[..] {
            by_line.entry(line).or_default().push(found);
            continue;
        }
        let Some(text) = text_of(site, found) else {
            continue;
        };
        for (&line, part) in found.indexes.iter().zip(text.split('\n')) {
            shown[line] = Some(part.to_string());
        }
    }
    for (line, found) in by_line {
        let parts: Option<Vec<String>> = found.iter().map(|m| text_of(site, m)).collect();
        let Some(parts) = parts else {
            continue;
        };
        let read = normalize(&lines[line]);
        let (slot, rest) =
            slot_label(&read).map_or((String::new(), read.as_str()), |(label, rest)| {
                (
                    label[..1].to_string() + &label[1..].to_lowercase() + ": ",
                    rest,
                )
            });
        let split = found.iter().any(|m| m.slot.is_some());
        let comma = if split && rest.ends_with(',') {
            ","
        } else {
            ""
        };
        shown[line] = Some(slot + &parts.join(", ") + comma);
    }
    shown
}

pub fn text_of(site: &Site, found: &LineMatch) -> Option<String> {
    if !matches!(found.status, Status::Ok | Status::Corrected) {
        return None;
    }
    let text = &site.template(found.template.as_ref()?)?.text;
    let mut out = String::with_capacity(text.len() + 8);
    let mut rest = text.as_str();
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let close = open + rest[open..].find('}')?;
        let name = &rest[open + 1..close];
        if let Some(v) = found.values.get(name) {
            out.push_str(&v.unsigned_abs().to_string());
        } else {
            let key = match found.params.get(name)? {
                Param::One(key) => key,
                Param::Shared(keys) => keys.first()?,
            };
            let dictionary = match name {
                "skill" => "skills",
                "monster" => "monsters",
                _ => return None,
            };
            out.push_str(site.name(dictionary, key)?);
        }
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    Some(out)
}
