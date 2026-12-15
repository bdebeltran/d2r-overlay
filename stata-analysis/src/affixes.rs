use crate::catalog::{BestTier, StatRoll, line_pattern, value_span};
use regex::Regex;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

#[derive(Deserialize)]
struct Table {
    types: HashMap<String, Vec<String>>,
    class_items: HashMap<String, String>,
    auto_groups: HashMap<String, u32>,
    superior: Vec<Mod>,
    affixes: Vec<Affix>,
}

const CLASS_SKILL: (u32, u32) = (1, 3);

#[derive(Deserialize)]
struct Affix {
    name: String,
    kind: String,
    #[serde(default)]
    group: Option<u32>,
    types: Vec<String>,
    exclude: Vec<String>,
    mods: Vec<Mod>,
    #[serde(default)]
    level: u32,
}

const MAX_ITEM_LEVEL: u32 = 99;

#[derive(Deserialize)]
struct Mod {
    text: String,
    min: u32,
    max: u32,
    #[serde(default)]
    types: Vec<String>,
}

struct Affixes {
    types: HashMap<String, Vec<String>>,
    class_skills: HashMap<String, Regex>,
    auto_groups: HashMap<String, u32>,
    superior: Vec<Mod>,
    affixes: Vec<Affix>,
    patterns: HashMap<String, Regex>,
}

fn type_code(code: &str) -> String {
    code.trim().chars().take(4).collect()
}

fn normalize_types(codes: &mut [String]) {
    for code in codes {
        *code = type_code(code);
    }
}

fn table() -> &'static Affixes {
    static TABLE: OnceLock<Affixes> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table: Table = serde_json::from_str(include_str!("../../data/magic_affixes.json"))
            .expect("data/magic_affixes.json is valid");
        table.affixes.retain(|a| a.level <= MAX_ITEM_LEVEL);
        for affix in &mut table.affixes {
            normalize_types(&mut affix.types);
            normalize_types(&mut affix.exclude);
        }
        for m in &mut table.superior {
            normalize_types(&mut m.types);
        }
        let patterns = table
            .affixes
            .iter()
            .flat_map(|a| &a.mods)
            .chain(&table.superior)
            .map(|m| (m.text.clone(), line_pattern(&m.text)))
            .collect();
        Affixes {
            types: (table.types.into_iter())
                .map(|(name, types)| (name.to_lowercase(), types))
                .collect(),
            class_skills: (table.class_items.into_iter())
                .map(|(t, class)| (t, line_pattern(&format!("+# to [Skill] ({} Only)", class))))
                .collect(),
            auto_groups: (table.auto_groups.into_iter())
                .map(|(name, group)| (name.to_lowercase(), group))
                .collect(),
            superior: table.superior,
            affixes: table.affixes,
            patterns,
        }
    })
}

fn spawning<'a>(table: &'a Affixes, base: &str, types: &[String], magic: bool) -> Vec<&'a Affix> {
    let on_base = |listed: &[String]| listed.iter().any(|t| types.contains(t));
    let group = table.auto_groups.get(&base.to_lowercase());
    (table.affixes.iter())
        .filter(|a| match a.group {
            Some(g) => group == Some(&g),
            None => magic,
        })
        .filter(|a| on_base(&a.types) && !on_base(&a.exclude))
        .collect()
}

pub fn magic_rolls(base: &str, name: &str, stats: &[String]) -> Vec<Option<StatRoll>> {
    let table = table();
    let Some(types) = table.types.get(&base.to_lowercase()) else {
        return Vec::new();
    };
    let spawning = spawning(table, base, types, true);
    let padded = format!(" {} ", name.to_uppercase());
    let named = |affix: &Affix| padded.contains(&format!(" {} ", affix.name.to_uppercase()));
    let class_skill = types.iter().find_map(|t| table.class_skills.get(t));
    stats
        .iter()
        .map(|line| {
            tier_roll(table, &spawning, line, &named)
                .or_else(|| class_skill_roll(class_skill?, line))
        })
        .collect()
}

fn tier_roll(
    table: &Affixes,
    spawning: &[&Affix],
    line: &str,
    named: &impl Fn(&Affix) -> bool,
) -> Option<StatRoll> {
    let offset = line.len() - line.trim_start().len();
    let trimmed = line.trim();
    let mut number = None;
    let mut tiers: Vec<(&Affix, &Mod)> = Vec::new();
    for affix in spawning {
        for m in &affix.mods {
            if let Some(n) = table.patterns[&m.text]
                .captures(trimmed)
                .and_then(|c| c.get(1))
            {
                number = Some(n);
                tiers.push((affix, m));
            }
        }
    }
    let number = number?;
    let value: u32 = number.as_str().parse().ok()?;
    let fits = |m: &Mod| (m.min..=m.max).contains(&value);
    if !tiers.iter().any(|(_, m)| fits(m))
        && let Some((min, max, best)) = summed(&tiers, value, named)
    {
        return Some(StatRoll {
            value,
            min,
            max,
            span: value_span(line, offset + number.start(), offset + number.end()),
            best,
        });
    }
    let (own, tier) = tiers
        .iter()
        .max_by_key(|(affix, m)| (fits(m), named(affix), m.max, m.min))?;
    let (_, best) = tiers.iter().max_by_key(|(_, m)| (m.max, m.min))?;
    let best = Some({
        let mut names: Vec<&str> = Vec::new();
        for (affix, m) in &tiers {
            if (m.max, m.min) == (best.max, best.min) && !names.contains(&&*affix.name) {
                names.push(&affix.name);
            }
        }
        BestTier {
            min: best.min,
            max: best.max,
            lowest: tiers.iter().map(|(_, m)| m.min).min().unwrap_or(best.min),
            affix: intern(names.join(" / ")),
            rolled_as: match own.kind.as_str() {
                "prefix" => "prefix",
                "automod" => "automod",
                _ => "suffix",
            },
        }
    });
    Some(StatRoll {
        value,
        min: tier.min,
        max: tier.max,
        span: value_span(line, offset + number.start(), offset + number.end()),
        best,
    })
}

pub fn normal_rolls(base: &str, name: &str, stats: &[String]) -> Vec<Option<StatRoll>> {
    let table = table();
    let Some(types) = table.types.get(&base.to_lowercase()) else {
        return Vec::new();
    };
    let class_skill = types.iter().find_map(|t| table.class_skills.get(t));
    let superior = name.to_uppercase().starts_with("SUPERIOR ");
    let automods = spawning(table, base, types, false);
    let named = |_: &Affix| false;
    stats
        .iter()
        .map(|line| {
            (table.superior.iter())
                .filter(|m| superior && m.types.iter().any(|t| types.contains(t)))
                .find_map(|m| roll_in(&table.patterns[&m.text], line, (m.min, m.max)))
                .or_else(|| tier_roll(table, &automods, line, &named))
                .or_else(|| class_skill_roll(class_skill?, line))
        })
        .collect()
}

fn class_skill_roll(pattern: &Regex, line: &str) -> Option<StatRoll> {
    roll_in(pattern, line, CLASS_SKILL)
}

fn roll_in(pattern: &Regex, line: &str, (min, max): (u32, u32)) -> Option<StatRoll> {
    let offset = line.len() - line.trim_start().len();
    let number = pattern.captures(line.trim())?.get(1)?;
    let value = number.as_str().parse().ok()?;
    if !(min..=max).contains(&value) {
        return None;
    }
    Some(StatRoll {
        value,
        min,
        max,
        span: value_span(line, offset + number.start(), offset + number.end()),
        best: None,
    })
}

fn summed(
    tiers: &[(&Affix, &Mod)],
    value: u32,
    named: &impl Fn(&Affix) -> bool,
) -> Option<(u32, u32, Option<BestTier>)> {
    let of_kind = |kind: &'static str| tiers.iter().filter(move |(a, _)| a.kind == kind);
    let (min, max) = (of_kind("prefix").filter(|(a, _)| named(a)))
        .flat_map(|(_, p)| {
            (of_kind("suffix").filter(|(a, _)| named(a)))
                .map(move |(_, s)| (p.min + s.min, p.max + s.max))
        })
        .find(|(min, max)| (*min..=*max).contains(&value))?;
    let top = |kind| of_kind(kind).max_by_key(|(_, m)| (m.max, m.min));
    let ((prefix, p), (suffix, s)) = (top("prefix")?, top("suffix")?);
    let lowest = (of_kind("prefix").chain(of_kind("suffix")))
        .map(|(_, m)| m.min)
        .min()
        .unwrap_or(p.min + s.min);
    let best = Some(BestTier {
        min: p.min + s.min,
        max: p.max + s.max,
        lowest,
        affix: intern(format!("{} + {}", prefix.name, suffix.name)),
        rolled_as: "prefix + suffix",
    });
    Some((min, max, best))
}

fn intern(text: String) -> &'static str {
    static TEXTS: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut texts = TEXTS.get_or_init(Default::default).lock().unwrap();
    match texts.get(text.as_str()) {
        Some(kept) => kept,
        None => {
            let kept: &'static str = Box::leak(text.into_boxed_str());
            texts.insert(kept);
            kept
        }
    }
}
