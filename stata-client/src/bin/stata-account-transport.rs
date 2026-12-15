use serde::Deserialize;
use serde_json::{Value, json};
use stata_client::pairing::{Ended, Pairing};
use stata_client::{
    ModelAnswer, PUBLIC_SITE, PriceReply, PriceRequest, Revoked, Site, quote, revoke,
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
    let command = args.next().ok_or("expected pair, revoke or quote")?;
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
            if io::stdin().is_terminal() {
                return Err("a quote requires an account request on standard input".into());
            }
            #[derive(Deserialize)]
            struct QuoteInput {
                token: String,
                request: PriceRequest,
            }
            let mut input = Vec::new();
            io::stdin().take(TOKEN_LIMIT + 1).read_to_end(&mut input)?;
            if input.len() as u64 > TOKEN_LIMIT {
                return Err("quote request exceeds the input limit".into());
            }
            let input: QuoteInput = serde_json::from_slice(&input)?;
            if input.token.is_empty() {
                return Err("quote requires a credential".into());
            }
            let reply = quote(&site.with_token(input.token), &input.request).await?;
            emit(quote_response(reply))?;
        }
        _ => return Err("expected pair, revoke or quote".into()),
    }
    Ok(())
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
