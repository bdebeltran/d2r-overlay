use indexmap::IndexMap;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize)]
pub struct Catalog {
    pub catalog: Version,
    pub templates: Vec<Template>,
    pub dictionaries: IndexMap<String, IndexMap<String, Entry>>,
    pub items: Vec<Item>,
    #[serde(default)]
    pub variants: Vec<VariantRule>,
    pub currencies: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub version: String,
    #[serde(rename = "dataBuild")]
    pub _data_build: u32,
    pub format: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Template {
    pub id: String,
    pub text: String,
    #[serde(rename = "match")]
    pub patterns: Vec<String>,
    pub values: Vec<String>,
    pub params: Vec<String>,
    pub on_items: bool,
    pub per_level: Option<PerLevel>,
    #[serde(default)]
    pub stats: Vec<u32>,
    #[serde(default)]
    pub fixed: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    #[serde(rename = "retired")]
    pub _retired: bool,
}

impl Template {
    pub fn fixed(&self, name: &str) -> Option<&str> {
        self.fixed.get(name)?.as_str()
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct PerLevel {
    #[serde(rename = "shift")]
    pub _shift: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LadderOnly {
    pub first_season: u32,
    pub last_season: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Entry {
    pub name: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(rename = "class")]
    pub _class: Option<String>,
    #[serde(rename = "code")]
    pub _code: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub base: Option<String>,
    #[serde(default)]
    pub upgrades: Vec<Upgrade>,
    pub set: Option<String>,
    pub sockets: Option<[i64; 2]>,
    pub ladder_only: Option<LadderOnly>,
    #[serde(default)]
    pub types: Vec<String>,
    #[serde(rename = "type")]
    pub item_type: Option<String>,
    pub tier: Option<String>,
    pub class: Option<String>,
    pub level_req: Option<u32>,
    pub str_req: Option<u32>,
    pub dex_req: Option<u32>,
    pub defense: Option<Defense>,
    pub damage: Option<serde_json::Value>,
    pub max_sockets: Option<[u32; 3]>,
    #[serde(rename = "ethereal")]
    pub _ethereal: Option<serde_json::Value>,
    #[serde(default)]
    pub unique_only: bool,
    #[serde(default)]
    pub runes: Vec<String>,
    #[serde(default)]
    #[serde(rename = "allowedBases")]
    pub _allowed_bases: Vec<String>,
    pub size: Option<Size>,
    pub group: Option<String>,
    pub code: Option<String>,
    #[serde(rename = "stackable")]
    pub _stackable: Option<bool>,
    pub lines: Option<Lines>,
    #[serde(default)]
    pub tiers: Vec<Tier>,
    #[serde(default)]
    #[serde(rename = "granted")]
    pub _granted: Vec<Granted>,
    #[serde(default)]
    pub slots: BTreeMap<String, Vec<ItemLine>>,
    #[serde(default)]
    #[serde(rename = "items")]
    pub _items: Vec<String>,
    #[serde(default)]
    pub partial: Vec<Tier>,
    #[serde(default)]
    pub full: Vec<ItemLine>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Upgrade {
    pub base: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Size {
    pub w: u8,
    pub h: u8,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Defense {
    Range([i64; 2]),
    ByQuality {
        normal: Option<[i64; 2]>,
        ethereal: Option<[i64; 2]>,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct VariantRule {
    pub item: Option<String>,
    pub base: Option<String>,
    pub quality: Option<String>,
    pub attribute: String,
    pub from: VariantFrom,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VariantFrom {
    pub templates: Vec<String>,
    #[serde(default)]
    pub map: BTreeMap<String, String>,
    pub value: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Lines {
    List(Vec<ItemLine>),
    ByType(BTreeMap<String, Vec<ItemLine>>),
}

#[derive(Debug, Clone, Deserialize)]
pub struct Tier {
    #[serde(rename = "pieces")]
    pub _pieces: Option<u32>,
    #[serde(rename = "with")]
    pub _with: Option<String>,
    pub lines: Vec<ItemLine>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Granted {
    #[serde(rename = "source")]
    pub _source: String,
    #[serde(rename = "qualities")]
    pub _qualities: Vec<String>,
    #[serde(default)]
    #[serde(rename = "oneOf")]
    pub _one_of: Vec<Vec<ItemLine>>,
    #[serde(rename = "line")]
    pub _line: Option<ItemLine>,
    #[serde(rename = "upTo")]
    pub _up_to: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ItemLine {
    Choice {
        #[serde(rename = "oneOf")]
        one_of: Vec<Vec<ItemLine>>,
    },
    Line {
        template: String,
        #[serde(default)]
        fixed: BTreeMap<String, i64>,
        #[serde(default)]
        range: BTreeMap<String, [i64; 2]>,
        #[serde(default)]
        params: BTreeMap<String, ParamKeys>,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ParamKeys {
    One(i64),
    Any(Vec<i64>),
}

#[derive(Deserialize)]
struct ForMatching {
    catalog: Version,
    templates: Vec<Template>,
    dictionaries: IndexMap<String, IndexMap<String, Entry>>,
    #[serde(default)]
    currencies: Vec<String>,
}

#[derive(Deserialize)]
struct RawItems {
    #[serde(default)]
    items: Vec<serde_json::Value>,
    #[serde(default)]
    variants: Vec<serde_json::Value>,
}

impl Catalog {
    pub fn from_json(json: &str) -> serde_json::Result<Catalog> {
        serde_json::from_str(json)
    }

    pub fn from_json_lenient(json: &str) -> serde_json::Result<(Catalog, Vec<String>)> {
        let mut catalog = Catalog::from_json_for_matching(json)?;
        let raw: RawItems = serde_json::from_str(json)?;
        let mut skipped = Vec::new();
        for value in raw.items {
            let id = value["id"].as_str().unwrap_or("(no id)").to_string();
            match serde_json::from_value::<Item>(value) {
                Ok(item) => catalog.items.push(item),
                Err(e) => skipped.push(format!("{id}: {e}")),
            }
        }
        for value in raw.variants {
            let of = (value["item"].as_str())
                .or(value["base"].as_str())
                .unwrap_or("(no item)");
            let id = format!("variant rule {of} {}", value["attribute"]);
            match serde_json::from_value::<VariantRule>(value) {
                Ok(rule) => catalog.variants.push(rule),
                Err(e) => skipped.push(format!("{id}: {e}")),
            }
        }
        Ok((catalog, skipped))
    }

    pub fn from_json_for_matching(json: &str) -> serde_json::Result<Catalog> {
        let slim: ForMatching = serde_json::from_str(json)?;
        Ok(Catalog {
            catalog: slim.catalog,
            templates: slim.templates,
            dictionaries: slim.dictionaries,
            items: Vec::new(),
            variants: Vec::new(),
            currencies: slim.currencies,
        })
    }
}
