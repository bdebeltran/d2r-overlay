use crate::catalog::{self, CatalogLine, KnownItem, OnItem, StatRoll};
use crate::D2Item;
use crate::site::{self, Site};
use stata_catalog::catalog::{ItemLine, Lines};
use stata_catalog::{LineMatch, Status};
use std::collections::BTreeMap;

pub const JEWEL: &str = "Jewel";
const MOST_WAYS: usize = 64;
const MOST_SPLITS: usize = 20_000;
const MOST_TRIES: usize = 100_000;
const BLUNT_UNDEAD: &str = "stat:item_undeaddamage_percent";

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Filler {
    pub sockets: u32,
    pub line: usize,
    pub filled: Option<Filled>,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Filled {
    pub lines: Vec<usize>,
    pub added: Vec<Added>,
    pub socketables: Vec<Socketable>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Added {
    pub line: usize,
    pub own: u32,
    pub amount: u32,
    pub by: String,
    pub own_range: Option<(u32, u32)>,
}

impl Added {
    fn total(&self) -> u32 {
        self.own + self.amount
    }

    pub fn amount_text(&self) -> String {
        match self.own_range {
            Some((low, high)) => format!("{}-{}", self.total() - high, self.total() - low),
            None => self.amount.to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Kind {
    Rune,
    Gem,
    Facet,
    UniqueJewel,
    Jewel,
}

impl Kind {
    fn is_ranged(self) -> bool {
        matches!(self, Kind::Facet | Kind::UniqueJewel)
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Socketable {
    pub name: String,
    pub kind: Kind,
    pub catalog_id: Option<String>,
    pub lines: Vec<usize>,
    pub rolls: Vec<Option<StatRoll>>,
}

impl Filler {
    pub fn is_filled(&self) -> bool {
        self.filled.is_some()
    }

    pub fn socketables(&self) -> &[Socketable] {
        self.filled.as_ref().map_or(&[], |f| &f.socketables)
    }

    pub fn is_filler_line(&self, i: usize) -> bool {
        (self.filled.as_ref()).is_some_and(|f| f.lines.contains(&i))
    }

    pub fn added(&self, i: usize) -> Option<&Added> {
        (self.filled.as_ref()).and_then(|f| f.added.iter().find(|a| a.line == i))
    }

    pub fn without(&self) -> Option<String> {
        let filled = self.filled.as_ref()?;
        Some(match &filled.socketables[..] {
            [] => "without the filler".to_string(),
            [one] => match one.kind {
                Kind::Facet => "without the facet".to_string(),
                Kind::UniqueJewel | Kind::Jewel => "without the jewel".to_string(),
                Kind::Rune | Kind::Gem => format!("without the {}", one.name),
            },
            _ => "without its fillers".to_string(),
        })
    }

    pub fn socketed_text(&self, line: &str) -> String {
        let names: Vec<&str> = (self.socketables().iter())
            .map(|s| s.name.as_str())
            .collect();
        if names.is_empty() {
            line.to_string()
        } else {
            format!("{}: {}", line, names.join(", "))
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShownStat {
    pub text: String,
    pub roll: Option<StatRoll>,
    pub filler: bool,
    pub hint: Option<String>,
    pub socketed: Vec<String>,
}

pub fn shown_stats(item: &D2Item) -> Vec<ShownStat> {
    let roll = |i: usize| item.rolls.get(i).copied().flatten();
    let plain = |i: usize| ShownStat {
        text: item.stats[i].clone(),
        roll: roll(i),
        filler: false,
        hint: None,
        socketed: Vec::new(),
    };
    let Some(filler) = item.filler.as_ref().filter(|f| f.is_filled()) else {
        return (0..item.stats.len()).map(plain).collect();
    };
    let mut shown = Vec::new();
    for i in 0..item.stats.len() {
        if i == filler.line || filler.is_filler_line(i) {
            continue;
        }
        let mut stat = plain(i);
        if let Some(added) = filler.added(i) {
            stat.roll = stat.roll.map(|r| StatRoll {
                value: added.own,
                ..r
            });
            stat.hint = Some(match added.own_range {
                Some((low, high)) => format!(
                    "{}-{} of the item's own (read as {}), +{} from the {}",
                    low,
                    high,
                    added.own,
                    added.amount_text(),
                    added.by
                ),
                None => format!(
                    "{} of the item's own, +{} from the {}",
                    added.own, added.amount, added.by
                ),
            });
        }
        shown.push(stat);
    }
    if let Some(text) = item.stats.get(filler.line) {
        shown.push(ShownStat {
            text: filler.socketed_text(text),
            socketed: (filler.socketables().iter())
                .map(|s| s.name.clone())
                .collect(),
            ..plain(filler.line)
        });
    }
    let added = filler.filled.as_ref().map_or(&[][..], |f| &f.added[..]);
    for add in added {
        let Some(stat) = item.stats.get(add.line) else {
            continue;
        };
        if let Some(text) = share_text(stat, roll(add.line), add) {
            shown.push(ShownStat {
                text,
                roll: None,
                filler: true,
                hint: None,
                socketed: Vec::new(),
            });
        }
    }
    let lines = filler.filled.as_ref().map_or(&[][..], |f| &f.lines[..]);
    for &i in lines {
        let own_roll = (filler.socketables().iter()).find_map(|s| {
            let at = s.lines.iter().position(|&l| l == i)?;
            s.rolls.get(at).copied().flatten()
        });
        shown.push(ShownStat {
            text: item.stats[i].clone(),
            roll: own_roll,
            filler: true,
            hint: None,
            socketed: Vec::new(),
        });
    }
    shown
}

fn share_text(stat: &str, roll: Option<StatRoll>, added: &Added) -> Option<String> {
    let total = added.total().to_string();
    let mut same = number_runs(stat).into_iter().filter(|&(start, end)| {
        stat[start..end] == total && roll.is_none_or(|r| r.span.0 <= start && end <= r.span.1)
    });
    let (start, end) = same.next()?;
    if same.next().is_some() {
        return None;
    }
    Some(format!("{}{}{}", &stat[..start], added.amount_text(), &stat[end..]))
}

impl D2Item {
    pub fn without_filler(&self) -> Option<D2Item> {
        let filler = self.filler.as_ref()?;
        let filled = filler.filled.as_ref()?;
        let mut plain = self.clone();
        for added in &filled.added {
            let Some(stat) = plain.stats.get_mut(added.line) else {
                continue;
            };
            let Some(Some(roll)) = plain.rolls.get_mut(added.line) else {
                let total = (added.own + added.amount).to_string();
                if let Some(at) = number_runs(stat).into_iter().find(|&(s, e)| stat[s..e] == total) {
                    stat.replace_range(at.0..at.1, &added.own.to_string());
                }
                continue;
            };
            let (start, end) = roll.span;
            let Some(span) = stat.get(start..end) else {
                continue;
            };
            let Some(first) = span.find(|c: char| c.is_ascii_digit()) else {
                continue;
            };
            let last = span.rfind(|c: char| c.is_ascii_digit()).unwrap_or(first) + 1;
            let own = added.own.to_string();
            let shift = own.len() as isize - (last - first) as isize;
            stat.replace_range(start + first..start + last, &own);
            roll.value = added.own;
            roll.span = (start, end.saturating_add_signed(shift));
        }
        let line = filler.line - filled.lines.iter().filter(|&&l| l < filler.line).count();
        let mut i = 0;
        plain.stats.retain(|_| {
            let keep = !filled.lines.contains(&i);
            i += 1;
            keep
        });
        let mut i = 0;
        plain.rolls.retain(|_| {
            let keep = !filled.lines.contains(&i);
            i += 1;
            keep
        });
        plain.filler = Some(Filler {
            sockets: filler.sockets,
            line,
            filled: None,
        });
        Some(plain)
    }
}

fn number_runs(text: &str) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match (c.is_ascii_digit(), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                runs.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    runs
}

pub fn read(
    known: &KnownItem,
    stats: &[String],
    on_item: &[OnItem],
    base: Option<&str>,
    quoted: Option<&str>,
) -> Option<Filler> {
    let alone = reading(known, stats, on_item, base, &[])?;
    let Some(quoted) = quoted else {
        return Some(alone);
    };
    let runes = match split_runes(quoted) {
        Some(runes) if runes.len() <= alone.sockets as usize => runes,
        _ => {
            eprintln!(
                "[Filler] {}: {quoted:?} names no runes for its {} sockets, read from its stat lines",
                known.name, alone.sockets
            );
            return Some(alone);
        }
    };
    let named = reading(known, stats, on_item, base, &runes)?;
    let rune_names = |filler: &Filler| {
        let mut names: Vec<String> = (filler.socketables().iter())
            .filter(|s| s.kind == Kind::Rune)
            .map(|s| s.name.clone())
            .collect();
        names.sort_unstable();
        names
    };
    if rune_names(&alone) != rune_names(&named) {
        eprintln!(
            "[Filler] {}: the tooltip names {}, the stat lines alone read {}",
            known.name,
            runes.join(" "),
            match alone.socketables() {
                [] if alone.is_filled() => "a filler not named".to_string(),
                [] => "nothing".to_string(),
                named => (named.iter())
                    .map(|s| s.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            }
        );
    }
    Some(named)
}

pub fn quoted_line(lines: &[String]) -> Option<&str> {
    (lines.iter())
        .map(|line| line.trim())
        .find(|line| line.len() > 2 && line.starts_with('\'') && line.ends_with('\''))
}

fn split_runes(quoted: &str) -> Option<Vec<&'static str>> {
    let text = quoted.trim().trim_matches('\'').to_uppercase();
    let n = text.len();
    let mut ways = vec![0u32; n + 1];
    let mut first: Vec<Option<&'static str>> = vec![None; n + 1];
    ways[n] = 1;
    for at in (0..n).rev() {
        for rune in crate::wiki::RUNES {
            let end = at + rune.len();
            if ways.get(end).is_some_and(|&w| w > 0) && text.get(at..end) == Some(&rune.to_uppercase()[..]) {
                ways[at] = (ways[at] + ways[end]).min(2);
                first[at] = Some(rune);
            }
        }
    }
    if n == 0 || ways[0] != 1 {
        return None;
    }
    let mut runes = Vec::new();
    let mut at = 0;
    while at < n {
        let rune = first[at]?;
        runes.push(rune);
        at += rune.len();
    }
    Some(runes)
}

fn reading(
    known: &KnownItem,
    stats: &[String],
    on_item: &[OnItem],
    base: Option<&str>,
    runes: &[&str],
) -> Option<Filler> {
    if !matches!(known.rarity.as_str(), "unique" | "set") {
        return None;
    }
    let (line, sockets) = stats.iter().enumerate().find_map(|(i, stat)| {
        let normal = stata_catalog::normalize(stat);
        let count = normal.strip_prefix("SOCKETED (")?.strip_suffix(')')?;
        Some((i, count.trim().parse::<u32>().ok()?))
    })?;
    let site = site::get()?;
    let matches = site.matcher.match_lines(stats);
    let blunt = (base.and_then(|base| site.base_named(base)))
        .is_some_and(|base| base.types.iter().any(|t| t == "blun"));
    let slot = base
        .and_then(|base| catalog::runeword_slot(site, base))
        .unwrap_or("armor");
    let candidates = candidates(site, slot);
    let forced: Vec<usize> = (runes.iter())
        .map(|rune| {
            let id = format!("misc:rune-{}", rune.to_lowercase());
            (candidates.iter()).position(|c| c.kind == Kind::Rune && c.catalog_id == id)
        })
        .collect::<Option<_>>()
        .unwrap_or_default();
    let templates: Vec<&str> = (forced.iter())
        .flat_map(|&c| candidates[c].lines.iter().map(|l| l.template))
        .collect();
    let ranged: Vec<&str> = (candidates.iter())
        .filter(|c| c.kind.is_ranged())
        .flat_map(|c| c.lines.iter().filter(|l| !l.range.is_empty()).map(|l| l.template))
        .collect();
    let named = Named {
        templates: &templates,
        ranged: &ranged,
        known,
        site,
        candidates: &candidates,
        sockets,
    };
    let evidence = evidence(stats, on_item, &matches, line, blunt, &named);
    if evidence.iter().all(|e| e.in_range) && forced.is_empty() {
        return Some(Filler {
            sockets,
            line,
            filled: None,
        });
    }
    let mut search = Search {
        candidates: &candidates,
        evidence: &evidence,
        sockets: sockets as usize,
        forced: &forced,
        ways: Vec::new(),
        least_left: usize::MAX,
        splits: 0,
        tries: 0,
        gave_up: false,
    };
    let mut left: Vec<BTreeMap<String, u64>> = evidence.iter().map(|e| e.values.clone()).collect();
    let mut touched = vec![false; evidence.len()];
    search.walk(&mut left, &mut touched, 0, &mut Vec::new());
    if search.gave_up {
        eprintln!(
            "[Filler] {}: gave up after {} values tried and {} ways kept, filled, unnamed",
            known.name,
            search.tries,
            search.ways.len()
        );
    }
    let lines = (evidence.iter())
        .filter(|e| e.own.is_none())
        .map(|e| e.line)
        .collect();
    let mut filled = Filled {
        lines,
        ..Filled::default()
    };
    if !search.gave_up {
        name(&mut filled, &search, stats);
    }
    if filled.socketables.iter().filter(|s| s.kind == Kind::Rune).count() < forced.len() {
        filled.socketables = (forced.iter())
            .map(|&c| rune_alone(&candidates[c]))
            .collect();
        filled.added.clear();
    }
    Some(Filler {
        sockets,
        line,
        filled: Some(filled),
    })
}

fn rune_alone(candidate: &Candidate) -> Socketable {
    Socketable {
        name: candidate.name.clone(),
        kind: Kind::Rune,
        catalog_id: Some(candidate.catalog_id.clone()),
        lines: Vec::new(),
        rolls: Vec::new(),
    }
}

struct Named<'a> {
    templates: &'a [&'a str],
    ranged: &'a [&'a str],
    known: &'a KnownItem,
    site: &'static Site,
    candidates: &'a [Candidate],
    sockets: u32,
}

impl Named<'_> {
    fn fixed(&self, found: &LineMatch, name: &str) -> Option<u32> {
        let item = self.site.item(&self.known.catalog_id)?;
        let mut lines = Vec::new();
        if let Some(Lines::List(list)) = &item.lines {
            catalog::flatten(list, &mut lines);
        }
        (lines.iter())
            .filter(|l| found.template.as_deref() == Some(l.template) && catalog::params_fit(l, found))
            .find_map(|l| l.fixed.get(name))
            .and_then(|v| u32::try_from(v.unsigned_abs()).ok())
    }

    fn gems_add(&self, found: &LineMatch, name: &str, read: u64) -> Option<u32> {
        let fixed = self.fixed(found, name)?;
        let added = read.checked_sub(u64::from(fixed)).filter(|&added| added > 0)?;
        let amounts: Vec<u64> = (self.candidates.iter())
            .filter(|c| c.kind == Kind::Gem)
            .flat_map(|c| c.lines.iter())
            .filter(|l| found.template.as_deref() == Some(l.template) && catalog::params_fit(l, found))
            .filter_map(|l| l.fixed.get(name))
            .map(|v| v.unsigned_abs())
            .filter(|&v| v > 0)
            .collect();
        let mut sums = vec![0];
        for _ in 0..self.sockets {
            let more: Vec<u64> = (sums.iter())
                .flat_map(|s| amounts.iter().map(move |a| s + a))
                .filter(|&sum| sum <= added && !sums.contains(&sum))
                .collect();
            sums.extend(more);
        }
        sums.contains(&added).then_some(fixed)
    }
}

struct Evidence<'m> {
    line: usize,
    found: &'m LineMatch,
    values: BTreeMap<String, u64>,
    own: Option<(String, u32, u32)>,
    in_range: bool,
}

fn evidence<'m>(
    stats: &[String],
    on_item: &[OnItem],
    matches: &'m [LineMatch],
    socketed: usize,
    blunt: bool,
    named: &Named,
) -> Vec<Evidence<'m>> {
    let mut evidence = Vec::new();
    for i in 0..stats.len() {
        if i == socketed {
            continue;
        }
        let Some(found) = (matches.iter())
            .filter(|m| m.indexes == [i] && matches!(m.status, Status::Ok | Status::Corrected))
            .find(|m| m.template.is_some())
        else {
            continue;
        };
        let values: BTreeMap<String, u64> = (found.values.iter())
            .map(|(name, v)| (name.clone(), v.unsigned_abs()))
            .collect();
        let on = on_item.get(i).copied().unwrap_or_default();
        if blunt
            && found.template.as_deref() == Some(BLUNT_UNDEAD)
            && values.get("v") == Some(&50)
        {
            continue;
        }
        if !on.found {
            evidence.push(Evidence {
                line: i,
                found,
                values,
                own: None,
                in_range: false,
            });
            continue;
        }
        let rune_adds = (found.template.as_deref()).is_some_and(|t| named.templates.contains(&t));
        let ranged_adds = (found.template.as_deref()).is_some_and(|t| named.ranged.contains(&t));
        let Some(name) = values.keys().next().cloned().filter(|_| values.len() == 1) else {
            continue;
        };
        let (range, in_range) = match on.roll {
            Some(roll) if roll.value > roll.max || rune_adds => (Some((roll.min, roll.max)), false),
            Some(roll) if ranged_adds && roll.value >= roll.min => (Some((roll.min, roll.max)), true),
            None if rune_adds => (named.fixed(found, &name).map(|v| (v, v)), false),
            None if named.templates.is_empty() => (
                named.gems_add(found, &name, values[&name]).map(|v| (v, v)),
                false,
            ),
            _ => (None, false),
        };
        if let Some((min, max)) = range {
            evidence.push(Evidence {
                line: i,
                found,
                values,
                own: Some((name, min, max)),
                in_range,
            });
        }
    }
    evidence
}

struct Candidate {
    name: String,
    kind: Kind,
    catalog_id: String,
    known: Option<&'static KnownItem>,
    lines: Vec<CatalogLine<'static>>,
}

fn candidates(site: &'static Site, slot: &str) -> Vec<Candidate> {
    let mut out = Vec::new();
    for item in site.items() {
        match (item.kind.as_str(), item.group.as_deref(), item.base.as_deref()) {
            ("misc", Some(group @ ("rune" | "gem")), _) => {
                let Some(lines) = item.slots.get(slot) else {
                    continue;
                };
                let mut flat = Vec::new();
                catalog::flatten(lines, &mut flat);
                out.push(Candidate {
                    name: item.name.clone(),
                    kind: if group == "rune" { Kind::Rune } else { Kind::Gem },
                    catalog_id: item.id.clone(),
                    known: catalog::known(&item.id),
                    lines: flat,
                });
            }
            ("unique", _, Some("base:jew" | "base:cjw")) => {
                let Some(Lines::List(lines)) = &item.lines else {
                    continue;
                };
                let mut common = Vec::new();
                let mut options: Vec<&[ItemLine]> = Vec::new();
                for line in lines {
                    match line {
                        ItemLine::Choice { one_of } => options.extend(one_of.iter().map(|o| &o[..])),
                        line => catalog::flatten(std::slice::from_ref(line), &mut common),
                    }
                }
                if options.is_empty() {
                    out.push(Candidate {
                        name: item.name.clone(),
                        kind: Kind::UniqueJewel,
                        catalog_id: item.id.clone(),
                        known: catalog::known(&item.id),
                        lines: common,
                    });
                    continue;
                }
                for option in options {
                    let mut flat = common.clone();
                    catalog::flatten(option, &mut flat);
                    let templates: Vec<&str> = flat.iter().map(|l| l.template).collect();
                    let variant = site.attributes(Some(&item.id), None, None, &templates);
                    let (Some(element), Some(trigger)) =
                        (variant.get("element"), variant.get("trigger"))
                    else {
                        continue;
                    };
                    out.push(Candidate {
                        name: facet_name(element, trigger),
                        kind: Kind::Facet,
                        catalog_id: item.id.clone(),
                        known: catalog::known_row(&item.id, &variant),
                        lines: flat,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

fn facet_name(element: &str, trigger: &str) -> String {
    let title = |word: &str| {
        (word.split('-'))
            .map(|part| {
                let mut chars = part.chars();
                chars.next().map_or(String::new(), |c| {
                    c.to_uppercase().collect::<String>() + chars.as_str()
                })
            })
            .collect::<Vec<_>>()
            .join("-")
    };
    format!("Rainbow Facet: {} {}", title(element), title(trigger))
}

#[derive(Clone)]
struct Way {
    chosen: Vec<(usize, Vec<usize>)>,
    jewel: Vec<usize>,
    jewels_unknown: bool,
    own: Vec<Option<(u64, u64)>>,
}

struct Search<'a> {
    candidates: &'a [Candidate],
    evidence: &'a [Evidence<'a>],
    sockets: usize,
    forced: &'a [usize],
    ways: Vec<Way>,
    least_left: usize,
    splits: usize,
    tries: usize,
    gave_up: bool,
}

impl Search<'_> {
    fn walk(
        &mut self,
        left: &mut Vec<BTreeMap<String, u64>>,
        touched: &mut Vec<bool>,
        from: usize,
        chosen: &mut Vec<(usize, Vec<usize>)>,
    ) {
        if self.gave_up {
            return;
        }
        if let Some(&c) = self.forced.get(chosen.len()) {
            let mut laid = Vec::new();
            self.lay(c, 0, left, touched, &mut laid, chosen);
            return;
        }
        self.stop_here(left, touched, chosen);
        if chosen.len() == self.sockets {
            return;
        }
        let from = if chosen.len() == self.forced.len() { 0 } else { from };
        for c in from..self.candidates.len() {
            if !self.forced.is_empty() && self.candidates[c].kind == Kind::Rune {
                continue;
            }
            let mut laid = Vec::new();
            self.lay(c, 0, left, touched, &mut laid, chosen);
        }
    }

    fn lay(
        &mut self,
        c: usize,
        k: usize,
        left: &mut Vec<BTreeMap<String, u64>>,
        touched: &mut Vec<bool>,
        laid: &mut Vec<usize>,
        chosen: &mut Vec<(usize, Vec<usize>)>,
    ) {
        let candidate = &self.candidates[c];
        if k == candidate.lines.len() {
            let on_in_range = laid.iter().any(|&e| self.evidence[e].in_range);
            let on_others = laid.iter().any(|&e| self.evidence[e].own.is_none());
            if on_in_range && !on_others {
                return;
            }
            chosen.push((c, laid.clone()));
            self.walk(left, touched, c, chosen);
            chosen.pop();
            return;
        }
        let line = &candidate.lines[k];
        for e in 0..self.evidence.len() {
            if laid.contains(&e) || self.gave_up {
                continue;
            }
            if self.evidence[e].in_range && !(candidate.kind.is_ranged() && !line.range.is_empty()) {
                continue;
            }
            for after in fits(line, &self.evidence[e], &left[e]) {
                self.tries += 1;
                if self.tries > MOST_TRIES {
                    self.gave_up = true;
                }
                if self.gave_up {
                    break;
                }
                let (before, was) = (std::mem::replace(&mut left[e], after), touched[e]);
                touched[e] = true;
                laid.push(e);
                self.lay(c, k + 1, left, touched, laid, chosen);
                laid.pop();
                left[e] = before;
                touched[e] = was;
            }
        }
    }

    fn stop_here(
        &mut self,
        left: &[BTreeMap<String, u64>],
        touched: &[bool],
        chosen: &[(usize, Vec<usize>)],
    ) {
        let mut own = vec![None; self.evidence.len()];
        let mut jewel = Vec::new();
        for (e, ev) in self.evidence.iter().enumerate() {
            match &ev.own {
                Some((name, min, max)) => {
                    let value = left[e].get(name).copied().unwrap_or(0);
                    if value < u64::from(*min) || value > u64::from(*max) {
                        return;
                    }
                    own[e] = Some((value, value));
                }
                None if !touched[e] => jewel.push(ev.line),
                None if left[e].values().any(|&v| v > 0) => return,
                None => {}
            }
        }
        let free = self.sockets - chosen.len();
        if !jewel.is_empty() && free == 0 {
            return;
        }
        if jewel.len() > self.least_left {
            return;
        }
        self.splits += 1;
        if self.splits > MOST_SPLITS {
            self.gave_up = true;
            return;
        }
        if jewel.len() < self.least_left {
            self.least_left = jewel.len();
            self.ways.clear();
        }
        if let Some(way) = (self.ways.iter_mut()).find(|w| w.chosen == chosen && w.jewel == jewel) {
            for (span, add) in way.own.iter_mut().zip(own) {
                if let (Some((low, high)), Some((value, _))) = (span.as_mut(), add) {
                    *low = (*low).min(value);
                    *high = (*high).max(value);
                }
            }
            return;
        }
        self.ways.push(Way {
            chosen: chosen.to_vec(),
            jewels_unknown: !jewel.is_empty() && free > 1,
            jewel,
            own,
        });
        if self.ways.len() > MOST_WAYS {
            self.gave_up = true;
        }
    }
}

fn fits(line: &CatalogLine, evidence: &Evidence, left: &BTreeMap<String, u64>) -> Vec<BTreeMap<String, u64>> {
    let found = evidence.found;
    if found.template.as_deref() != Some(line.template) || !catalog::params_fit(line, found) {
        return Vec::new();
    }
    let mut after = left.clone();
    for (name, v) in line.fixed {
        let Some(n) = after.get_mut(name) else {
            continue;
        };
        let Some(rest) = n.checked_sub(v.unsigned_abs()) else {
            return Vec::new();
        };
        *n = rest;
    }
    let mut ways = vec![after];
    for (name, [low, high]) in line.range {
        let (low, high) = (low.unsigned_abs().min(high.unsigned_abs()), low.unsigned_abs().max(high.unsigned_abs()));
        let mut next = Vec::new();
        for way in &ways {
            let Some(&n) = way.get(name) else {
                next.push(way.clone());
                continue;
            };
            for v in low..=high.min(n) {
                let mut way = way.clone();
                way.insert(name.clone(), n - v);
                next.push(way);
            }
        }
        ways = next;
    }
    ways
}

fn name(filled: &mut Filled, search: &Search, stats: &[String]) {
    let names = |way: &Way| {
        let mut names: Vec<&str> = (way.chosen.iter())
            .map(|(c, _)| search.candidates[*c].name.as_str())
            .collect();
        if !way.jewel.is_empty() {
            names.push(JEWEL);
        }
        names.sort_unstable();
        names
    };
    let Some(first) = search.ways.first() else {
        return;
    };
    if first.jewels_unknown || search.ways.iter().any(|w| names(w) != names(first)) {
        return;
    }
    let mut touching = vec![0; search.evidence.len()];
    for (_, laid) in &first.chosen {
        for &e in laid {
            touching[e] += 1;
        }
    }
    for (c, laid) in &first.chosen {
        let candidate = &search.candidates[*c];
        let lines: Vec<usize> = (laid.iter())
            .filter(|&&e| search.evidence[e].own.is_none())
            .map(|&e| search.evidence[e].line)
            .collect();
        let rolls = match candidate.known.filter(|_| {
            matches!(candidate.kind, Kind::Facet | Kind::UniqueJewel)
        }) {
            Some(known) => {
                let texts: Vec<String> = lines.iter().map(|&i| stats[i].clone()).collect();
                let on = known.on_item(&texts, None);
                (laid.iter())
                    .filter(|&&e| search.evidence[e].own.is_none())
                    .zip(on)
                    .map(|(&e, on)| on.roll.filter(|_| touching[e] == 1))
                    .collect()
            }
            None => vec![None; lines.len()],
        };
        let mut pairs: Vec<(usize, Option<StatRoll>)> = lines.into_iter().zip(rolls).collect();
        pairs.sort_by_key(|(line, _)| *line);
        let (lines, rolls): (Vec<usize>, Vec<Option<StatRoll>>) = pairs.into_iter().unzip();
        filled.socketables.push(Socketable {
            name: candidate.name.clone(),
            kind: candidate.kind,
            catalog_id: Some(candidate.catalog_id.clone()),
            lines,
            rolls,
        });
    }
    if !first.jewel.is_empty() {
        filled.socketables.push(Socketable {
            name: JEWEL.to_string(),
            kind: Kind::Jewel,
            catalog_id: None,
            rolls: vec![None; first.jewel.len()],
            lines: first.jewel.clone(),
        });
    }
    for (e, evidence) in search.evidence.iter().enumerate() {
        let Some((name, _, _)) = &evidence.own else {
            continue;
        };
        let spans: Option<Vec<(u64, u64)>> = search.ways.iter().map(|w| w.own[e]).collect();
        let (Some(spans), Some(&read)) = (spans, evidence.values.get(name)) else {
            continue;
        };
        let low = spans.iter().map(|s| s.0).min().unwrap_or(0);
        let high = spans.iter().map(|s| s.1).max().unwrap_or(0);
        let own_range = if low == high {
            if evidence.in_range && low == read {
                continue;
            }
            None
        } else {
            let ranged = search.ways.iter().all(|w| {
                (w.chosen.iter()).any(|(c, laid)| laid.contains(&e) && search.candidates[*c].kind.is_ranged())
            });
            if high >= read || !ranged {
                continue;
            }
            Some((u32::try_from(low).unwrap_or(0), u32::try_from(high).unwrap_or(0)))
        };
        let own = (low + high) / 2;
        let by = (first.chosen.iter())
            .find(|(_, laid)| laid.contains(&e))
            .map(|(c, _)| search.candidates[*c].name.clone())
            .unwrap_or_default();
        filled.added.push(Added {
            line: evidence.line,
            own: u32::try_from(own).unwrap_or(0),
            amount: u32::try_from(read - own).unwrap_or(0),
            by,
            own_range,
        });
    }
}
