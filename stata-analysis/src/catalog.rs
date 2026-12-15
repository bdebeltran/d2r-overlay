use crate::site::{self, Site};
use regex::Regex;
use serde::Deserialize;
use stata_catalog::catalog::{Item, ItemLine, Lines, ParamKeys};
use stata_catalog::{LineMatch, Param, Status};
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

const NAME_LINES: usize = 3;

#[derive(Debug, Default)]
pub struct KnownItem {
    pub name: String,
    pub rarity: String,
    pub id: Option<u32>,
    pub catalog_id: String,
    pub base: Option<String>,
    pub runes: Vec<String>,
    pub variant: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct LegacyRow {
    name: String,
    rarity: String,
    #[serde(default)]
    id: Option<u32>,
}

const FACET_ROWS: [(u32, &str, &str); 8] = [
    (392, "lightning", "death"),
    (393, "cold", "death"),
    (394, "fire", "death"),
    (395, "poison", "death"),
    (396, "lightning", "level-up"),
    (397, "cold", "level-up"),
    (398, "fire", "level-up"),
    (399, "poison", "level-up"),
];

fn row_variant(id: Option<u32>) -> BTreeMap<String, String> {
    (FACET_ROWS.iter())
        .find(|(row, _, _)| id == Some(*row))
        .map(|&(_, element, trigger)| {
            BTreeMap::from([
                ("element".to_string(), element.to_string()),
                ("trigger".to_string(), trigger.to_string()),
            ])
        })
        .unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct StatRoll {
    pub value: u32,
    pub min: u32,
    pub max: u32,
    pub span: (usize, usize),
    pub best: Option<BestTier>,
}

impl StatRoll {
    pub fn higher_tier(&self) -> Option<BestTier> {
        self.best.filter(|best| best.max > self.max)
    }

    pub fn top_tier(&self) -> bool {
        self.best.is_some_and(|best| best.max <= self.max) && !self.fixed()
    }

    pub fn fixed(&self) -> bool {
        self.min == self.max
            && self
                .best
                .is_none_or(|b| (b.min, b.max) == (self.min, self.max))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct BestTier {
    pub min: u32,
    pub max: u32,
    pub lowest: u32,
    pub affix: &'static str,
    pub rolled_as: &'static str,
}

pub fn range_text(min: u32, max: u32) -> String {
    if min == max {
        min.to_string()
    } else {
        format!("{}-{}", min, max)
    }
}

pub(crate) fn value_span(line: &str, start: usize, end: usize) -> (usize, usize) {
    let before = &line[..start];
    let ranged =
        before.ends_with('-') && before[..before.len() - 1].ends_with(|c: char| c.is_ascii_digit());
    let start = if before.ends_with(['+', '-']) && !ranged {
        start - 1
    } else {
        start
    };
    let end = if line[end..].starts_with('%') {
        end + 1
    } else {
        end
    };
    (start, end)
}

const CLASS_TAB: &str = "[Class Skill Tab] Skills";

const CLASS_TAB_PATTERN: &str = r"(?:.+?\s+Skills|Curses|Defensive\s+Auras|Offensive\s+Auras|Martial\s+Arts|Masteries|Shadow\s+Disciplines|Traps|Warcries)\s+\(\w+\s+Only\)";

pub(crate) fn line_pattern(text: &str) -> Regex {
    let mut pattern = String::from(r"(?i)^[+-]?");
    let mut rest = text.trim().trim_start_matches(['+', '-']);
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix(CLASS_TAB) {
            pattern.push_str(CLASS_TAB_PATTERN);
            rest = after;
            continue;
        }
        if c == '#' {
            pattern.push_str(r"(\d+)");
        } else if c == '[' && rest.contains(']') {
            pattern.push_str(".+?");
            rest = &rest[rest.find(']').unwrap()..];
        } else if c.is_whitespace() {
            pattern.push_str(r"\s+");
            rest = rest.trim_start();
            continue;
        } else {
            pattern.push_str(&regex::escape(&c.to_string()));
        }
        rest = &rest[c.len_utf8()..];
    }
    pattern.push('$');
    Regex::new(&pattern).expect("range texts make valid patterns")
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct CatalogLine<'a> {
    pub(crate) template: &'a str,
    pub(crate) fixed: &'a BTreeMap<String, i64>,
    pub(crate) range: &'a BTreeMap<String, [i64; 2]>,
    pub(crate) params: &'a BTreeMap<String, ParamKeys>,
}

pub(crate) fn flatten<'a>(lines: &'a [ItemLine], out: &mut Vec<CatalogLine<'a>>) {
    for line in lines {
        match line {
            ItemLine::Choice { one_of } => {
                for option in one_of {
                    flatten(option, out);
                }
            }
            ItemLine::Line {
                template,
                fixed,
                range,
                params,
            } => out.push(CatalogLine {
                template,
                fixed,
                range,
                params,
            }),
        }
    }
}

pub fn runeword_slot(site: &Site, base: &str) -> Option<&'static str> {
    let types = &site.base_named(base)?.types;
    Some(if types.iter().any(|t| t == "weap") {
        "weapon"
    } else if types.iter().any(|t| t == "shld") {
        "shield"
    } else {
        "armor"
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OnItem {
    pub found: bool,
    pub roll: Option<StatRoll>,
}

impl KnownItem {
    fn catalog_lines<'s>(
        &self,
        site: &'s Site,
        base: Option<&str>,
        matched: &[&str],
    ) -> Vec<CatalogLine<'s>> {
        let Some(item) = site.item(&self.catalog_id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        match &item.lines {
            Some(Lines::List(lines)) => flatten(lines, &mut out),
            Some(Lines::ByType(by_type)) => {
                let slot = base.and_then(|base| runeword_slot(site, base));
                let lines = slot.and_then(|slot| by_type.get(slot)).or_else(|| {
                    by_type.values().max_by_key(|lines| {
                        let mut flat = Vec::new();
                        flatten(lines, &mut flat);
                        (flat.iter())
                            .filter(|l| matched.contains(&l.template))
                            .count()
                    })
                });
                if let Some(lines) = lines {
                    flatten(lines, &mut out);
                }
            }
            None => {}
        }
        out
    }

    pub fn on_item(&self, lines: &[String], base: Option<&str>) -> Vec<OnItem> {
        let mut out = vec![OnItem::default(); lines.len()];
        let Some(site) = site::get() else {
            return out;
        };
        let matches = site.matcher.match_lines(lines);
        let templates: Vec<&str> = (matches.iter())
            .filter_map(|m| m.template.as_deref())
            .collect();
        let candidates = self.catalog_lines(site, base, &templates);
        let mut used = vec![false; candidates.len()];
        let mut per_line = vec![0; lines.len()];
        for found in &matches {
            for &i in &found.indexes {
                per_line[i] += 1;
            }
        }
        for found in &matches {
            let [i] = found.indexes[..] else {
                continue;
            };
            if per_line[i] != 1 || !matches!(found.status, Status::Ok | Status::Corrected) {
                continue;
            }
            let Some(template) = found.template.as_deref() else {
                continue;
            };
            let Some(at) = (0..candidates.len()).find(|&k| {
                !used[k] && candidates[k].template == template && params_fit(&candidates[k], found)
            }) else {
                continue;
            };
            used[at] = true;
            out[i] = OnItem {
                found: true,
                roll: roll(site, &candidates[at], found, &lines[i]),
            };
        }
        if let Some((low, high)) = self.socket_range(site) {
            for (i, line) in lines.iter().enumerate() {
                if !stata_catalog::normalize(line).starts_with("SOCKETED (") {
                    continue;
                }
                let Some(&(start, end)) = digit_runs(line).first() else {
                    continue;
                };
                out[i].roll = Some(StatRoll {
                    value: line[start..end].parse().unwrap_or(0),
                    min: u32::try_from(low).unwrap_or(0),
                    max: u32::try_from(high).unwrap_or(0),
                    span: value_span(line, start, end),
                    best: None,
                });
                break;
            }
        }
        out
    }

    pub fn set_bonuses_at_end(&self, lines: &[String], in_doubt: usize) -> usize {
        let Some(site) = site::get() else {
            return 0;
        };
        let Some(item) = site.item(&self.catalog_id) else {
            return 0;
        };
        let mut bonuses = Vec::new();
        for tier in &item.tiers {
            flatten(&tier.lines, &mut bonuses);
        }
        if let Some(set) = item.set.as_deref().and_then(|set| site.item(set)) {
            for tier in &set.partial {
                flatten(&tier.lines, &mut bonuses);
            }
            flatten(&set.full, &mut bonuses);
        }
        if bonuses.is_empty() {
            return 0;
        }
        let own = self.on_item(lines, None);
        let matches = site.matcher.match_lines(lines);
        let templates: Vec<&str> = (matches.iter())
            .filter_map(|m| m.template.as_deref())
            .collect();
        let own_lines = self.catalog_lines(site, None, &templates);
        let reads = |line: &CatalogLine, found: &LineMatch| {
            found.template.as_deref() == Some(line.template)
                && params_fit(line, found)
                && values_fit(line, found)
        };
        let is_bonus = |i: usize| {
            (matches.iter())
                .filter(|found| found.indexes == [i])
                .filter(|found| matches!(found.status, Status::Ok | Status::Corrected))
                .any(|found| {
                    bonuses.iter().any(|bonus| reads(bonus, found))
                        && !(own[i].found && own_lines.iter().any(|line| reads(line, found)))
                })
        };
        let from = lines.len() - in_doubt.min(lines.len());
        (from..lines.len()).rev().take_while(|&i| is_bonus(i)).count()
    }

    fn socket_range(&self, site: &Site) -> Option<(u64, u64)> {
        (site.item(&self.catalog_id))
            .and_then(|item| item.sockets)
            .map(|[low, high]| (low.unsigned_abs(), high.unsigned_abs()))
            .filter(|(low, high)| low < high)
    }

    pub fn rarity_label(&self) -> &'static str {
        match self.rarity.as_str() {
            "unique" => "Unique",
            "set" => "Set",
            "runeword" => "Runeword",
            _ => "Rune",
        }
    }
}

pub(crate) fn params_fit(line: &CatalogLine, found: &LineMatch) -> bool {
    line.params.iter().all(|(name, keys)| {
        let read: Vec<&String> = match found.params.get(name) {
            Some(Param::One(key)) => vec![key],
            Some(Param::Shared(keys)) => keys.iter().collect(),
            None => return true,
        };
        read.iter().any(|key| {
            key.parse::<i64>().is_ok_and(|key| match keys {
                ParamKeys::One(one) => *one == key,
                ParamKeys::Any(any) => any.contains(&key),
            })
        })
    })
}

fn values_fit(line: &CatalogLine, found: &LineMatch) -> bool {
    found.values.iter().all(|(name, value)| {
        match (line.fixed.get(name), line.range.get(name)) {
            (Some(fixed), _) => fixed == value,
            (None, Some(&[low, high])) => (low.min(high)..=low.max(high)).contains(value),
            (None, None) => true,
        }
    })
}

fn roll(site: &Site, line: &CatalogLine, found: &LineMatch, text: &str) -> Option<StatRoll> {
    let template = site.template(line.template)?;
    if template.per_level.is_some() {
        return None;
    }
    let name = (template.values.iter().rev()).find(|v| line.range.contains_key(*v))?;
    let [low, high] = line.range[name];
    let (low, high) = (low.unsigned_abs(), high.unsigned_abs());
    let value = found.values.get(name)?.unsigned_abs();
    let (start, end) = number_at(text, &template.text, &template.values, name, value)?;
    Some(StatRoll {
        value: u32::try_from(value).ok()?,
        min: u32::try_from(low.min(high)).ok()?,
        max: u32::try_from(low.max(high)).ok()?,
        span: value_span(text, start, end),
        best: None,
    })
}

fn number_at(
    line: &str,
    text: &str,
    values: &[String],
    name: &str,
    value: u64,
) -> Option<(usize, usize)> {
    let numbers = digit_runs(line);
    let mut places: Vec<Option<&str>> = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '{'
            && let Some(close) = rest.find('}')
        {
            let placeholder = &rest[1..close];
            if values.iter().any(|v| v == placeholder) {
                places.push(Some(placeholder));
            }
            rest = &rest[close + 1..];
        } else if c.is_ascii_digit() {
            places.push(None);
            rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        } else {
            rest = &rest[c.len_utf8()..];
        }
    }
    if numbers.len() == places.len() {
        let k = places.iter().position(|p| *p == Some(name))?;
        return Some(numbers[k]);
    }
    (numbers.into_iter()).find(|&(start, end)| line[start..end].parse() == Ok(value))
}

fn digit_runs(text: &str) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        match (c.is_ascii_digit(), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                runs.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        runs.push((s, text.len()));
    }
    runs
}

fn rarity_of(item: &Item) -> Option<&'static str> {
    match item.kind.as_str() {
        "unique" => Some("unique"),
        "setitem" => Some("set"),
        "runeword" => Some("runeword"),
        "misc" if item.id.starts_with("misc:rune-") => Some("rune"),
        _ => None,
    }
}

fn legacy_rows() -> Vec<LegacyRow> {
    #[derive(Deserialize)]
    struct NameList {
        items: Vec<LegacyRow>,
    }
    serde_json::from_str::<NameList>(include_str!("../../data/item_names.json"))
        .expect("data/item_names.json is valid")
        .items
}

fn known_items(site: &Site, legacy: &[LegacyRow]) -> Vec<KnownItem> {
    let mut by_name: HashMap<(&str, Vec<u8>), Vec<&LegacyRow>> = HashMap::new();
    for row in legacy {
        let key = (row.rarity.as_str(), normalize(&row.name));
        by_name.entry(key).or_default().push(row);
    }
    let mut known = Vec::new();
    for item in site.items() {
        let Some(rarity) = rarity_of(item) else {
            continue;
        };
        let base = (item.base.as_deref())
            .and_then(|base| site.item(base))
            .map(|base| base.name.clone());
        let runes: Vec<String> = (item.runes.iter())
            .filter_map(|rune| site.item(rune))
            .map(|rune| {
                let name = rune.name.as_str();
                name.strip_suffix(" Rune").unwrap_or(name).to_string()
            })
            .collect();
        let rows = (by_name.get(&(rarity, normalize(&item.name))))
            .cloned()
            .unwrap_or_default();
        let entry = |row: Option<&LegacyRow>| KnownItem {
            name: item.name.clone(),
            rarity: rarity.to_string(),
            id: row.and_then(|r| r.id),
            catalog_id: item.id.clone(),
            base: base.clone(),
            runes: runes.clone(),
            variant: row_variant(row.and_then(|r| r.id)),
        };
        if rows.is_empty() {
            known.push(entry(None));
        }
        known.extend(rows.into_iter().map(|row| entry(Some(row))));
    }
    known
}

pub fn load() {
    let started = std::time::Instant::now();
    let known = items();
    if !known.is_empty() {
        eprintln!(
            "{} items known by name ({} ms).",
            known.len(),
            started.elapsed().as_millis()
        );
    }
}

fn items() -> &'static [KnownItem] {
    static ITEMS: OnceLock<Vec<KnownItem>> = OnceLock::new();
    ITEMS
        .get_or_init(|| site::get().map_or_else(Vec::new, |site| known_items(site, &legacy_rows())))
}

pub fn known(catalog_id: &str) -> Option<&'static KnownItem> {
    items().iter().find(|item| item.catalog_id == catalog_id)
}

pub fn known_row(
    catalog_id: &str,
    variant: &BTreeMap<String, String>,
) -> Option<&'static KnownItem> {
    (items().iter())
        .filter(|item| item.catalog_id == catalog_id)
        .find(|item| item.variant.is_empty() || item.variant == *variant)
}

fn normalize(text: &str) -> Vec<u8> {
    text.bytes()
        .filter(u8::is_ascii_alphanumeric)
        .map(|c| match c.to_ascii_uppercase() {
            b'1' => b'I',
            b'0' => b'O',
            b'5' => b'S',
            c => c,
        })
        .collect()
}

pub fn edit_distance(a: &[u8], b: &[u8]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let substitution = diagonal + usize::from(ca != cb);
            diagonal = row[j + 1];
            row[j + 1] = substitution.min(row[j] + 1).min(row[j + 1] + 1);
        }
    }
    row[b.len()]
}

pub fn identify(
    ocr_lines: &[String],
    rarities: &[&str],
    prefer: Option<&str>,
) -> Option<&'static KnownItem> {
    let lines: Vec<Vec<u8>> = ocr_lines
        .iter()
        .take(NAME_LINES)
        .map(|l| normalize(l))
        .collect();
    let mut closest: Vec<(usize, &KnownItem)> = items()
        .iter()
        .filter(|item| rarities.contains(&item.rarity.as_str()))
        .filter_map(|item| {
            let name = normalize(&item.name);
            let distance = lines.iter().map(|line| edit_distance(line, &name)).min()?;
            (distance * 4 <= name.len()).then_some((distance, item))
        })
        .collect();
    let best = closest.iter().map(|(distance, _)| *distance).min()?;
    closest.retain(|(distance, _)| *distance == best);
    if closest
        .iter()
        .any(|(_, item)| item.name != closest[0].1.name)
    {
        return None;
    }
    let rarity = (closest.iter())
        .find(|(_, item)| Some(item.rarity.as_str()) == prefer)
        .or(closest.first())
        .map(|(_, item)| item.rarity.as_str())?;
    let of_rarity: Vec<&KnownItem> = (closest.iter())
        .filter(|(_, item)| item.rarity == rarity)
        .map(|(_, item)| *item)
        .collect();
    if of_rarity.len() < 2 {
        return of_rarity.first().copied();
    }
    let read = read_variant(of_rarity[0], ocr_lines);
    let fit = |item: &KnownItem| {
        (item.variant.iter())
            .filter(|(attribute, value)| read.get(*attribute) == Some(value))
            .count()
    };
    let mut best: Option<(usize, &KnownItem)> = None;
    for item in of_rarity {
        let fit = fit(item);
        if best.is_none_or(|(b, _)| fit > b) {
            best = Some((fit, item));
        }
    }
    best.map(|(_, item)| item)
}

fn read_variant(item: &KnownItem, ocr_lines: &[String]) -> BTreeMap<String, String> {
    let Some(site) = site::get() else {
        return BTreeMap::new();
    };
    let matches = site.matcher.match_lines(ocr_lines);
    let templates: Vec<&str> = (matches.iter())
        .filter(|m| matches!(m.status, Status::Ok | Status::Corrected))
        .filter_map(|m| m.template.as_deref())
        .collect();
    site.attributes(Some(&item.catalog_id), None, None, &templates)
}

pub fn identify_by_base(ocr_lines: &[String], rarities: &[&str]) -> Option<&'static KnownItem> {
    let lines: Vec<Vec<u8>> = ocr_lines
        .iter()
        .take(NAME_LINES)
        .map(|l| normalize(l))
        .collect();
    let on_base: Vec<&KnownItem> = items()
        .iter()
        .filter(|item| rarities.contains(&item.rarity.as_str()))
        .filter(|item| {
            let Some(base) = &item.base else { return false };
            let base = normalize(base);
            lines
                .iter()
                .any(|line| edit_distance(line, &base) * 8 <= base.len())
        })
        .collect();
    let first = *on_base.first()?;
    on_base
        .iter()
        .all(|item| item.name == first.name)
        .then_some(first)
}
