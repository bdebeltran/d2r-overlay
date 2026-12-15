use stata_catalog::catalog::{Defense, Item, Template, VariantRule};
use stata_catalog::{Catalog, Matcher};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

pub const CATALOG_DIR: &str = "data";
const CATALOG_MAX: u64 = 64 * 1024 * 1024;

pub struct Site {
    pub version: String,
    pub matcher: Matcher,
    templates: HashMap<String, Template>,
    names: BTreeMap<String, BTreeMap<String, String>>,
    items: Vec<Item>,
    by_id: HashMap<String, usize>,
    variants: Vec<VariantRule>,
}

static SITE: OnceLock<Option<Site>> = OnceLock::new();

pub fn load() {
    get();
}

pub fn get() -> Option<&'static Site> {
    load_from(Path::new(CATALOG_DIR))
}

/// Load the process catalog from the supplied directory on first use.
pub fn load_from(dir: &Path) -> Option<&'static Site> {
    SITE.get_or_init(|| {
        let started = Instant::now();
        for path in catalog_files(dir) {
            match read(&path) {
                Ok((site, skipped_items)) => {
                    eprintln!(
                        "Catalog {} loaded: {} templates, {} items ({} ms).",
                        path.display(),
                        site.templates.len(),
                        site.items.len(),
                        started.elapsed().as_millis()
                    );
                    for skipped in site.matcher.skipped() {
                        eprintln!("Catalog template left out: {}", skipped);
                    }
                    for skipped in skipped_items {
                        eprintln!("Catalog item or rule left out: {}", skipped);
                    }
                    return Some(site);
                }
                Err(e) => eprintln!(
                    "Catalog {} not loaded ({}); trying an older one.",
                    path.display(),
                    e
                ),
            }
        }
        eprintln!(
            "No catalog: no item is known by name and lines the lexicon lacks stay uppercase (no \
             {}/catalog-*.json loads).",
            dir.display()
        );
        None
    })
    .as_ref()
}

fn catalog_version(file_name: &str) -> Option<Vec<u64>> {
    let version = file_name.strip_prefix("catalog-")?.strip_suffix(".json")?;
    version.split('-').map(|n| n.parse().ok()).collect()
}

pub fn catalog_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(Vec<u64>, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let version = catalog_version(entry.file_name().to_str()?)?;
            Some((version, entry.path()))
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    files.into_iter().map(|(_, path)| path).collect()
}

fn read(path: &Path) -> Result<(Site, Vec<String>), String> {
    let json = crate::read_capped_text(path, CATALOG_MAX).map_err(|e| e.to_string())?;
    let (catalog, skipped) = Catalog::from_json_lenient(&json).map_err(|e| e.to_string())?;
    let matcher = Matcher::new(&catalog)?;
    let names = (catalog.dictionaries.iter())
        .map(|(dictionary, entries)| {
            let names = (entries.iter())
                .filter_map(|(key, entry)| Some((key.clone(), entry.name.clone()?)))
                .collect();
            (dictionary.clone(), names)
        })
        .collect();
    let by_id = (catalog.items.iter().enumerate())
        .map(|(i, item)| (item.id.clone(), i))
        .collect();
    Ok((
        Site {
            version: catalog.catalog.version,
            matcher,
            templates: (catalog.templates.into_iter())
                .map(|t| (t.id.clone(), t))
                .collect(),
            names,
            items: catalog.items,
            by_id,
            variants: catalog.variants,
        },
        skipped,
    ))
}

impl Site {
    pub fn template(&self, id: &str) -> Option<&Template> {
        self.templates.get(id)
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn item(&self, id: &str) -> Option<&Item> {
        self.by_id.get(id).map(|&i| &self.items[i])
    }

    pub fn name(&self, dictionary: &str, key: &str) -> Option<&str> {
        self.names.get(dictionary)?.get(key).map(String::as_str)
    }

    pub fn base_named(&self, name: &str) -> Option<&Item> {
        let name = stata_catalog::normalize(name);
        (self.items.iter())
            .filter(|item| item.kind == "base" && stata_catalog::normalize(&item.name) == name)
            .min_by_key(|item| item.unique_only)
    }

    pub fn base_in(&self, name: &str) -> Option<&Item> {
        let padded = format!(" {} ", name.to_uppercase());
        (self.items.iter())
            .filter(|item| matches!(item.kind.as_str(), "base" | "misc"))
            .filter(|item| padded.contains(&format!(" {} ", item.name.to_uppercase())))
            .max_by_key(|item| {
                (
                    item.kind == "base",
                    item.name.len(),
                    !item.unique_only,
                    std::cmp::Reverse(item.id.as_str()),
                )
            })
    }

    pub fn reader_bases(&self) -> reader::lines::Bases {
        reader::lines::Bases::new(
            (self.items.iter())
                .filter(|item| matches!(item.kind.as_str(), "base" | "misc"))
                .map(|item| item.name.clone()),
        )
    }

    pub fn base_by_numbers(&self, numbers: &BaseNumbers) -> Option<&Item> {
        let eth = |n: u32| if numbers.ethereal { n * 3 / 2 } else { n };
        let enhanced = |n: u32, percent: Option<u32>| n * (100 + percent.unwrap_or(0)) / 100;
        let required = |n: Option<u32>| {
            let n = n.unwrap_or(0);
            if numbers.ethereal { n.saturating_sub(10) } else { n }
        };
        let mut shown: Vec<_> = numbers.damage.clone();
        shown.sort_unstable();
        let fits: Vec<(&Item, bool)> = (self.items.iter())
            .filter(|base| base.kind == "base" && !base.unique_only)
            .filter(|base| {
                required(base.str_req) == numbers.strength
                    && required(base.dex_req) == numbers.dexterity
                    && base.level_req.unwrap_or(0) == numbers.level
                    && base.class.as_deref() == numbers.class.as_deref()
            })
            .filter_map(|base| match numbers.defense {
                Some(defense) => {
                    let (min, max) = base_defense(base)?;
                    let exact = match numbers.enhanced_defense {
                        Some(percent) => defense == enhanced(eth(max + 1), Some(percent)),
                        None => defense <= eth(max),
                    };
                    (defense >= eth(min)).then_some((base, exact))
                }
                None if !shown.is_empty() => {
                    let mut hands = base_damage(base);
                    hands.sort_unstable();
                    let same_hands = hands.len() == shown.len()
                        && hands.iter().zip(&shown).all(|(base, shown)| base.0 == shown.0);
                    let at_or_above = hands.iter().zip(&shown).all(|(base, shown)| {
                        shown.1 >= eth(base.1) && shown.2 >= eth(base.2)
                    });
                    let percent = numbers.enhanced_damage;
                    let exact = hands.iter().zip(&shown).all(|(base, shown)| {
                        shown.1 == enhanced(eth(base.1), percent)
                            && shown.2 == enhanced(eth(base.2), percent)
                    });
                    (same_hands && at_or_above).then_some((base, exact))
                }
                None => None,
            })
            .collect();
        match fits.as_slice() {
            [(base, _)] => Some(base),
            _ => {
                let mut exact = fits.iter().filter(|(_, exact)| *exact);
                match (exact.next(), exact.next()) {
                    (Some((base, _)), None) => Some(base),
                    _ => None,
                }
            }
        }
    }

    pub fn attributes(
        &self,
        item: Option<&str>,
        base: Option<&str>,
        quality: Option<&str>,
        templates: &[&str],
    ) -> BTreeMap<String, String> {
        let mut attributes = BTreeMap::new();
        for rule in &self.variants {
            let applies = match &rule.item {
                Some(id) => item == Some(id.as_str()),
                None => {
                    item.is_none()
                        && rule.base.is_some()
                        && rule.base.as_deref() == base
                        && rule.quality.as_deref() == quality
                }
            };
            if !applies {
                continue;
            }
            let value = (templates.iter())
                .filter(|t| rule.from.templates.iter().any(|r| r == *t))
                .find_map(|t| match (rule.from.map.get(*t), &rule.from.value) {
                    (Some(mapped), _) => Some(mapped.clone()),
                    (None, Some(field)) => {
                        let field = field.strip_prefix("fixed.")?;
                        Some(self.template(t)?.fixed(field)?.to_string())
                    }
                    (None, None) => None,
                });
            if let Some(value) = value {
                attributes.insert(rule.attribute.clone(), value);
            }
        }
        attributes
    }
}

#[derive(Debug, Default)]
pub struct BaseNumbers {
    pub strength: u32,
    pub dexterity: u32,
    pub level: u32,
    pub class: Option<String>,
    pub defense: Option<u32>,
    pub damage: Vec<(&'static str, u32, u32)>,
    pub ethereal: bool,
    pub enhanced_defense: Option<u32>,
    pub enhanced_damage: Option<u32>,
}

fn base_damage(base: &Item) -> Vec<(&'static str, u32, u32)> {
    let Some(hands) = base.damage.as_ref().and_then(|d| d.as_object()) else {
        return Vec::new();
    };
    ["oneHand", "twoHand", "throw"]
        .into_iter()
        .filter_map(|hand| {
            let range = hands.get(hand)?.as_array()?;
            let n = |i: usize| u32::try_from(range.get(i)?.as_u64()?).ok();
            Some((hand, n(0)?, n(1)?))
        })
        .collect()
}

pub fn base_defense(base: &Item) -> Option<(u32, u32)> {
    match base.defense {
        Some(Defense::Range([min, max])) => {
            Some((u32::try_from(min).ok()?, u32::try_from(max).ok()?))
        }
        _ => None,
    }
}

pub fn most_sockets(base: &Item) -> u32 {
    base.max_sockets
        .map_or(0, |sockets| sockets.into_iter().max().unwrap_or(0))
}
