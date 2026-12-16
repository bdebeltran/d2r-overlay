use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::Config;
use crate::client::ErrorBody;
use crate::prices::{Economy, PriceItem};

const THROTTLED: Duration = Duration::from_secs(60);
pub(crate) const MARKET_TIMEOUT: Duration = Duration::from_secs(6);
const MOST_ASKS: usize = 5;
const MOST_SALES: usize = 10;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketRequest {
    pub economy: Economy,
    pub item: MarketItem,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketItem {
    #[serde(flatten)]
    pub item: PriceItem,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socketed: Option<Vec<String>>,
}

impl MarketRequest {
    pub fn body(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Market {
    pub unit: Option<String>,
    #[serde(default)]
    pub values: BTreeMap<String, f64>,
    #[serde(default)]
    pub asks: Vec<MarketAsk>,
    #[serde(default)]
    pub sales: Vec<MarketSale>,
    #[serde(default)]
    pub summary: Option<MarketSummary>,
    #[serde(default)]
    pub matched: Option<Matched>,
    #[serde(default)]
    pub nearest: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct MarketAsk {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub listed_at: Option<String>,
    #[serde(default)]
    pub relisted: Option<Relisted>,
    #[serde(default = "one")]
    pub quantity: u32,
    #[serde(default = "lot")]
    pub price_unit: String,
    #[serde(default)]
    pub prices: Vec<Vec<CurrencyPart>>,
    #[serde(default)]
    pub value: Option<f64>,
    #[serde(default)]
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct MarketSale {
    #[serde(default)]
    pub url: Option<String>,
    pub sold_at: String,
    #[serde(default)]
    pub listed_at: Option<String>,
    #[serde(default)]
    pub listed_reliable: bool,
    #[serde(default = "one")]
    pub quantity: u32,
    #[serde(default = "lot")]
    pub price_unit: String,
    #[serde(default)]
    pub paid: Option<Vec<CurrencyPart>>,
    #[serde(default)]
    pub prices: Vec<Vec<CurrencyPart>>,
    #[serde(default)]
    pub value: Option<f64>,
    #[serde(default)]
    pub lines: Vec<String>,
    #[serde(default)]
    pub others: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Relisted {
    pub count: u32,
    #[serde(default)]
    pub oldest_listed_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct MarketSummary {
    pub n: u32,
    pub from: String,
    pub to: String,
    pub median: f64,
    #[serde(default)]
    pub q1: Option<f64>,
    #[serde(default)]
    pub q3: Option<f64>,
    #[serde(default)]
    pub median_sale: Option<MedianSale>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct MedianSale {
    pub paid: Vec<CurrencyPart>,
    #[serde(default = "one")]
    pub quantity: u32,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Matched {
    #[serde(default)]
    pub margin: Option<f64>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct CurrencyPart {
    pub currency: String,
    pub qty: f64,
}

fn one() -> u32 {
    1
}

fn lot() -> String {
    "lot".into()
}

#[derive(Debug, Clone, PartialEq)]
pub enum MarketReply {
    Answer(Box<Market>),
    Unauthorized,
    Throttled(Duration),
    Unavailable(String),
    Failed(String),
}

/// Search comparable listings and sales without starting background workers.
pub async fn search(config: &Config, request: &MarketRequest) -> Result<MarketReply, String> {
    let site = crate::Site::parse(&config.url)?;
    let config = site.with_token(config.token.clone());
    let http = crate::http_client(&config.url)
        .build()
        .map_err(|error| format!("HTTP client: {error}"))?;
    Ok(ask(&http, &config, request).await)
}

pub(crate) async fn ask(http: &reqwest::Client, config: &Config, request: &MarketRequest) -> MarketReply {
    let url = format!("{}/api/v1/market", config.url);
    let request = http
        .post(url)
        .bearer_auth(&config.token)
        .timeout(MARKET_TIMEOUT)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .body(request.body());
    let response = match request.send().await {
        Ok(response) => response,
        Err(e) => return MarketReply::Unavailable(crate::client::describe(&e)),
    };
    let status = response.status().as_u16();
    let retry_after = (response.headers().get("retry-after"))
        .and_then(|v| v.to_str().ok())
        .and_then(crate::client::retry_after);
    if status == 429 {
        return MarketReply::Throttled(retry_after.map_or(THROTTLED, Duration::from_secs));
    }
    let body = match crate::client::read_body(response).await {
        Ok(body) => body,
        Err(e) => return MarketReply::Unavailable(e.into_message(crate::client::describe)),
    };
    let site_error = serde_json::from_slice::<ErrorBody>(&body).ok().map(|b| b.error);
    match status {
        200 => match parse(&body) {
            Ok(market) => MarketReply::Answer(Box::new(market)),
            Err(why) => MarketReply::Failed(why),
        },
        401 if site_error.is_some() => MarketReply::Unauthorized,
        503 => MarketReply::Unavailable(site_error.map_or("the site answered 503".into(), |e| e.message)),
        _ => MarketReply::Failed(match site_error {
            Some(error) => format!("{} ({})", error.message, error.code),
            None => format!("the site answered {status}"),
        }),
    }
}

fn parse(body: &[u8]) -> Result<Market, String> {
    let mut market: Market = serde_json::from_slice(body).map_err(|e| format!("market JSON: {e}"))?;
    let positive = |x: &f64| x.is_finite() && *x > 0.0;
    let tidy = |parts: &mut Vec<CurrencyPart>| {
        parts.retain(|p| positive(&p.qty) && !p.currency.trim().is_empty());
    };
    let tidy_all = |groups: &mut Vec<Vec<CurrencyPart>>| {
        groups.iter_mut().for_each(tidy);
        groups.retain(|group| !group.is_empty());
    };
    market.values.retain(|_, v| positive(v));
    market.asks.retain_mut(|ask| {
        let offers = ask.prices.is_empty();
        tidy_all(&mut ask.prices);
        ask.value = ask.value.filter(positive);
        offers || !ask.prices.is_empty()
    });
    market.asks.truncate(MOST_ASKS);
    for sale in &mut market.sales {
        tidy_all(&mut sale.prices);
        if let Some(paid) = &mut sale.paid {
            tidy(paid);
        }
        sale.paid = sale.paid.take().filter(|paid| !paid.is_empty());
        sale.value = sale.value.filter(positive);
    }
    market.sales.truncate(MOST_SALES);
    market.summary = market.summary.take().filter(|s| s.n > 0 && positive(&s.median)).map(|mut s| {
        s.q1 = s.q1.filter(positive);
        s.q3 = s.q3.filter(positive);
        if let Some(sale) = &mut s.median_sale {
            tidy(&mut sale.paid);
        }
        s.median_sale = s.median_sale.filter(|sale| !sale.paid.is_empty());
        s
    });
    Ok(market)
}
