//! Shared request shaping for the Windows overlay and the Linux companion.

pub mod listing;

use regex::Regex;
use stata_analysis::D2Item;
use stata_analysis::filler::{Kind, Socketable};
use stata_analysis::site;
use stata_catalog::normalize;
use stata_client::{PriceItem, SocketedRolls};
use std::collections::BTreeMap;
use std::sync::OnceLock;

fn flags_of(lines: &[String]) -> (bool, bool, u32) {
    let ethereal = lines.iter().any(|l| l.starts_with("ETHEREAL ("));
    let unidentified = lines.iter().any(|l| l == "UNIDENTIFIED");
    (ethereal, unidentified, sockets_in(lines))
}

fn sockets_in(lines: &[String]) -> u32 {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^SOCKETED \((\d+)\)$").unwrap());
    lines
        .iter()
        .find_map(|l| re.captures(l).and_then(|c| c[1].parse().ok()))
        .unwrap_or(0)
}

pub fn item_block(item: &D2Item, template_id: Option<u32>, lines: &[String]) -> Option<PriceItem> {
    let white_base = item.rarity == "Normal" && item.base_item.is_some();
    let gear_base = white_base && is_gear_base(item);
    let template_id = template_id.filter(|_| !white_base);
    if template_id.is_none() && !gear_base {
        return None;
    }
    Some(block(item, template_id, lines))
}

pub fn market_block(item: &D2Item, lines: &[String]) -> Option<PriceItem> {
    let affixed = matches!(item.rarity.as_str(), "Magic" | "Rare" | "Crafted");
    (affixed && item.base_item.is_some()).then(|| block(item, None, lines))
}

fn block(item: &D2Item, template_id: Option<u32>, lines: &[String]) -> PriceItem {
    let plain = item.without_filler();
    let copy = plain.as_ref().unwrap_or(item);
    let (ethereal, unidentified, sockets) = flags_of(lines);
    let (socketed, socketed_rolls) = fillers(item);
    PriceItem {
        template_id,
        catalog_id: item.catalog_id.clone(),
        name: copy.name.clone(),
        rarity: copy.rarity.clone(),
        base: copy.base_item.clone(),
        stats: copy.stats.clone(),
        defense: copy.defense,
        ethereal,
        unidentified,
        sockets,
        socketed,
        socketed_rolls,
    }
}

pub(crate) fn fillers(item: &D2Item) -> (Option<Vec<String>>, Option<Vec<Option<SocketedRolls>>>) {
    if !matches!(item.rarity.as_str(), "Unique" | "Set") {
        return (None, None);
    }
    let Some(ids) = socketed_ids(item) else {
        return (None, None);
    };
    let socketables = item.filler.as_ref().map_or(&[][..], |f| f.socketables());
    let rolls: Vec<Option<SocketedRolls>> = socketables
        .iter()
        .map(|s| socketed_rolls(item, s))
        .collect();
    let rolls = (rolls.len() == ids.len() && rolls.iter().any(Option::is_some)).then_some(rolls);
    (Some(ids), rolls)
}

fn socketed_rolls(item: &D2Item, socketable: &Socketable) -> Option<SocketedRolls> {
    let mut rolls = SocketedRolls::default();
    match socketable.kind {
        Kind::Facet => {
            let attributes = facet_attributes(item, socketable);
            let (element, trigger) = facet_named(&socketable.name).unzip();
            rolls.element = attributes.get("element").cloned().or(element);
            rolls.trigger = attributes.get("trigger").cloned().or(trigger);
        }
        Kind::UniqueJewel => {}
        Kind::Rune | Kind::Gem | Kind::Jewel => return None,
    }
    for (line, roll) in socketable.lines.iter().zip(&socketable.rolls) {
        let (Some(text), Some(roll)) = (item.stats.get(*line), roll) else {
            continue;
        };
        let text = stata_catalog::normalize(text);
        if text.contains("TO ENEMY ") && text.ends_with(" RESISTANCE") {
            rolls.enemy_resistance = Some(roll.value);
        } else if text.ends_with(" SKILL DAMAGE") {
            rolls.skill_damage = Some(roll.value);
        }
    }
    (!rolls.is_empty()).then_some(rolls)
}

fn facet_named(name: &str) -> Option<(String, String)> {
    let (element, trigger) = name.strip_prefix("Rainbow Facet: ")?.split_once(' ')?;
    let element = element.to_ascii_lowercase();
    let trigger = trigger.to_ascii_lowercase();
    let known = matches!(element.as_str(), "fire" | "cold" | "lightning" | "poison")
        && matches!(trigger.as_str(), "death" | "level-up");
    known.then_some((element, trigger))
}

fn is_gear_base(item: &D2Item) -> bool {
    let Some(base) = item
        .base_item
        .as_deref()
        .and_then(|name| site::get()?.base_named(name))
    else {
        return false;
    };
    let gear = base.types.iter().any(|t| t == "weap" || t == "armo");
    let name = stata_catalog::normalize(&item.name);
    let base_name = stata_catalog::normalize(&base.name);
    gear && (name == base_name || name.ends_with(&format!(" {base_name}")))
}

pub const JEWEL_BASE: &str = "base:jew";

pub fn socketed_ids(item: &D2Item) -> Option<Vec<String>> {
    let filler = item.filler.as_ref()?;
    let Some(filled) = &filler.filled else {
        return Some(Vec::new());
    };
    let named = &filled.socketables;
    if named.is_empty() || named.len() > filler.sockets as usize {
        return None;
    }
    (named.iter())
        .map(|s| match s.kind {
            Kind::Jewel => Some(JEWEL_BASE.to_string()),
            _ => s.catalog_id.clone(),
        })
        .collect()
}

pub fn facet_attributes(item: &D2Item, facet: &Socketable) -> BTreeMap<String, String> {
    let filled = item.filler.as_ref().and_then(|f| f.filled.as_ref());
    let (Some(site), Some(filled), Some(id), Kind::Facet) =
        (site::get(), filled, facet.catalog_id.as_deref(), facet.kind)
    else {
        return BTreeMap::new();
    };
    let added = (filled.added.iter())
        .filter(|a| a.by == facet.name && a.own_range.is_none())
        .map(|a| a.line);
    let lines: Vec<String> = (facet.lines.iter().copied().chain(added))
        .filter_map(|i| item.stats.get(i).map(|s| normalize(s)))
        .collect();
    let matches = site.matcher.match_lines(&lines);
    let templates: Vec<&str> = matches
        .iter()
        .filter_map(|m| m.template.as_deref())
        .collect();
    site.attributes(Some(id), None, None, &templates)
}

pub fn misc_id(site: &site::Site, name: &str) -> Option<String> {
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
