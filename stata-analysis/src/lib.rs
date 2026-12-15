pub mod affixes;
pub mod catalog;
pub mod filler;
pub mod site;
pub mod stat_text;
pub mod wiki;

mod offline;
pub use offline::{Analysis, Analyzer, Outcome, Timings, locate_sdr_tooltip};

use crate::catalog::{KnownItem, OnItem, StatRoll};
use image::RgbaImage;
use reader::lexicon;
use reader::lines::{Bases, TextColor, fixed_lines, is_fixed_line, is_price_line, snap_split, stash_hints};
use reader::ocr::{LineReader, ReadLine};
use regex::Regex;
use std::error::Error;
use std::sync::OnceLock;

pub fn read_capped(path: &std::path::Path, max: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    if len > max {
        let why = format!("{len} bytes, over the {max} it may be");
        return Err(std::io::Error::new(std::io::ErrorKind::FileTooLarge, why));
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(max).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub fn read_capped_text(path: &std::path::Path, max: u64) -> std::io::Result<String> {
    String::from_utf8(read_capped(path, max)?).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct D2Item {
    pub name: String,
    pub rarity: String,
    pub base_item: Option<String>,
    pub required_level: Option<u32>,
    pub stats: Vec<String>,
    pub damage: Option<String>,
    pub speed: Option<String>,
    pub defense: Option<u32>,
    pub rolls: Vec<Option<StatRoll>>,
    pub defense_roll: Option<StatRoll>,
    pub defense_base: Option<u32>,
    pub base_defense: Option<StatRoll>,
    pub superior_ed: Option<u32>,
    pub max_sockets: Option<u32>,
    pub base_tier: Option<String>,
    pub catalog_id: Option<String>,
    pub filler: Option<crate::filler::Filler>,
}

#[derive(Clone, Copy, Debug)]
struct NameColors {
    name: TextColor,
    runeword_layout: bool,
}

fn read_name_colors(read: &[ReadLine]) -> Option<NameColors> {
    colors_of_top_lines(
        (read.iter())
            .filter(|line| !line.text.is_empty())
            .skip_while(|line| is_price_line(&snap_split(&line.text)[0]))
            .take(4)
            .map(|line| line.color)
            .collect(),
    )
}

fn colors_of_top_lines(lines: Vec<Option<TextColor>>) -> Option<NameColors> {
    let gold = |i: usize| lines.get(i) == Some(&Some(TextColor::Gold));
    let golds = (0..lines.len()).take_while(|&i| gold(i)).count();
    Some(NameColors {
        name: (*lines.first()?)?,
        runeword_layout: golds > 0
            && lines.get(golds) == Some(&Some(TextColor::Neutral))
            && gold(golds + 1),
    })
}

fn rarity_from_colors(colors: NameColors) -> Option<&'static str> {
    match colors.name {
        TextColor::Neutral => Some("Normal"),
        TextColor::Blue => Some("Magic"),
        TextColor::Yellow => Some("Rare"),
        TextColor::Green => Some("Set"),
        TextColor::Gold if colors.runeword_layout => Some("Runeword"),
        TextColor::Gold => Some("Unique"),
        TextColor::Orange => Some("Crafted"),
        TextColor::Red => None,
    }
}

struct Identity {
    rarity: Option<&'static str>,
    known: Option<&'static KnownItem>,
}

fn identify(colors: Option<NameColors>, ocr_lines: &[String]) -> Identity {
    let Some(colors) = colors else {
        return Identity {
            rarity: None,
            known: None,
        };
    };
    let color_rarity = rarity_from_colors(colors);
    let known = match colors.name {
        TextColor::Gold if colors.runeword_layout => {
            catalog::identify(ocr_lines, &["unique", "runeword"], Some("runeword"))
        }
        TextColor::Gold => catalog::identify(ocr_lines, &["unique", "runeword"], Some("unique"))
            .or_else(|| catalog::identify_by_base(ocr_lines, &["unique"])),
        TextColor::Green => catalog::identify(ocr_lines, &["set"], None)
            .or_else(|| catalog::identify_by_base(ocr_lines, &["set"])),
        TextColor::Orange => catalog::identify(ocr_lines, &["rune"], None),
        _ => None,
    };
    Identity {
        rarity: known.map(KnownItem::rarity_label).or(color_rarity),
        known,
    }
}

impl Identity {
    fn describe(&self) -> String {
        match (self.known, self.rarity) {
            (Some(item), _) => format!(
                "{} {} ({}{}), from the catalog",
                item.rarity_label(),
                item.name,
                item.catalog_id,
                item.id
                    .map_or(String::new(), |id| format!(", table id {}", id)),
            ),
            (None, Some(rarity)) => {
                format!("{}, from the name color (name not in the list)", rarity)
            }
            (None, None) => "unclear".to_string(),
        }
    }
}

fn recognized_base(known: &KnownItem, lines: &[String]) -> Option<String> {
    let observed = (|| {
        let at = lines.iter().position(|line| line.eq_ignore_ascii_case(&known.name))?;
        let line = lines.get(at + 1)?;
        let site = site::get()?;
        let item = site.item(&known.catalog_id)?;
        if known.base.is_none() {
            return site.base_named(line).map(|base| base.name.clone());
        }
        item.upgrades.iter()
            .filter_map(|upgrade| site.item(&upgrade.base))
            .find(|base| base.name.eq_ignore_ascii_case(line))
            .map(|base| base.name.clone())
    })();
    observed.or_else(|| known.base.clone())
}

fn local_item(known: &KnownItem, lines: &[String]) -> D2Item {
    let base_item = recognized_base(known, lines);
    let header: Vec<String> = [Some(&known.name), base_item.as_ref()]
        .into_iter()
        .flatten()
        .map(|n| n.to_uppercase())
        .collect();
    let recipe = format!("'{}'", known.runes.concat().to_uppercase());
    let is_header = |line: &String| {
        is_price_line(line) || header.contains(line) || *line == recipe
    };

    let mut item = D2Item {
        name: known.name.clone(),
        rarity: known.rarity_label().to_string(),
        base_item,
        required_level: None,
        stats: Vec::new(),
        damage: None,
        speed: None,
        defense: None,
        rolls: Vec::new(),
        defense_roll: None,
        defense_base: None,
        base_defense: None,
        superior_ed: None,
        max_sockets: None,
        base_tier: None,
        catalog_id: None,
        filler: None,
    };
    read_lines(&mut item, lines, is_header, true);
    let on_item = known.on_item(&item.stats, item.base_item.as_deref());
    item.rolls = on_item.iter().map(|line| line.roll).collect();
    item.filler = crate::filler::read(
        known,
        &item.stats,
        &on_item,
        item.base_item.as_deref(),
        crate::filler::quoted_line(lines),
    );
    item.catalog_id = Some(known.catalog_id.clone());
    item.base_tier = base_tier(item.base_item.as_deref());
    if item.rarity == "Runeword" {
        item.superior_ed = superior_ed(&item, &on_item);
        item.base_defense = runeword_base_defense(&item, lines);
    }
    if matches!(item.rarity.as_str(), "Unique" | "Set")
        && let Some(base) = (item.base_item.as_deref()).and_then(|b| site::get()?.base_named(b))
        && let Some(range) = site::base_defense(base)
    {
        item.defense_roll = armor_defense_roll(&item, range, lines, |i| on_item[i].found);
    }
    item
}

fn base_tier(base: Option<&str>) -> Option<String> {
    let base = site::get()?.base_named(base?)?;
    base.tier.as_deref().map(title_case)
}

fn superior_ed(item: &D2Item, on_item: &[OnItem]) -> Option<u32> {
    site::get()?;
    (item.stats.iter().zip(on_item))
        .find(|(stat, line)| !line.found && defense_number(stat, ENHANCED_DEFENSE).is_some())
        .and_then(|(stat, _)| defense_number(stat, ENHANCED_DEFENSE))
}

fn runeword_base_defense(item: &D2Item, lines: &[String]) -> Option<StatRoll> {
    let total = item.defense?;
    let base = site::get()?.base_named(item.base_item.as_deref()?)?;
    let (min, max) = site::base_defense(base)?;
    let ethereal = lines.iter().any(|l| l.starts_with("ETHEREAL ("));
    let eth = |d: u32| if ethereal { d * 3 / 2 } else { d };
    let number = |suffix: &str| -> u32 {
        (item.stats.iter())
            .filter_map(|s| defense_number(s, suffix))
            .sum()
    };
    let (flat, percent) = (number(FLAT_DEFENSE), number(ENHANCED_DEFENSE));
    let roll = |value| StatRoll {
        value,
        min: eth(min),
        max: eth(max),
        span: (0, 0),
        best: None,
    };
    if item.superior_ed.is_some() {
        let adds_up = enhanced_defense(eth(max + 1), percent, flat) == total;
        return adds_up.then(|| roll(eth(max)));
    }
    let top = if percent > 0 { eth(max + 1) } else { eth(max) };
    (eth(min)..=top)
        .find(|&b| enhanced_defense(b, percent, flat) == total)
        .map(roll)
}

const ENHANCED_DEFENSE: &str = "% Enhanced Defense";
const FLAT_DEFENSE: &str = " Defense";

fn defense_number(line: &str, suffix: &str) -> Option<u32> {
    line.strip_prefix('+')?.strip_suffix(suffix)?.parse().ok()
}

impl D2Item {
    pub fn is_superior_ed(&self, stat: &str) -> bool {
        (self.superior_ed).is_some_and(|ed| defense_number(stat, ENHANCED_DEFENSE) == Some(ed))
    }

    pub fn unidentified(&self) -> bool {
        self.stats.iter().any(|s| s.eq_ignore_ascii_case("UNIDENTIFIED"))
    }
}

fn enhanced_defense(base: u32, percent: u32, flat: u32) -> u32 {
    base * (100 + percent) / 100 + flat
}

fn armor_defense_roll(
    item: &D2Item,
    (min, max): (u32, u32),
    lines: &[String],
    fixed: impl Fn(usize) -> bool,
) -> Option<StatRoll> {
    let value = item.defense?;
    let ethereal = lines.iter().any(|l| l.starts_with("ETHEREAL ("));
    let eth = |d: u32| if ethereal { d * 3 / 2 } else { d };
    let mut percent = None;
    let mut flat = None;
    for (i, stat) in item.stats.iter().enumerate() {
        if (stat.to_uppercase()).ends_with("DEFENSE (BASED ON CHARACTER LEVEL)") {
            return None;
        }
        let (sum, number) = match defense_number(stat, ENHANCED_DEFENSE) {
            Some(number) => (&mut percent, number),
            None => match defense_number(stat, FLAT_DEFENSE) {
                Some(number) => (&mut flat, number),
                None => continue,
            },
        };
        let (low, high) = match item.rolls.get(i).copied().flatten() {
            Some(roll) if roll.value == number && (roll.min..=roll.max).contains(&number) => {
                (roll.min, roll.max)
            }
            None if fixed(i) => (number, number),
            _ => return None,
        };
        let (v, l, h) = sum.unwrap_or((0, 0, 0));
        *sum = Some((v + number, l + low, h + high));
    }
    let flat = flat.unwrap_or((0, 0, 0));
    let (low, high) = match percent {
        Some(percent) => {
            let base = eth(max + 1);
            let with = |percent, flat| enhanced_defense(base, percent, flat);
            if with(percent.0, flat.0) != value {
                return None;
            }
            (with(percent.1, flat.1), with(percent.2, flat.2))
        }
        None => {
            if !(eth(min)..=eth(max)).contains(&value.checked_sub(flat.0)?) {
                return None;
            }
            (eth(min) + flat.1, eth(max) + flat.2)
        }
    };
    (low < high).then_some(StatRoll {
        value,
        min: low,
        max: high,
        span: (0, 0),
        best: None,
    })
}

struct NamedBase {
    name: String,
    defense: Option<(u32, u32)>,
    sockets: u32,
}

fn base_in(name: &str) -> Option<NamedBase> {
    let site = site::get();
    let catalog = site.and_then(|site| site.base_in(name));
    let in_catalog = |other: &str| {
        (site.and_then(|site| site.base_in(other)))
            .is_some_and(|item| item.name.eq_ignore_ascii_case(other))
    };
    let other = lexicon::base_in(name).filter(|other| {
        catalog.is_none_or(|item| other.name.len() > item.name.len() && !in_catalog(&other.name))
    });
    match (catalog, other) {
        (_, Some(other)) => Some(NamedBase {
            name: other.name.clone(),
            defense: other.defense,
            sockets: other.sockets,
        }),
        (Some(item), None) => Some(NamedBase {
            name: item.name.clone(),
            defense: site::base_defense(item),
            sockets: site::most_sockets(item),
        }),
        (None, None) => None,
    }
}

pub fn local_unknown_item(rarity: Option<&str>, lines: &[String]) -> Option<D2Item> {
    let top: Vec<&String> = lines
        .iter()
        .filter(|l| !is_price_line(l))
        .take_while(|l| !is_fixed_line(l))
        .take(2)
        .collect();
    let name = *top.first()?;
    let base_line = top.get(1).copied().filter(|line| {
        matches!(rarity, Some("Rare" | "Crafted" | "Unique" | "Set"))
            || base_in(line).is_some_and(|b| b.name.eq_ignore_ascii_case(line))
    });
    let cased = |line: &str| lexicon::display(line).unwrap_or_else(|| title_case(line));
    let base = base_in(base_line.unwrap_or(name));
    let special =
        base_line.is_none() && (base.as_ref()).is_some_and(|b| b.name.eq_ignore_ascii_case(name));
    let rarity = match rarity {
        Some("Unique" | "Set" | "Crafted") if special => Some("Misc"),
        rarity => rarity,
    };
    let base_item = match (base_line, &base) {
        (Some(line), _) => Some(cased(line)),
        (None, base) => base.as_ref().map(|b| b.name.clone()),
    };
    let mut item = D2Item {
        name: cased(name),
        rarity: rarity.unwrap_or("Unknown").to_string(),
        base_item,
        required_level: None,
        stats: Vec::new(),
        damage: None,
        speed: None,
        defense: None,
        rolls: Vec::new(),
        defense_roll: None,
        defense_base: None,
        base_defense: None,
        superior_ed: None,
        max_sockets: None,
        base_tier: None,
        catalog_id: None,
        filler: None,
    };
    let is_header =
        |line: &String| is_price_line(line) || line == name || base_line == Some(line);
    read_lines(&mut item, lines, is_header, false);
    item.base_tier = base_tier(item.base_item.as_deref());

    match (rarity, &item.base_item) {
        (Some("Magic"), Some(base)) => item.rolls = affixes::magic_rolls(base, name, &item.stats),
        (Some("Normal"), Some(base)) => item.rolls = affixes::normal_rolls(base, name, &item.stats),
        _ => {}
    }

    if let (Some(base), Some("Normal")) = (&base, rarity) {
        item.max_sockets = (base.sockets > 0).then_some(base.sockets);
        if let (Some((min, max)), Some(value)) = (base.defense, item.defense) {
            let ethereal = lines.iter().any(|l| l.starts_with("ETHEREAL ("));
            let eth = |d: u32| if ethereal { d * 3 / 2 } else { d };
            let superior = name.eq_ignore_ascii_case(&format!("Superior {}", base.name));
            let enhanced = (item.stats.iter().zip(&item.rolls))
                .find(|(line, _)| line.ends_with("Enhanced Defense"))
                .and_then(|(_, roll)| *roll)
                .filter(|_| superior);
            let roll = |min, max| StatRoll {
                value,
                min,
                max,
                span: (0, 0),
                best: None,
            };
            match enhanced {
                Some(ed) => {
                    let with = |percent| enhanced_defense(eth(max + 1), percent, 0);
                    if with(ed.value) == value {
                        item.defense_roll = Some(roll(with(ed.min), with(ed.max)));
                        item.defense_base = Some(eth(max + 1));
                    }
                }
                None if superior || base.name.eq_ignore_ascii_case(name) => {
                    item.defense_roll = Some(roll(eth(min), eth(max)));
                }
                None => {}
            }
        }
    }
    if let (Some((min, max)), Some("Magic" | "Rare" | "Crafted" | "Unique" | "Set")) =
        (base.as_ref().and_then(|b| b.defense), rarity)
    {
        item.defense_roll = armor_defense_roll(&item, (min, max), lines, |_| false);
    }
    Some(item)
}

fn unknown_item(rarity: Option<&str>, lines: &[String]) -> Result<D2Item, &'static str> {
    const NOTHING: &str = "No text could be read on the tooltip.";
    const NO_NAME: &str = "The item's name could not be read on the tooltip.";
    if lines.is_empty() {
        return Err(NOTHING);
    }
    let read = local_unknown_item(rarity, lines);
    if rarity != Some("Normal") || read.as_ref().is_some_and(|item| item.base_item.is_some()) {
        return read.ok_or(NO_NAME);
    }
    let Some(base) = base_by_numbers(lines) else {
        return read.ok_or(NO_NAME);
    };
    let at = (lines.iter())
        .position(|l| !is_price_line(l))
        .unwrap_or(lines.len());
    let misread = read.is_some().then(|| &lines[at]);
    let named = |name: &str| {
        let mut named = lines.to_vec();
        match misread {
            Some(_) => named[at] = name.to_uppercase(),
            None => named.insert(at, name.to_uppercase()),
        }
        local_unknown_item(rarity, &named).ok_or(NO_NAME)
    };
    let mut item = named(&base)?;
    let superior = format!("Superior {}", base);
    let plain = affixes::normal_rolls(&base, &base, &item.stats);
    let as_superior = affixes::normal_rolls(&base, &superior, &item.stats);
    if (plain.iter().zip(&as_superior)).any(|(plain, superior)| plain.is_none() && superior.is_some()) {
        item = named(&superior)?;
    }
    match misread {
        Some(line) => eprintln!(
            "[Identify] Base {} from its stats (name line read as {:?})",
            item.name, line
        ),
        None => eprintln!(
            "[Identify] Base {} from its stats (no name line read)",
            item.name
        ),
    }
    Ok(item)
}

fn base_by_numbers(lines: &[String]) -> Option<String> {
    static NUMBERS: OnceLock<[Regex; 5]> = OnceLock::new();
    let [required, damage, class, defense, enhanced] = NUMBERS.get_or_init(|| {
        [
            r"^REQUIRED (STRENGTH|DEXTERITY|LEVEL): (\d+)$",
            r"^(ONE-HAND|TWO-HAND|THROW) DAMAGE: (\d+) TO (\d+)$",
            r"^\((\w+) ONLY\)$",
            r"^DEFENSE: (\d+)$",
            r"^\+(\d+)% ENHANCED (DEFENSE|DAMAGE)$",
        ]
        .map(|p| Regex::new(p).unwrap())
    });
    let mut numbers = site::BaseNumbers::default();
    for line in lines {
        if let Some(c) = required.captures(line) {
            let n = c[2].parse().ok()?;
            match &c[1] {
                "STRENGTH" => numbers.strength = n,
                "DEXTERITY" => numbers.dexterity = n,
                _ => numbers.level = n,
            }
        } else if let Some(c) = damage.captures(line) {
            let hand = match &c[1] {
                "ONE-HAND" => "oneHand",
                "TWO-HAND" => "twoHand",
                _ => "throw",
            };
            numbers.damage.push((hand, c[2].parse().ok()?, c[3].parse().ok()?));
        } else if let Some(c) = class.captures(line) {
            numbers.class = Some(c[1].to_lowercase());
        } else if let Some(c) = defense.captures(line) {
            numbers.defense = c[1].parse().ok();
        } else if let Some(c) = enhanced.captures(line) {
            let percent = c[1].parse().ok();
            match &c[2] {
                "DEFENSE" => numbers.enhanced_defense = percent,
                _ => numbers.enhanced_damage = percent,
            }
        } else if line.starts_with("ETHEREAL (") {
            numbers.ethereal = true;
        }
    }
    Some(site::get()?.base_by_numbers(&numbers)?.name.clone())
}

fn title_case(line: &str) -> String {
    let words = line.split(' ').enumerate().map(|(i, word)| {
        let lower = word.to_lowercase();
        if i > 0 && (lower == "of" || lower == "the") {
            return lower;
        }
        let mut chars = lower.chars();
        chars
            .next()
            .map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
    });
    words.collect::<Vec<_>>().join(" ")
}

fn read_lines(
    item: &mut D2Item,
    lines: &[String],
    is_header: impl Fn(&String) -> bool,
    names_end_stats: bool,
) {
    let [defense, damage, speed, level, other] = fixed_lines();
    let first = |re: &Regex, line: &str| re.captures(line).map(|c| c[1].to_string());
    let mut in_header = true;
    for line in lines {
        let fixed = if let Some(n) = first(defense, line) {
            item.defense = n.parse().ok();
            true
        } else if let Some(d) = first(damage, line) {
            item.damage = Some(match item.damage.take() {
                Some(one_hand) => format!("{}, {}", one_hand, d.to_lowercase()),
                None => d.to_lowercase(),
            });
            true
        } else if let Some(s) = first(speed, line) {
            let words = s
                .split(' ')
                .filter(|w| !w.is_empty())
                .map(|w| w[..1].to_string() + &w[1..].to_lowercase());
            item.speed = Some(words.collect::<Vec<_>>().join(" "));
            true
        } else if let Some(n) = first(level, line) {
            item.required_level = n.parse().ok();
            true
        } else {
            other.is_match(line)
        };
        if fixed {
            in_header = false;
        } else if in_header || is_header(line) || stash_hints().is_match(line) || !has_letter(line) {
            continue;
        } else if names_end_stats && !item.stats.is_empty() && lexicon::is_name(line) {
            break;
        } else {
            item.stats.push(line.clone());
        }
    }
    if in_header {
        item.stats = (lines.iter())
            .filter(|l| !is_header(l) && !stash_hints().is_match(l) && has_letter(l))
            .cloned()
            .collect();
    }
    let catalog = stat_text::display(&item.stats);
    for (stat, catalog) in item.stats.iter_mut().zip(catalog) {
        if let Some(cased) = lexicon::display(stat).or(catalog) {
            *stat = cased;
        }
    }
}

fn has_letter(line: &str) -> bool {
    line.bytes().any(|b| b.is_ascii_alphabetic())
}

fn snapped_lines(read: &[ReadLine]) -> Snapped {
    let own = own_lines(read);
    let left_out = (read[own.len()..].iter())
        .filter(|line| !line.text.is_empty())
        .map(|line| line.text.clone())
        .collect();
    let in_doubt = if own.len() < read.len() {
        (own.iter().rev())
            .filter(|line| !line.text.is_empty())
            .take_while(|line| line.color.is_none())
            .map(|line| snap_split(&line.text).len())
            .sum()
    } else {
        0
    };
    let lines = (own.iter())
        .filter(|line| !line.text.is_empty())
        .flat_map(|line| {
            let snapped = snap_split(&line.text);
            if snapped != [line.text.as_str()] {
                eprintln!("[OCR] Snapped {:?} to {:?}", line.text, snapped);
            }
            snapped
        })
        .collect();
    Snapped {
        lines,
        in_doubt,
        left_out,
    }
}

struct Snapped {
    lines: Vec<String>,
    in_doubt: usize,
    left_out: Vec<String>,
}

impl Snapped {
    fn identify(self, colors: Option<NameColors>) -> (Identity, Vec<String>) {
        let Snapped {
            mut lines,
            in_doubt,
            mut left_out,
        } = self;
        let identity = identify(colors, &lines);
        if in_doubt > 0
            && let Some(known) = identity.known
        {
            let bonuses = known.set_bonuses_at_end(&lines, in_doubt);
            left_out.splice(0..0, lines.split_off(lines.len() - bonuses));
        }
        if !left_out.is_empty() {
            eprintln!("[OCR] Left out below the set item's own lines: {:?}", left_out);
        }
        (identity, lines)
    }
}

fn own_lines(read: &[ReadLine]) -> &[ReadLine] {
    let mut lines = (read.iter().enumerate())
        .filter(|(_, line)| !line.text.is_empty())
        .skip_while(|(_, line)| is_price_line(&snap_split(&line.text)[0]))
        .peekable();
    let green = |line: &ReadLine| line.color == Some(TextColor::Green);
    if !lines.peek().is_some_and(|(_, name)| green(name)) {
        return read;
    }
    let end = (lines.skip_while(|(_, line)| green(line)))
        .find(|(_, line)| green(line) || line.color == Some(TextColor::Gold))
        .map_or(read.len(), |(at, _)| at);
    &read[..end]
}

pub fn read_tooltip(
    reader: &mut LineReader,
    img: &RgbaImage,
    gray: Option<&RgbaImage>,
) -> Result<Vec<ReadLine>, Box<dyn Error>> {
    reader::lines::read_tooltip(reader, img, gray, catalog_bases())
}

fn catalog_bases() -> &'static Bases {
    static BASES: OnceLock<Bases> = OnceLock::new();
    BASES.get_or_init(|| site::get().map_or_else(Bases::default, site::Site::reader_bases))
}

fn is_orb_label(lines: &[String]) -> bool {
    static ORB: OnceLock<Regex> = OnceLock::new();
    let orb = ORB.get_or_init(|| Regex::new(r"(?i)^[a-z]+:? *[0-9]+ */ *[0-9]+ *$").unwrap());
    matches!(lines, [line] if orb.is_match(line))
}

pub struct TooltipText {
    snapped: Snapped,
    colors: Option<NameColors>,
}

impl TooltipText {
    pub fn new(read: &[ReadLine]) -> Self {
        Self {
            snapped: snapped_lines(read),
            colors: read_name_colors(read),
        }
    }

    pub fn lines(&self) -> &[String] {
        &self.snapped.lines
    }

    pub fn is_orb_label(&self) -> bool {
        is_orb_label(self.lines())
    }

    pub fn identify(self) -> IdentifiedTooltip {
        let (identity, lines) = self.snapped.identify(self.colors);
        let description = identity.describe();
        let item = match identity.known {
            Some(known) => Ok(local_item(known, &lines)),
            None => unknown_item(identity.rarity, &lines),
        };
        IdentifiedTooltip {
            item,
            known: identity.known,
            lines,
            description,
        }
    }
}

pub struct IdentifiedTooltip {
    pub item: Result<D2Item, &'static str>,
    pub known: Option<&'static KnownItem>,
    pub lines: Vec<String>,
    pub description: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rare_tooltip_preserves_item_fields() {
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../data");
        site::load_from(&assets).unwrap();
        let lines = [
            ("DREAD CROWN", Some(TextColor::Yellow)),
            ("CAP", None),
            ("DEFENSE: 5", None),
            ("REQUIRED LEVEL: 12", None),
            ("+10 TO LIFE", None),
        ]
        .map(|(text, color)| ReadLine { text: text.into(), bbox: (0, 0, 1, 1), color });
        let identified = TooltipText::new(&lines).identify();
        let item = identified.item.unwrap();
        assert_eq!(item.name, "Dread Crown");
        assert_eq!(item.rarity, "Rare");
        assert_eq!(item.base_item.as_deref(), Some("Cap"));
        assert_eq!(item.defense, Some(5));
        assert_eq!(item.required_level, Some(12));
        assert_eq!(item.stats, ["+10 to Life"]);
    }

    #[test]
    fn catalog_upgrade_preserves_the_base_shown_in_the_tooltip() {
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../data");
        site::load_from(&assets).unwrap();
        let known = catalog::identify(&["GOLDWRAP".to_owned()], &["unique"], Some("unique"))
            .unwrap();

        for (observed, expected) in [
            ("BATTLE BELT", "Battle Belt"),
            ("TROLL BELT", "Troll Belt"),
            ("HEAVY BELT", "Heavy Belt"),
            ("SASH", "Heavy Belt"),
        ] {
            let lines = ["GOLDWRAP".to_owned(), observed.to_owned()];
            assert_eq!(recognized_base(known, &lines).as_deref(), Some(expected));
        }
    }

    #[test]
    fn partially_read_keyboard_combo_is_excluded_from_rune_stats() {
        let mut item = D2Item::default();
        let lines = [
            "REQUIRED LEVEL: 19",
            "WEAPONS: ADDS 5-30 FIRE DAMAGE",
            "CTRL  SHIFT + LEFT CLICK TO MOVE TO HORADRIC CUBE (RIGHT CLICK TO MOVE 3)",
        ]
        .map(str::to_owned);
        read_lines(&mut item, &lines, |_| false, false);
        assert_eq!(item.required_level, Some(19));
        assert_eq!(item.stats.len(), 1);
        assert!(item.stats[0].to_uppercase().contains("5-30 FIRE DAMAGE"));
    }

    #[test]
    fn vendor_cost_does_not_supply_the_item_name_or_color() {
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../data");
        site::load_from(&assets).unwrap();
        let lines = [
            ("COST: 59008", Some(TextColor::Neutral)),
            ("DREAD CROWN", Some(TextColor::Yellow)),
            ("CAP", None),
            ("DEFENSE: 5", None),
        ]
        .map(|(text, color)| ReadLine {
            text: text.into(),
            bbox: (0, 0, 1, 1),
            color,
        });

        assert!(TooltipText::new(&lines[..1]).identify().item.is_err());
        let item = TooltipText::new(&lines).identify().item.unwrap();
        assert_eq!(item.name, "Dread Crown");
        assert_eq!(item.rarity, "Rare");
        assert_eq!(item.defense, Some(5));
    }

    #[test]
    fn orb_text_is_classified_before_item_recognition() {
        let lines = [ReadLine { text: "LIFE: 12 / 20".into(), bbox: (0, 0, 1, 1), color: None }];
        assert!(TooltipText::new(&lines).is_orb_label());
    }

    #[test]
    fn checked_in_ocr_model_can_run_on_cpu() {
        let model = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ocr.onnx");
        LineReader::load(model).unwrap().warm_up().unwrap();
    }
}
