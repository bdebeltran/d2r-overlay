use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};
use stata_client::pairing::{Ended, Pairing};
use stata_client::{
    CurrenciesReply, DraftSubmission, Economy, Item, Line, Listing, MarketReply, MarketRequest,
    ModelAnswer, PUBLIC_SITE, PriceReply, PriceRequest, Revoked, Site, currency_values, quote,
    revoke, search, submit_draft_once,
};
use std::error::Error;
use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;

const TOKEN_LIMIT: u64 = 64 * 1024;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("stata-account-transport: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let command = args
        .next()
        .ok_or("expected pair, revoke, quote, market, currency or draft")?;
    let site = Site::parse(args.next().as_deref().unwrap_or(PUBLIC_SITE))?;
    if args.next().is_some() {
        return Err("unexpected transport arguments".into());
    }
    match command.as_str() {
        "pair" => {
            if io::stdout().is_terminal() {
                return Err("run scripts/stata-account.py to pair through the keyring".into());
            }
            let pairing = Pairing::new(site.clone())?;
            let code = pairing.issue().await?;
            let mut browser = reqwest::Url::parse(&site.pair_url())?;
            browser.query_pairs_mut().append_pair("code", &code.code);
            emit(json!({"event": "open_browser", "url": browser.as_str()}))?;
            match pairing.wait_for_approval(&code).await {
                Ok(token) => emit(json!({"event": "paired", "token": token}))?,
                Err(Ended::Expired) => return Err("pairing expired".into()),
                Err(Ended::Stopped(_)) => return Err("pairing was refused or already used".into()),
            }
        }
        "revoke" => {
            if io::stdin().is_terminal() {
                return Err("run scripts/stata-account.py to sign out through the keyring".into());
            }
            let mut token = String::new();
            io::stdin()
                .take(TOKEN_LIMIT + 1)
                .read_to_string(&mut token)?;
            if token.is_empty() || token.len() as u64 > TOKEN_LIMIT {
                return Err("invalid credential length".into());
            }
            if let Revoked::NotTold(_) = revoke(&site.with_token(token)).await {
                return Err("the server did not confirm revocation".into());
            }
            emit(json!({"event": "revoked"}))?;
        }
        "quote" => {
            let input: LookupInput<PriceRequest> = read_lookup()?;
            let reply = quote(&site.with_token(input.token), &input.request).await?;
            emit(quote_response(reply))?;
        }
        "market" => {
            let input: LookupInput<MarketRequest> = read_lookup()?;
            let reply = search(&site.with_token(input.token), &input.request).await?;
            emit(market_response(reply))?;
        }
        "currency" => {
            #[derive(Deserialize)]
            struct CurrencyRequest {
                economy: Economy,
                currency_id: String,
            }
            let input: LookupInput<CurrencyRequest> = read_lookup()?;
            let reply =
                currency_values(&site.with_token(input.token), &input.request.economy).await?;
            emit(currency_response(reply, &input.request.currency_id))?;
        }
        "draft" => {
            #[derive(Deserialize)]
            struct DraftInput {
                key: String,
                economy: Economy,
                parse: Value,
                lines: Vec<Line>,
                crop_webp: String,
            }
            let input: LookupInput<DraftInput> = read_request(512 * 1024)?;
            let draft = input.request;
            let crop = base64::engine::general_purpose::STANDARD.decode(draft.crop_webp)?;
            let listing = Listing {
                key: draft.key,
                item: Item {
                    overlay_version: env!("CARGO_PKG_VERSION").into(),
                    parse: draft.parse,
                    lines: draft.lines,
                    economy: draft.economy,
                    look: None,
                    look_score: None,
                    capture: None,
                },
                crop,
            };
            let reply = submit_draft_once(&site.with_token(input.token), &listing).await?;
            emit(match reply {
                DraftSubmission::Accepted { id, confirm_url } => {
                    json!({"status": "accepted", "id": id, "confirm_url": confirm_url})
                }
                DraftSubmission::Rejected { status } => {
                    json!({"status": "rejected", "http_status": status})
                }
                DraftSubmission::RateLimited { retry_after } => {
                    json!({"status": "throttled", "retry_after": retry_after})
                }
                DraftSubmission::Uncertain => json!({"status": "uncertain"}),
            })?;
        }
        _ => return Err("expected pair, revoke, quote, market, currency or draft".into()),
    }
    Ok(())
}

#[derive(Deserialize)]
struct LookupInput<T> {
    token: String,
    request: T,
}

fn read_lookup<T: serde::de::DeserializeOwned>() -> Result<LookupInput<T>, Box<dyn Error>> {
    read_request(TOKEN_LIMIT)
}

fn read_request<T: serde::de::DeserializeOwned>(
    limit: u64,
) -> Result<LookupInput<T>, Box<dyn Error>> {
    if io::stdin().is_terminal() {
        return Err("the account request must be supplied on standard input".into());
    }
    let mut bytes = Vec::new();
    io::stdin().take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err("account request exceeds the input limit".into());
    }
    let payload: LookupInput<T> = serde_json::from_slice(&bytes)?;
    if payload.token.is_empty() || payload.token.len() as u64 > TOKEN_LIMIT {
        return Err("invalid account credential length".into());
    }
    Ok(payload)
}

fn currency_response(reply: CurrenciesReply, id: &str) -> Value {
    match reply {
        CurrenciesReply::Answer { list, .. } => {
            match list.items.iter().find(|value| value.item == id) {
                Some(value) => json!({
                    "status": "currency",
                    "ber": value.ber,
                    "basis": list.basis,
                    "as_of": list.as_of,
                }),
                None => json!({"status": "no_currency_value"}),
            }
        }
        CurrenciesReply::Unauthorized => json!({"status": "unauthorized"}),
        CurrenciesReply::Throttled(wait) => {
            json!({"status": "throttled", "retry_after": wait.as_secs()})
        }
        CurrenciesReply::Unavailable(_) => json!({"status": "unavailable"}),
        CurrenciesReply::Failed(_) | CurrenciesReply::Unchanged => json!({"status": "failed"}),
    }
}

fn market_response(reply: MarketReply) -> Value {
    match reply {
        MarketReply::Answer(market)
            if market.asks.is_empty() && market.sales.is_empty() && market.summary.is_none() =>
        {
            json!({"status": "no_matches"})
        }
        MarketReply::Answer(market) => json!({"status": "market", "market": market}),
        MarketReply::Unauthorized => json!({"status": "unauthorized"}),
        MarketReply::Throttled(wait) => {
            json!({"status": "throttled", "retry_after": wait.as_secs()})
        }
        MarketReply::Unavailable(_) => json!({"status": "unavailable"}),
        MarketReply::Failed(_) => json!({"status": "failed"}),
    }
}

fn quote_response(reply: PriceReply) -> Value {
    match reply {
        PriceReply::Answer(prices) => match prices.model {
            ModelAnswer::Priced {
                price: Some(price),
                copies,
                ..
            } => json!({
                "status": "priced",
                "count": price.count,
                "rune": price.rune,
                "basis": price.basis,
                "copies": copies,
                "as_of": prices.as_of,
            }),
            ModelAnswer::Priced { price: None, .. } | ModelAnswer::None { .. } => {
                json!({"status": "no_estimate"})
            }
            ModelAnswer::Declined { .. } => json!({"status": "refused"}),
        },
        PriceReply::Unauthorized => json!({"status": "unauthorized"}),
        PriceReply::Throttled(wait) => {
            json!({"status": "throttled", "retry_after": wait.as_secs()})
        }
        PriceReply::Unavailable(_) => json!({"status": "unavailable"}),
        PriceReply::Refused(_) => json!({"status": "refused"}),
        PriceReply::Failed(_) => json!({"status": "failed"}),
    }
}

fn emit(value: Value) -> Result<(), Box<dyn Error>> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &value)?;
    writeln!(stdout)?;
    stdout.flush()?;
    Ok(())
}
