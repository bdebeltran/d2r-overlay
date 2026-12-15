use std::time::Duration;

use serde::Deserialize;

use crate::client::{ErrorBody, describe, not_the_site, read_body};
use crate::Site;

const POLL_EVERY: Duration = Duration::from_secs(3);
const FIRST_WAIT: Duration = Duration::from_secs(5);
const MAX_WAIT: Duration = Duration::from_secs(30);
const CODE_LIFE: Duration = Duration::from_secs(600);
const GRACE: Duration = Duration::from_secs(150);
const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, PartialEq)]
pub struct Code {
    pub code: String,
    pub expires_at: String,
    id: String,
    poll_secret: String,
}

impl std::fmt::Debug for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Code")
            .field("code", &"<set>")
            .field("expires_at", &self.expires_at)
            .field("id", &self.id)
            .field("poll_secret", &"<set>")
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Issued {
    id: String,
    code: String,
    poll_secret: String,
    expires_at: String,
}

#[derive(Clone, PartialEq)]
pub enum Poll {
    Pending,
    Token(String),
    Gone(Ended),
    Retry(String),
}

impl std::fmt::Debug for Poll {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Poll::Pending => f.write_str("Pending"),
            Poll::Token(_) => f.write_str("Token(<set>)"),
            Poll::Gone(ended) => f.debug_tuple("Gone").field(ended).finish(),
            Poll::Retry(why) => f.debug_tuple("Retry").field(why).finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Ended {
    Expired,
    Stopped(String),
}

pub struct Pairing {
    site: Site,
    http: reqwest::Client,
    poll_every: Duration,
    first_wait: Duration,
    code_life: Duration,
    grace: Duration,
}

impl Pairing {
    pub fn new(site: Site) -> Result<Pairing, String> {
        let site = Site::parse(&site.url)?;
        let http = crate::http_client(&site.url)
            .timeout(TIMEOUT)
            .build()
            .map_err(|e| format!("HTTP client: {e}"))?;
        Ok(Pairing {
            site,
            http,
            poll_every: POLL_EVERY,
            first_wait: FIRST_WAIT,
            code_life: CODE_LIFE,
            grace: GRACE,
        })
    }

    pub async fn issue(&self) -> Result<Code, String> {
        let body = serde_json::json!({ "deviceName": "overlay" });
        let request = self
            .http
            .post(format!("{}/api/v1/pairing", self.site.url))
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .body(body.to_string());
        let (status, body) = answer(request).await?;
        match status {
            201 => serde_json::from_slice::<Issued>(&body)
                .map(|issued| Code {
                    code: issued.code,
                    expires_at: issued.expires_at,
                    id: issued.id,
                    poll_secret: issued.poll_secret,
                })
                .map_err(|_| not_the_site(format!("HTTP {status} without a code, not the site's answer"))),
            _ => Err(trouble(status, &body)),
        }
    }

    pub async fn poll(&self, code: &Code) -> Poll {
        let mut url = match reqwest::Url::parse(&self.site.url) {
            Ok(url) => url,
            Err(e) => return Poll::Retry(not_the_site(format!("the site's address is no URL: {e}"))),
        };
        if let Ok(mut segments) = url.path_segments_mut() {
            segments
                .pop_if_empty()
                .extend(["api", "v1", "pairing", code.id.as_str()]);
        }
        let request = self
            .http
            .get(url)
            .header("Accept", "application/json")
            .header("X-Pairing-Secret", &code.poll_secret);
        let (status, body) = match answer(request).await {
            Ok(answer) => answer,
            Err(why) => return Poll::Retry(why),
        };
        judge_poll(status, &body)
    }

    pub async fn wait_for_approval(&self, code: &Code) -> Result<String, Ended> {
        tokio::time::timeout(self.code_life + self.grace, async {
            let mut wait = Wait::new(self.first_wait);
            loop {
                tokio::time::sleep(self.poll_every).await;
                match self.poll(code).await {
                    Poll::Pending => wait.reset(),
                    Poll::Token(token) => return Ok(token),
                    Poll::Gone(ended) => return Err(ended),
                    Poll::Retry(why) => {
                        let for_ = wait.next();
                        let why = crate::printable(&why);
                        eprintln!("[Stata] Pairing: {why}, asking again in {} s", for_.as_secs());
                        tokio::time::sleep(for_).await;
                    }
                }
            }
        })
        .await
        .unwrap_or(Err(Ended::Expired))
    }
}

async fn answer(request: reqwest::RequestBuilder) -> Result<(u16, Vec<u8>), String> {
    let response = request.send().await.map_err(|e| describe(&e))?;
    let status = response.status().as_u16();
    let location = response
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    if (300..=399).contains(&status) {
        return Err(not_the_site(format!(
            "redirected to {}, away from the site",
            location.as_deref().unwrap_or("nowhere")
        )));
    }
    let body = read_body(response)
        .await
        .map_err(|e| e.into_message(describe))?;
    Ok((status, body))
}

fn trouble(status: u16, body: &[u8]) -> String {
    match serde_json::from_slice::<ErrorBody>(body) {
        Ok(error) => format!("HTTP {status}: {}", error.error.message),
        Err(_) => format!("HTTP {status}"),
    }
}

fn judge_poll(status: u16, body: &[u8]) -> Poll {
    #[derive(Deserialize)]
    struct Approved {
        token: String,
    }
    let code = || {
        serde_json::from_slice::<ErrorBody>(body)
            .ok()
            .map(|b| b.error.code)
    };
    match status {
        202 => Poll::Pending,
        200 => match serde_json::from_slice::<Approved>(body) {
            Ok(approved) if !approved.token.is_empty() => Poll::Token(approved.token),
            _ => Poll::Retry(not_the_site(format!("HTTP {status} without the token, not the site's answer"))),
        },
        410 => Poll::Gone(match code().as_deref() {
            Some("pairing_consumed") => Ended::Stopped("already used".to_string()),
            Some("pairing_expired") | None => Ended::Expired,
            Some(other) => Ended::Stopped(other.to_string()),
        }),
        403 | 404 if code().is_some() => Poll::Gone(Ended::Stopped(trouble(status, body))),
        _ => Poll::Retry(trouble(status, body)),
    }
}

struct Wait {
    first: Duration,
    next: Duration,
}

impl Wait {
    fn new(first: Duration) -> Wait {
        Wait { first, next: first }
    }

    fn next(&mut self) -> Duration {
        let now = self.next;
        self.next = (self.next * 2).min(MAX_WAIT.max(self.first));
        now
    }

    fn reset(&mut self) {
        self.next = self.first;
    }
}
