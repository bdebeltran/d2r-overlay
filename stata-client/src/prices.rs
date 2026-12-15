use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::Config;
use crate::client::ErrorBody;

const THROTTLED: Duration = Duration::from_secs(60);
pub(crate) const PRICE_TIMEOUT: Duration = Duration::from_secs(4);
const MOST_FILLERS: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Economy {
    pub mode: String,
    pub ladder: bool,
    pub game: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceItem {
    pub template_id: Option<u32>,
    pub catalog_id: Option<String>,
    pub name: String,
    pub rarity: String,
    pub base: Option<String>,
    pub stats: Vec<String>,
    pub defense: Option<u32>,
    pub ethereal: bool,
    pub unidentified: bool,
    pub sockets: u32,
    #[serde(default, skip_serializing)]
    pub socketed: Option<Vec<String>>,
    #[serde(default, skip_serializing)]
    pub socketed_rolls: Option<Vec<Option<SocketedRolls>>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SocketedRolls {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enemy_resistance: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_damage: Option<u32>,
}

impl SocketedRolls {
    pub fn is_empty(&self) -> bool {
        *self == SocketedRolls::default()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceRequest {
    pub economy: Economy,
    #[serde(serialize_with = "item_with_fillers")]
    pub item: PriceItem,
}

#[derive(Serialize)]
struct WirePriceItem<'a> {
    #[serde(flatten)]
    item: &'a PriceItem,
    #[serde(skip_serializing_if = "Option::is_none")]
    socketed: Option<&'a Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    socketed_rolls: Option<&'a Vec<Option<SocketedRolls>>>,
}

impl PriceItem {
    pub fn with_fillers(&self) -> impl Serialize + '_ {
        WirePriceItem {
            item: self,
            socketed: self.socketed.as_ref(),
            socketed_rolls: self.socketed_rolls.as_ref(),
        }
    }
}

fn item_with_fillers<S: serde::Serializer>(item: &PriceItem, serializer: S) -> Result<S::Ok, S::Error> {
    item.with_fillers().serialize(serializer)
}

impl PriceRequest {
    pub fn body(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Prices {
    pub tier: String,
    pub as_of: Option<String>,
    pub model: ModelAnswer,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ModelAnswer {
    Priced {
        grade: Option<String>,
        x_typical: f64,
        copies: u32,
        price: Option<RunePrice>,
        scale: Option<Box<PriceScale>>,
        filled: Option<Box<FilledPrice>>,
    },
    None { why: String },
    Declined { why: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunePrice {
    pub rune: String,
    pub count: f64,
    pub ber: Option<f64>,
    pub basis: String,
}

impl RunePrice {
    pub fn last_season(&self) -> bool {
        self.basis == "last season"
    }

    fn from_json(price: &serde_json::Value) -> Option<RunePrice> {
        let positive = |x: f64| x.is_finite() && x > 0.0;
        let rune = price.get("rune")?.as_str()?.trim();
        let count = price.get("count")?.as_f64()?;
        if rune.is_empty() || !positive(count) {
            return None;
        }
        let basis = (price.get("basis").and_then(|b| b.as_str())).unwrap_or("current");
        Some(RunePrice {
            rune: rune.to_string(),
            count,
            ber: price.get("ber").and_then(|b| b.as_f64()).filter(|&b| positive(b)),
            basis: basis.to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PriceScale {
    Spread {
        ordinary: ScaleAnchor,
        good: ScaleAnchor,
        top: Option<ScaleAnchor>,
        copies: u32,
    },
    Flat {
        ordinary: ScaleAnchor,
        low_ber: f64,
        high_ber: f64,
        copies: u32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScaleAnchor {
    pub rune: String,
    pub count: f64,
    pub ber: Option<f64>,
}

impl PriceScale {
    fn from_json(scale: &serde_json::Value) -> Option<PriceScale> {
        let positive = |x: f64| x.is_finite() && x > 0.0;
        let number = |key: &str| scale.get(key)?.as_f64().filter(|&x| positive(x));
        let copies = u32::try_from(scale.get("copies")?.as_u64()?).ok()?;
        let flat = match scale.get("flat") {
            None | Some(serde_json::Value::Null) => false,
            Some(flat) => flat.as_bool()?,
        };
        let ordinary = ScaleAnchor::from_json(scale.get("ordinary")?)?;
        if flat {
            return Some(PriceScale::Flat {
                ordinary,
                low_ber: number("low_ber")?,
                high_ber: number("high_ber")?,
                copies,
            });
        }
        let top = match scale.get("top") {
            None | Some(serde_json::Value::Null) => None,
            Some(top) => Some(ScaleAnchor::from_json(top)?),
        };
        Some(PriceScale::Spread {
            ordinary,
            good: ScaleAnchor::from_json(scale.get("good")?)?,
            top,
            copies,
        })
    }
}

impl ScaleAnchor {
    fn from_json(anchor: &serde_json::Value) -> Option<ScaleAnchor> {
        let positive = |x: f64| x.is_finite() && x > 0.0;
        let rune = anchor.get("rune")?.as_str()?.trim();
        let count = anchor.get("count")?.as_f64().filter(|&c| positive(c))?;
        if rune.is_empty() {
            return None;
        }
        let ber = match anchor.get("ber") {
            None | Some(serde_json::Value::Null) => None,
            Some(ber) => Some(ber.as_f64().filter(|&b| positive(b))?),
        };
        Some(ScaleAnchor {
            rune: rune.to_string(),
            count,
            ber,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FilledPrice {
    pub fillers: Vec<FillerPrice>,
    pub sum: Option<ScaleAnchor>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FillerPrice {
    pub id: String,
    pub name: Option<String>,
    pub price: Option<ScaleAnchor>,
    pub kind: Option<String>,
    pub floor: bool,
}

impl FilledPrice {
    fn from_json(filled: &serde_json::Value) -> Option<FilledPrice> {
        let fillers = filled.get("fillers")?.as_array()?;
        if fillers.len() > MOST_FILLERS {
            return None;
        }
        let fillers = (fillers.iter())
            .map(|filler| {
                let id = filler.get("id")?.as_str()?.trim();
                if id.is_empty() {
                    return None;
                }
                Some(FillerPrice {
                    id: id.to_string(),
                    name: optional(filler.get("name"), |n| n.as_str().map(str::to_string))?,
                    price: optional(filler.get("price"), ScaleAnchor::from_json)?,
                    kind: optional(filler.get("kind"), |k| k.as_str().map(str::to_string))?,
                    floor: optional(filler.get("floor"), serde_json::Value::as_bool)?.unwrap_or(false),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(FilledPrice {
            fillers,
            sum: optional(filled.get("sum"), ScaleAnchor::from_json)?,
        })
    }
}

fn optional<T>(value: Option<&serde_json::Value>, read: impl Fn(&serde_json::Value) -> Option<T>) -> Option<Option<T>> {
    match value {
        None | Some(serde_json::Value::Null) => Some(None),
        Some(value) => read(value).map(Some),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PriceReply {
    Answer(Prices),
    Unauthorized,
    Throttled(Duration),
    Unavailable(String),
    Refused(String),
    Failed(String),
}

#[derive(Deserialize)]
struct AnswerJson {
    #[serde(default)]
    tier: String,
    as_of: Option<String>,
    model: ModelJson,
}

#[derive(Deserialize)]
struct ModelJson {
    status: String,
    grade: Option<String>,
    x_typical: Option<f64>,
    copies: Option<u32>,
    why: Option<String>,
    price: Option<serde_json::Value>,
    scale: Option<serde_json::Value>,
    filled: Option<serde_json::Value>,
}

/// Request a single price without opening a listing queue or background workers.
pub async fn quote(config: &Config, request: &PriceRequest) -> Result<PriceReply, String> {
    let site = crate::Site::parse(&config.url)?;
    let config = site.with_token(config.token.clone());
    let http = crate::http_client(&config.url)
        .build()
        .map_err(|error| format!("HTTP client: {error}"))?;
    Ok(ask(&http, &config, request).await)
}

pub(crate) async fn ask(
    http: &reqwest::Client,
    config: &Config,
    request: &PriceRequest,
) -> PriceReply {
    let url = format!("{}/api/v1/prices", config.url);
    let request = http
        .post(url)
        .bearer_auth(&config.token)
        .timeout(PRICE_TIMEOUT)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .body(request.body());
    let response = match request.send().await {
        Ok(response) => response,
        Err(e) => return PriceReply::Unavailable(crate::client::describe(&e)),
    };
    let status = response.status().as_u16();
    let retry_after = (response.headers().get("retry-after"))
        .and_then(|v| v.to_str().ok())
        .and_then(crate::client::retry_after);
    if status == 429 {
        return PriceReply::Throttled(retry_after.map_or(THROTTLED, Duration::from_secs));
    }
    let body = match crate::client::read_body(response).await {
        Ok(body) => body,
        Err(e) => {
            return PriceReply::Unavailable(e.into_message(crate::client::describe));
        }
    };
    let site_error = serde_json::from_slice::<ErrorBody>(&body).ok().map(|b| b.error);
    match status {
        200 => match parse(&body) {
            Ok(prices) => PriceReply::Answer(prices),
            Err(why) => PriceReply::Failed(why),
        },
        401 if site_error.is_some() => PriceReply::Unauthorized,
        503 => PriceReply::Unavailable(site_error.map_or("the site answered 503".into(), |e| e.message)),
        _ => {
            let why = match site_error {
                Some(error) => format!("{} ({})", error.message, error.code),
                None => format!("the site answered {status}"),
            };
            if status == 422 { PriceReply::Refused(why) } else { PriceReply::Failed(why) }
        }
    }
}

fn parse(body: &[u8]) -> Result<Prices, String> {
    let answer: AnswerJson =
        serde_json::from_slice(body).map_err(|e| format!("prices JSON: {e}"))?;
    let model = answer.model;
    let why = || model.why.clone().unwrap_or_default();
    let model = match model.status.as_str() {
        "priced" => match (model.x_typical, model.copies) {
            (Some(x_typical), Some(copies)) => {
                let price = model.price.as_ref().and_then(RunePrice::from_json);
                let scale = (model.scale.as_ref().filter(|_| price.is_some())).and_then(PriceScale::from_json).map(Box::new);
                let filled = (model.filled.as_ref().filter(|_| price.is_some())).and_then(FilledPrice::from_json).map(Box::new);
                ModelAnswer::Priced {
                    grade: model.grade.clone(),
                    x_typical,
                    copies,
                    price,
                    scale,
                    filled,
                }
            }
            _ => return Err("prices JSON: priced without its x_typical or copies".into()),
        },
        "none" => ModelAnswer::None { why: why() },
        "declined" => ModelAnswer::Declined { why: why() },
        other => ModelAnswer::None {
            why: format!("status {other:?}"),
        },
    };
    Ok(Prices {
        tier: answer.tier,
        as_of: answer.as_of,
        model,
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_request_preserves_socketed_rolls_through_json() {
        let request = serde_json::json!({
            "economy": {"mode": "softcore", "ladder": false, "game": "rotw"},
            "item": {
                "template_id": 1,
                "catalog_id": "unique:fixture",
                "name": "Fixture",
                "rarity": "Unique",
                "base": "Cap",
                "stats": ["+10 to Life"],
                "defense": 5,
                "ethereal": false,
                "unidentified": false,
                "sockets": 1,
                "socketed": ["unique-jewel:fixture"],
                "socketed_rolls": [{"element": "fire", "skill_damage": 5}],
            },
        });
        let payload: PriceRequest = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(serde_json::to_value(payload).unwrap(), request);
    }
}
