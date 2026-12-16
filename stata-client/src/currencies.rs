use std::time::Duration;

use serde::Deserialize;

use crate::Config;
use crate::client::ErrorBody;
use crate::prices::Economy;

const THROTTLED: Duration = Duration::from_secs(60);
const CURRENCIES_TIMEOUT: Duration = Duration::from_secs(6);
const MOST_ITEMS: usize = 256;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CurrencyList {
    #[serde(default)]
    pub as_of: Option<String>,
    #[serde(default)]
    pub basis: Option<String>,
    #[serde(default)]
    pub ber_in_bu: Option<f64>,
    #[serde(default)]
    pub items: Vec<CurrencyValue>,
}

impl CurrencyList {
    pub fn last_season(&self) -> bool {
        self.basis.as_deref() == Some("last season")
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct CurrencyValue {
    pub item: String,
    #[serde(default)]
    pub name: String,
    pub ber: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CurrenciesReply {
    Answer { list: CurrencyList, etag: Option<String> },
    Unchanged,
    Unauthorized,
    Throttled(Duration),
    Unavailable(String),
    Failed(String),
}

/// Fetch current currency values for an explicit economy without background workers.
pub async fn currency_values(config: &Config, economy: &Economy) -> Result<CurrenciesReply, String> {
    let site = crate::Site::parse(&config.url)?;
    let config = site.with_token(config.token.clone());
    let http = crate::http_client(&config.url)
        .build()
        .map_err(|error| format!("HTTP client: {error}"))?;
    Ok(ask(&http, &config, economy, None).await)
}

pub(crate) async fn ask(http: &reqwest::Client, config: &Config, economy: &Economy, etag: Option<&str>) -> CurrenciesReply {
    let mut request = http
        .get(format!("{}/api/v1/currencies", config.url))
        .query(&[
            ("mode", economy.mode.as_str()),
            ("ladder", if economy.ladder { "1" } else { "0" }),
            ("game", economy.game.as_str()),
        ])
        .bearer_auth(&config.token)
        .timeout(CURRENCIES_TIMEOUT)
        .header("Accept", "application/json");
    if let Some(etag) = etag {
        request = request.header("If-None-Match", etag);
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(e) => return CurrenciesReply::Unavailable(crate::client::describe(&e)),
    };
    let status = response.status().as_u16();
    let header = |name: &str| {
        (response.headers().get(name))
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let (etag, retry_after) = (header("etag"), header("retry-after"));
    match status {
        304 => return CurrenciesReply::Unchanged,
        429 => {
            let wait = retry_after.as_deref().and_then(crate::client::retry_after);
            return CurrenciesReply::Throttled(wait.map_or(THROTTLED, Duration::from_secs));
        }
        _ => {}
    }
    let body = match crate::client::read_body(response).await {
        Ok(body) => body,
        Err(e) => return CurrenciesReply::Unavailable(e.into_message(crate::client::describe)),
    };
    let site_error = serde_json::from_slice::<ErrorBody>(&body).ok().map(|b| b.error);
    match status {
        200 => match parse(&body) {
            Ok(list) => CurrenciesReply::Answer { list, etag },
            Err(why) => CurrenciesReply::Failed(why),
        },
        401 if site_error.is_some() => CurrenciesReply::Unauthorized,
        503 => CurrenciesReply::Unavailable(site_error.map_or("the site answered 503".into(), |e| e.message)),
        _ => CurrenciesReply::Failed(match site_error {
            Some(error) => format!("{} ({})", error.message, error.code),
            None => format!("the site answered {status}"),
        }),
    }
}

fn parse(body: &[u8]) -> Result<CurrencyList, String> {
    let mut list: CurrencyList = serde_json::from_slice(body).map_err(|e| format!("currencies JSON: {e}"))?;
    let mut seen = std::collections::HashSet::new();
    list.items.truncate(MOST_ITEMS);
    list.items.retain(|value| {
        value.ber.is_finite() && value.ber > 0.0 && !value.item.trim().is_empty() && seen.insert(value.item.clone())
    });
    list.ber_in_bu = list.ber_in_bu.filter(|b| b.is_finite() && *b > 0.0);
    Ok(list)
}
