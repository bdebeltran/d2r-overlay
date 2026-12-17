use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::multipart::{Form, Part};
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::currencies::{self, CurrenciesReply};
use crate::looks::{self, Looks};
use crate::market::{self, MarketReply, MarketRequest};
use crate::prices::{self, Economy, PriceReply, PriceRequest};
use crate::runes::{self, RunesReply};
use crate::queue::{self, Queue};
use crate::reports::{self, Answer, ReadReport, ReportQueue, Reported};
use crate::tz::{self, Polled, TzAlert};
use crate::{Config, Listing};

const TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

const REVOKE_TIMEOUT: Duration = Duration::from_secs(8);

const TICK: Duration = Duration::from_secs(15);

const LOOKS_REFRESH: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Sent {
        id: String,
        url: String,
        replayed: bool,
    },
    Queued { reason: String },
    Refused {
        status: u16,
        code: String,
        message: String,
    },
    Failed(String),
    AfterPairing,
}

impl Outcome {
    pub fn unauthorized(&self) -> bool {
        match self {
            Outcome::Refused { status: 401, code, .. } => code != "unexpected_answer",
            Outcome::AfterPairing => true,
            _ => false,
        }
    }

    pub fn panel_text(&self) -> String {
        match self {
            Outcome::Sent { .. } => "Sent, confirm it on the site".to_string(),
            Outcome::Queued { reason } => format!("Not sent yet ({reason}), will retry"),
            Outcome::Refused { message, .. } => message.clone(),
            Outcome::Failed(why) => format!("Not sent: {why}"),
            Outcome::AfterPairing => {
                "Not sent: stata.gg dropped the pairing. Sends once paired again".to_string()
            }
        }
    }
}

#[derive(Debug, PartialEq)]
enum Attempt {
    Done(Outcome),
    Retry(String),
    Later { reason: String, wait: u64, cap: bool },
}

const DAILY_CAP: &str = "unconfirmed_daily_limit";

const MAX_RETRY_AFTER: u64 = 24 * 3600;

#[derive(Clone, PartialEq)]
pub enum WebLogin {
    Url(String),
    Failed { why: String, unauthorized: bool },
}

impl std::fmt::Debug for WebLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WebLogin::Url(_) => f.write_str("Url(<set>)"),
            WebLogin::Failed { why, unauthorized } => f
                .debug_struct("Failed")
                .field("why", why)
                .field("unauthorized", unauthorized)
                .finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Revoked {
    Ended,
    NotTold(String),
}

#[derive(Deserialize)]
struct Created {
    id: String,
    url: String,
}

#[derive(Deserialize)]
pub(crate) struct ErrorBody {
    pub error: SiteError,
}

#[derive(Deserialize)]
pub(crate) struct SiteError {
    pub code: String,
    pub message: String,
}

type Build = Box<dyn FnOnce() -> Result<Listing, String> + Send>;
type Done = Box<dyn FnOnce(Option<Listing>, Outcome) + Send>;
type LinkDone = Box<dyn FnOnce(WebLogin) + Send>;
type ReportBuild = Box<dyn FnOnce() -> Result<ReadReport, String> + Send>;
type ReportDone = Box<dyn FnOnce(Reported) + Send>;
type RunesDone = Box<dyn FnOnce(RunesReply) + Send>;
type CurrenciesDone = Box<dyn FnOnce(CurrenciesReply) + Send>;
enum Press {
    List(Build, Done),
    Report(ReportBuild, ReportDone),
    WebLogin(LinkDone),
    Runes(Economy, Option<String>, RunesDone),
    Currencies(Economy, Option<String>, CurrenciesDone),
}
struct PriceAsk {
    request: PriceRequest,
    still_wanted: Box<dyn Fn() -> bool + Send>,
    on_done: Box<dyn FnOnce(PriceReply) + Send>,
}
struct MarketQuery {
    request: MarketRequest,
    still_wanted: Box<dyn Fn() -> bool + Send>,
    on_done: Box<dyn FnOnce(MarketReply) + Send>,
}
type Retried = Arc<Mutex<Option<Box<dyn Fn(&str, &Outcome) + Send + Sync>>>>;
type Unauthorized = Arc<Mutex<Option<Box<dyn Fn() + Send + Sync>>>>;
type TzAlerts = Arc<Mutex<TzSlot>>;
type TellTz = Arc<dyn Fn(&[TzAlert]) + Send + Sync>;

#[derive(Default)]
struct TzSlot {
    alerts: Vec<TzAlert>,
    tell: Option<TellTz>,
}

#[derive(Clone)]
pub struct StataHandle {
    presses: mpsc::UnboundedSender<Press>,
    prices: mpsc::UnboundedSender<PriceAsk>,
    markets: mpsc::UnboundedSender<MarketQuery>,
    retried: Retried,
    unauthorized: Unauthorized,
    looks: Arc<Mutex<Option<Arc<Looks>>>>,
    tz_alerts: TzAlerts,
    stopped: Arc<AtomicBool>,
    stop: Arc<tokio::sync::Notify>,
    thread: Arc<Mutex<Option<std::thread::JoinHandle<()>>>>,
}

impl StataHandle {
    pub fn stop(&self) {
        self.stopped.store(true, Relaxed);
        self.stop.notify_one();
        let thread = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(thread) = thread
            && thread.thread().id() != std::thread::current().id()
            && thread.join().is_err()
        {
            eprintln!("[Stata] The client's thread panicked");
        }
    }

    pub fn looks(&self) -> Option<Arc<Looks>> {
        self.looks.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn build_and_send(
        &self,
        build: impl FnOnce() -> Result<Listing, String> + Send + 'static,
        on_done: impl FnOnce(Option<Listing>, Outcome) + Send + 'static,
    ) {
        if let Err(mpsc::error::SendError(Press::List(_, on_done))) =
            self.presses.send(Press::List(Box::new(build), Box::new(on_done)))
        {
            on_done(None, Outcome::Failed("the stata thread has stopped".into()));
        }
    }

    pub fn report(
        &self,
        build: impl FnOnce() -> Result<ReadReport, String> + Send + 'static,
        on_done: impl FnOnce(Reported) + Send + 'static,
    ) {
        if let Err(mpsc::error::SendError(Press::Report(_, on_done))) =
            self.presses.send(Press::Report(Box::new(build), Box::new(on_done)))
        {
            on_done(Reported::Failed("the stata thread has stopped".into()));
        }
    }

    pub fn web_login(&self, on_done: impl FnOnce(WebLogin) + Send + 'static) {
        if let Err(mpsc::error::SendError(Press::WebLogin(on_done))) =
            self.presses.send(Press::WebLogin(Box::new(on_done)))
        {
            on_done(WebLogin::Failed {
                why: "the stata thread has stopped".into(),
                unauthorized: false,
            });
        }
    }

    pub fn runes(&self, economy: Economy, etag: Option<String>, on_done: impl FnOnce(RunesReply) + Send + 'static) {
        if let Err(mpsc::error::SendError(Press::Runes(_, _, on_done))) =
            self.presses.send(Press::Runes(economy, etag, Box::new(on_done)))
        {
            on_done(RunesReply::Failed("the stata thread has stopped".into()));
        }
    }

    pub fn currencies(&self, economy: Economy, etag: Option<String>, on_done: impl FnOnce(CurrenciesReply) + Send + 'static) {
        if let Err(mpsc::error::SendError(Press::Currencies(_, _, on_done))) =
            self.presses.send(Press::Currencies(economy, etag, Box::new(on_done)))
        {
            on_done(CurrenciesReply::Failed("the stata thread has stopped".into()));
        }
    }

    pub fn price(
        &self,
        request: PriceRequest,
        still_wanted: impl Fn() -> bool + Send + 'static,
        on_done: impl FnOnce(PriceReply) + Send + 'static,
    ) {
        let ask = PriceAsk {
            request,
            still_wanted: Box::new(still_wanted),
            on_done: Box::new(on_done),
        };
        if let Err(mpsc::error::SendError(ask)) = self.prices.send(ask) {
            (ask.on_done)(PriceReply::Failed("the stata thread has stopped".into()));
        }
    }

    pub fn market(
        &self,
        request: MarketRequest,
        still_wanted: impl Fn() -> bool + Send + 'static,
        on_done: impl FnOnce(MarketReply) + Send + 'static,
    ) {
        let ask = MarketQuery {
            request,
            still_wanted: Box::new(still_wanted),
            on_done: Box::new(on_done),
        };
        if let Err(mpsc::error::SendError(ask)) = self.markets.send(ask) {
            (ask.on_done)(MarketReply::Failed("the stata thread has stopped".into()));
        }
    }

    pub fn on_retried(&self, on_retried: impl Fn(&str, &Outcome) + Send + Sync + 'static) {
        *self.retried.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(on_retried));
    }

    pub fn on_unauthorized(&self, on_unauthorized: impl Fn() + Send + Sync + 'static) {
        *self.unauthorized.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(Box::new(on_unauthorized));
    }

    pub fn on_tz_alerts(&self, on_tz_alerts: impl Fn(&[TzAlert]) + Send + Sync + 'static) {
        let tell: TellTz = Arc::new(on_tz_alerts);
        let alerts = {
            let mut slot = self.tz_alerts.lock().unwrap_or_else(|e| e.into_inner());
            slot.tell = Some(tell.clone());
            slot.alerts.clone()
        };
        if !alerts.is_empty() {
            tell(&alerts);
        }
    }
}

fn tell_tz(slot: &TzAlerts, alerts: Vec<TzAlert>) {
    let tell = {
        let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
        if slot.alerts == alerts {
            return;
        }
        slot.alerts = alerts.clone();
        slot.tell.clone()
    };
    if let Some(tell) = tell {
        tell(&alerts);
    }
}

fn tell_unauthorized(unauthorized: &Unauthorized, outcome: &Outcome) {
    if outcome.unauthorized() {
        tell_refused(unauthorized);
    }
}

fn tell_refused(unauthorized: &Unauthorized) {
    if let Some(tell) = unauthorized.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        tell();
    }
}

pub struct StataClient {
    config: Config,
    http: reqwest::Client,
    queue: Queue,
    paired: bool,
    stopped: Arc<AtomicBool>,
    listings_held: AtomicU64,
    reports: ReportQueue,
    reports_held: AtomicU64,
    reports_daily: AtomicU64,
}

impl StataClient {
    pub fn new(config: Config, queue_dir: impl Into<PathBuf>) -> Result<StataClient, String> {
        let http = crate::http_client(&config.url)
            .timeout(TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(|e| format!("HTTP client: {e}"))?;
        let queue_dir = queue_dir.into();
        Ok(StataClient {
            config,
            http,
            reports: ReportQueue::new(queue_dir.join("reports")),
            reports_held: AtomicU64::new(0),
            reports_daily: AtomicU64::new(0),
            queue: Queue::new(queue_dir),
            paired: false,
            stopped: Arc::default(),
            listings_held: AtomicU64::new(0),
        })
    }

    pub fn paired(mut self) -> Self {
        self.paired = true;
        self
    }

    async fn poll_tz(&self, etag: &mut Option<String>) -> Polled {
        tz::poll(&self.http, &self.config, etag).await
    }

    pub async fn runes(&self, economy: &Economy, etag: Option<&str>) -> RunesReply {
        runes::ask(&self.http, &self.config, economy, etag).await
    }

    pub async fn currencies(&self, economy: &Economy, etag: Option<&str>) -> CurrenciesReply {
        currencies::ask(&self.http, &self.config, economy, etag).await
    }

    pub async fn price(&self, request: &PriceRequest) -> PriceReply {
        prices::ask(&self.http, &self.config, request).await
    }

    pub async fn market(&self, request: &MarketRequest) -> MarketReply {
        market::ask(&self.http, &self.config, request).await
    }

    pub async fn send(&self, listing: &Listing) -> Outcome {
        match self.post(listing).await {
            Attempt::Done(outcome @ Outcome::Sent { .. }) => {
                match self.queue.remove(&listing.key) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        eprintln!("[Stata] Queue entry {}: {}", listing.key, e)
                    }
                    _ => {}
                }
                outcome
            }
            Attempt::Done(outcome) if self.keeps(&outcome) => {
                match self.queue.push(listing, &outcome.panel_text(), queue::now(), 0) {
                    Ok(()) => Outcome::AfterPairing,
                    Err(e) => Outcome::Failed(format!("the queue failed: {e}")),
                }
            }
            Attempt::Done(outcome) => {
                if let Outcome::Refused { status, code, message } = &outcome {
                    let why = format!("HTTP {status} {code}: {message}");
                    if let Err(e) = self.queue.keep_refused(listing, &why, queue::now()) {
                        eprintln!("[Stata] Refused listing {} not kept: {}", listing.key, e);
                    }
                }
                outcome
            }
            Attempt::Retry(reason) => match self.queue.push(listing, &reason, queue::now(), 0) {
                Ok(()) => Outcome::Queued { reason },
                Err(e) => Outcome::Failed(format!("{reason}, and the queue failed: {e}")),
            },
            Attempt::Later { reason, wait, cap } => {
                let now = queue::now();
                if cap {
                    self.hold_listings(now, wait, &reason);
                }
                match self.queue.push(listing, &reason, now, wait) {
                    Ok(()) => Outcome::Queued { reason },
                    Err(e) => Outcome::Failed(format!("{reason}, and the queue failed: {e}")),
                }
            }
        }
    }

    fn hold_listings(&self, now: u64, wait: u64, why: &str) {
        let until = now.saturating_add(wait);
        if self.listings_held.fetch_max(until, Relaxed) < until {
            println!("[Stata] Listings held for {} min: {}", wait.div_ceil(60), crate::printable(why));
        }
    }

    pub async fn retry_due(&self) -> Vec<(String, Outcome)> {
        self.retry_due_at(queue::now()).await
    }

    async fn retry_due_at(&self, now: u64) -> Vec<(String, Outcome)> {
        let due = match self.queue.due(now) {
            Ok(due) => due,
            Err(e) => {
                eprintln!("[Stata] Queue unreadable: {e}");
                return Vec::new();
            }
        };
        let mut done = Vec::new();
        for entry in due {
            if self.stopped.load(Relaxed) {
                break;
            }
            if self.listings_held.load(Relaxed) > now {
                continue;
            }
            let item = entry.item.clone();
            let crop = match self.queue.crop(&entry.key) {
                Ok(crop) => crop,
                Err(e) => {
                    let why = format!("crop missing: {e}");
                    let _ = self.queue.give_up(&entry, &why);
                    done.push((entry.key, Outcome::Failed(why)));
                    continue;
                }
            };
            let listing = Listing {
                key: entry.key.clone(),
                item,
                crop,
            };
            let (outcome, kept) = match self.post(&listing).await {
                Attempt::Done(outcome @ Outcome::Sent { .. }) => {
                    let kept = self.queue.remove(&entry.key);
                    (outcome, kept)
                }
                Attempt::Done(outcome) if self.keeps(&outcome) => (Outcome::AfterPairing, Ok(())),
                Attempt::Done(outcome) => {
                    let kept = self.queue.give_up(&entry, &outcome.panel_text());
                    (outcome, kept)
                }
                Attempt::Retry(reason) => {
                    let kept = self.queue.failed_again(&entry, &reason, now, 0);
                    (Outcome::Queued { reason }, kept)
                }
                Attempt::Later { reason, wait, cap } => {
                    if cap {
                        self.hold_listings(now, wait, &reason);
                    }
                    let kept = self.queue.failed_again(&entry, &reason, now, wait);
                    (Outcome::Queued { reason }, kept)
                }
            };
            if let Err(e) = kept {
                eprintln!("[Stata] Queue entry {}: {}", entry.key, e);
            }
            let refused = outcome == Outcome::AfterPairing;
            done.push((entry.key, outcome));
            if refused {
                break;
            }
        }
        done
    }

    pub async fn send_report(&self, report: &ReadReport) -> Reported {
        let now = queue::now();
        if self.reports_daily.load(Relaxed) > now {
            return Reported::DailyLimit;
        }
        match reports::post(&self.http, &self.config, report).await {
            Answer::Done(sent @ Reported::Sent { .. }) => {
                if let Err(e) = self.reports.remove(&report.key) {
                    eprintln!("[Stata] Waiting report {}: {}", report.key, e);
                }
                sent
            }
            Answer::Done(refused) if self.paired && refused.unauthorized() => {
                match self.reports.push(report, &refused.panel_text(), now, 0) {
                    Ok(()) => Reported::AfterPairing,
                    Err(e) => Reported::Failed(format!("the report folder failed: {e}")),
                }
            }
            Answer::Done(answer) => answer,
            Answer::Later { reason, wait, full } => {
                if full {
                    self.hold_reports(now, wait, &reason);
                }
                match self.reports.push(report, &reason, now, wait) {
                    Ok(()) => Reported::Kept { reason },
                    Err(e) => Reported::Failed(format!("{reason}, and the report folder failed: {e}")),
                }
            }
            Answer::DailyLimit { wait } => {
                self.reports_daily_until(now, wait);
                Reported::DailyLimit
            }
        }
    }

    fn hold_reports(&self, now: u64, wait: u64, why: &str) {
        let until = now.saturating_add(wait);
        if self.reports_held.fetch_max(until, Relaxed) < until {
            println!("[Stata] Reports held for {} min: {}", wait.div_ceil(60), crate::printable(why));
        }
    }

    fn reports_daily_until(&self, now: u64, wait: u64) {
        let until = now.saturating_add(wait);
        if self.reports_daily.fetch_max(until, Relaxed) < until {
            println!("[Stata] Daily report limit reached: no report for {} h", wait.div_ceil(3600));
        }
    }

    pub async fn retry_reports(&self) -> Vec<(String, Reported)> {
        self.retry_reports_at(queue::now()).await
    }

    pub(crate) async fn retry_reports_at(&self, now: u64) -> Vec<(String, Reported)> {
        if self.reports_daily.load(Relaxed) > now || self.reports_held.load(Relaxed) > now {
            return Vec::new();
        }
        let due = match self.reports.due(now) {
            Ok(due) => due,
            Err(e) => {
                eprintln!("[Stata] Waiting reports unreadable: {e}");
                return Vec::new();
            }
        };
        let mut done = Vec::new();
        for waiting in due {
            if self.stopped.load(Relaxed) {
                break;
            }
            let report = match self.reports.load(&waiting) {
                Ok(report) => report,
                Err(e) => {
                    let _ = self.reports.remove(&waiting.key);
                    done.push((waiting.key, Reported::Failed(format!("its picture is gone: {e}"))));
                    continue;
                }
            };
            let (reported, kept, stop) = match reports::post(&self.http, &self.config, &report).await {
                Answer::Done(sent @ Reported::Sent { .. }) => (sent, self.reports.remove(&waiting.key), false),
                Answer::Done(refused) if self.paired && refused.unauthorized() => (Reported::AfterPairing, Ok(()), true),
                Answer::Done(answer) => (answer, self.reports.remove(&waiting.key), false),
                Answer::Later { reason, wait, full } => {
                    if full {
                        self.hold_reports(now, wait, &reason);
                    }
                    let kept = self.reports.failed_again(&waiting, &reason, now, wait);
                    (Reported::Kept { reason }, kept, full)
                }
                Answer::DailyLimit { wait } => {
                    self.reports_daily_until(now, wait);
                    (Reported::DailyLimit, self.reports.remove(&waiting.key), true)
                }
            };
            if let Err(e) = kept {
                eprintln!("[Stata] Waiting report {}: {}", waiting.key, e);
            }
            let stop = stop || reported.unauthorized();
            done.push((waiting.key, reported));
            if stop {
                break;
            }
        }
        done
    }

    fn keeps(&self, outcome: &Outcome) -> bool {
        self.paired && outcome.unauthorized()
    }

    pub fn start(self) -> std::io::Result<StataHandle> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (presses, mut pressed) = mpsc::unbounded_channel::<Press>();
        let (prices, asked) = mpsc::unbounded_channel::<PriceAsk>();
        let (markets, queried) = mpsc::unbounded_channel::<MarketQuery>();
        let retried: Retried = Arc::default();
        let tell = retried.clone();
        let unauthorized: Unauthorized = Arc::default();
        let (refused, refused_retry) = (unauthorized.clone(), unauthorized.clone());
        let (refused_price, refused_market) = (unauthorized.clone(), unauthorized.clone());
        let looks: Arc<Mutex<Option<Arc<Looks>>>> = Arc::default();
        let looks_slot = looks.clone();
        let tz_alerts: TzAlerts = Arc::default();
        let (tz_slot, refused_tz) = (tz_alerts.clone(), unauthorized.clone());
        let stopped = self.stopped.clone();
        let stop = Arc::new(tokio::sync::Notify::new());
        let stop_wait = stop.clone();
        let client = Arc::new(self);
        let thread = std::thread::Builder::new()
            .name("stata".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let retrier = client.clone();
                    tokio::spawn(refresh_looks(client.clone(), looks_slot));
                    tokio::spawn(poll_tz_alerts(client.clone(), tz_slot, refused_tz));
                    let prices_stop = Arc::new(tokio::sync::Notify::new());
                    let pricer = tokio::spawn(ask_prices(
                        client.clone(),
                        asked,
                        refused_price,
                        prices_stop.clone(),
                    ));
                    let markets_stop = Arc::new(tokio::sync::Notify::new());
                    let marketer = tokio::spawn(ask_markets(
                        client.clone(),
                        queried,
                        refused_market,
                        markets_stop.clone(),
                    ));
                    tokio::spawn(async move {
                        let mut ticks = tokio::time::interval(TICK);
                        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                        loop {
                            ticks.tick().await;
                            if retrier.stopped.load(Relaxed) {
                                return;
                            }
                            for (key, outcome) in retrier.retry_due().await {
                                println!("[Stata] Queued {}: {}", key, crate::printable(&outcome.panel_text()));
                                tell_unauthorized(&refused_retry, &outcome);
                                if let Some(tell) =
                                    tell.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
                                {
                                    tell(&key, &outcome);
                                }
                            }
                            for (key, reported) in retrier.retry_reports().await {
                                println!("[Stata] Report {}: {}", key, crate::printable(&reported.panel_text()));
                                if reported.unauthorized() {
                                    tell_refused(&refused_retry);
                                }
                            }
                        }
                    });
                    loop {
                        if client.stopped.load(Relaxed) {
                            break;
                        }
                        let press = tokio::select! {
                            press = pressed.recv() => press,
                            _ = stop_wait.notified() => None,
                        };
                        let Some(press) = press else { break };
                        match press {
                            Press::List(build, on_done) => match build() {
                                Ok(listing) => {
                                    let outcome = client.send(&listing).await;
                                    tell_unauthorized(&refused, &outcome);
                                    on_done(Some(listing), outcome);
                                }
                                Err(why) => on_done(None, Outcome::Failed(why)),
                            },
                            Press::Report(build, on_done) => match build() {
                                Ok(report) => {
                                    let reported = client.send_report(&report).await;
                                    println!("[Stata] Report {}: {}", report.key, crate::printable(&reported.panel_text()));
                                    if reported.unauthorized() {
                                        tell_refused(&refused);
                                    }
                                    on_done(reported);
                                }
                                Err(why) => on_done(Reported::Failed(why)),
                            },
                            Press::WebLogin(on_done) => {
                                let answer = client.web_login().await;
                                if matches!(answer, WebLogin::Failed { unauthorized: true, .. }) {
                                    tell_refused(&refused);
                                }
                                on_done(answer);
                            }
                            Press::Runes(economy, etag, on_done) => {
                                let reply = client.runes(&economy, etag.as_deref()).await;
                                if reply == RunesReply::Unauthorized {
                                    tell_refused(&refused);
                                }
                                on_done(reply);
                            }
                            Press::Currencies(economy, etag, on_done) => {
                                let reply = client.currencies(&economy, etag.as_deref()).await;
                                if reply == CurrenciesReply::Unauthorized {
                                    tell_refused(&refused);
                                }
                                on_done(reply);
                            }
                        }
                    }
                    pressed.close();
                    while let Ok(press) = pressed.try_recv() {
                        let stopped = || Outcome::Failed("the stata thread has stopped".into());
                        match press {
                            Press::List(_, on_done) => on_done(None, stopped()),
                            Press::Report(_, on_done) => {
                                on_done(Reported::Failed("the stata thread has stopped".into()))
                            }
                            Press::WebLogin(on_done) => on_done(WebLogin::Failed {
                                why: "the stata thread has stopped".into(),
                                unauthorized: false,
                            }),
                            Press::Runes(_, _, on_done) => {
                                on_done(RunesReply::Failed("the stata thread has stopped".into()))
                            }
                            Press::Currencies(_, _, on_done) => {
                                on_done(CurrenciesReply::Failed("the stata thread has stopped".into()))
                            }
                        }
                    }
                    prices_stop.notify_one();
                    markets_stop.notify_one();
                    if pricer.await.is_err() {
                        eprintln!("[Stata] The prices' task panicked");
                    }
                    if marketer.await.is_err() {
                        eprintln!("[Stata] The markets' task panicked");
                    }
                })
            })?;
        Ok(StataHandle {
            presses,
            prices,
            markets,
            retried,
            unauthorized,
            looks,
            tz_alerts,
            stopped,
            stop,
            thread: Arc::new(Mutex::new(Some(thread))),
        })
    }

    async fn post(&self, listing: &Listing) -> Attempt {
        post_listing(&self.http, &self.config, listing).await
    }

    pub async fn web_login(&self) -> WebLogin {
        let failed = |why: String| WebLogin::Failed {
            why,
            unauthorized: false,
        };
        let request = self
            .http
            .post(format!("{}/api/v1/web-login", self.config.url))
            .bearer_auth(&self.config.token)
            .header("Accept", "application/json")
            .header("Content-Length", "0");
        let response = match request.send().await {
            Ok(response) => response,
            Err(e) => return failed(describe(&e)),
        };
        let status = response.status().as_u16();
        let location = (response.headers().get("location"))
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        match read_body(response).await {
            Ok(body) => self.judge_web_login(status, location.as_deref(), &body),
            Err(error) => failed(error.into_message(describe)),
        }
    }

    fn judge_web_login(&self, status: u16, location: Option<&str>, body: &[u8]) -> WebLogin {
        #[derive(Deserialize)]
        struct Link {
            url: String,
        }
        if (200..=299).contains(&status) {
            return match serde_json::from_slice::<Link>(body) {
                Ok(link) if !link.url.is_empty() => WebLogin::Url(link.url),
                _ => WebLogin::Failed {
                    why: not_the_site(format!("HTTP {status} without the link, not the site's answer")),
                    unauthorized: false,
                },
            };
        }
        let site_error = serde_json::from_slice::<ErrorBody>(body).ok().map(|b| b.error);
        let outcome = match judge(status, location, false, body) {
            Attempt::Done(outcome) => outcome,
            Attempt::Retry(reason) | Attempt::Later { reason, .. } => {
                return WebLogin::Failed {
                    why: site_error.map_or(reason, |error| error.message),
                    unauthorized: false,
                };
            }
        };
        let unauthorized = outcome.unauthorized();
        let why = match outcome {
            _ if unauthorized && self.paired => {
                "stata.gg dropped the pairing: the overlay pairs again".to_string()
            }
            Outcome::Refused { message, .. } => message,
            other => other.panel_text(),
        };
        WebLogin::Failed { why, unauthorized }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum DraftSubmission {
    Accepted { id: String, confirm_url: Option<String> },
    Rejected { status: u16 },
    RateLimited { retry_after: u64 },
    Uncertain,
}

/// Submit one already-confirmed draft using the caller's idempotency key.
/// This primitive does not persist drafts, retry, or open the confirmation page.
pub async fn submit_draft_once(config: &Config, listing: &Listing) -> Result<DraftSubmission, String> {
    let url = crate::Site::parse(&config.url)?.url;
    let origin = reqwest::Url::parse(&url).map_err(|error| error.to_string())?;
    if config.token.is_empty()
        || uuid::Uuid::parse_str(&listing.key).is_err()
        || listing.crop.len() > crate::MAX_CROP_BYTES
        || webp::BitstreamFeatures::new(&listing.crop).is_none_or(|crop| {
            crop.width() == 0 || crop.height() == 0
                || crop.width() > crate::crop::MAX_CROP_SIDE
                || crop.height() > crate::crop::MAX_CROP_SIDE
        })
    {
        return Err("a draft requires a credential, UUID and valid bounded WebP crop".into());
    }
    let http = crate::http_client(&url)
        .timeout(TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .retry(reqwest::retry::never())
        .build()
        .map_err(|error| format!("HTTP client: {error}"))?;
    let config = Config { url, token: config.token.clone() };
    Ok(match post_listing(&http, &config, listing).await {
        Attempt::Done(Outcome::Sent { id, url, .. }) => {
            let confirm_url = origin.join(&url).ok().filter(|target| {
                target.origin() == origin.origin()
                    && target.username().is_empty()
                    && target.password().is_none()
            }).map(|target| target.to_string());
            DraftSubmission::Accepted { id, confirm_url }
        }
        Attempt::Done(Outcome::Refused { status, .. }) if (400..500).contains(&status) && status != 409 =>
            DraftSubmission::Rejected { status },
        Attempt::Later { wait, .. } => DraftSubmission::RateLimited { retry_after: wait },
        _ => DraftSubmission::Uncertain,
    })
}

async fn post_listing(http: &reqwest::Client, config: &Config, listing: &Listing) -> Attempt {
    let item = match serde_json::to_string(&listing.item.sendable()) {
        Ok(item) => item,
        Err(e) => return Attempt::Done(Outcome::Failed(format!("item JSON: {e}"))),
    };
    let crop = Part::bytes(listing.crop.clone())
        .file_name("crop.webp")
        .mime_str("image/webp")
        .expect("a valid mime type");
    let form = Form::new().text("item", item).part("crop", crop);
    let request = http
        .post(format!("{}/api/v1/items", config.url))
        .bearer_auth(&config.token)
        .header("Accept", "application/json")
        .header("Idempotency-Key", &listing.key)
        .multipart(form);
    let response = match request.send().await {
        Ok(response) => response,
        Err(e) => return Attempt::Retry(describe(&e)),
    };
    let status = response.status().as_u16();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let location = header("location");
    let replayed = header("idempotent-replayed").is_some_and(|v| v == "true");
    let retry_after = header("retry-after").as_deref().and_then(retry_after);
    let body = match read_body(response).await {
        Ok(body) => body,
        Err(BodyError::TooLarge) => return Attempt::Done(Outcome::Failed(too_large())),
        Err(BodyError::Broken(error)) => return Attempt::Retry(describe(&error)),
    };
    throttled(
        judge(status, location.as_deref(), replayed, &body),
        status,
        retry_after,
        &body,
    )
}

pub async fn revoke(config: &Config) -> Revoked {
    let http = match crate::http_client(&config.url).timeout(REVOKE_TIMEOUT).build() {
        Ok(http) => http,
        Err(e) => return Revoked::NotTold(format!("HTTP client: {e}")),
    };
    let request = http
        .delete(format!("{}/api/v1/token", config.url))
        .bearer_auth(&config.token)
        .header("Accept", "application/json")
        .header("Content-Length", "0");
    let response = match request.send().await {
        Ok(response) => response,
        Err(e) => return Revoked::NotTold(describe(&e)),
    };
    match response.status().as_u16() {
        204 | 401 => Revoked::Ended,
        status => {
            let body = read_body(response).await.unwrap_or_default();
            let message = serde_json::from_slice::<ErrorBody>(&body).ok().map(|b| b.error.message);
            Revoked::NotTold(message.map_or(format!("HTTP {status}"), |m| format!("HTTP {status}: {m}")))
        }
    }
}

async fn ask_prices(
    client: Arc<StataClient>,
    mut asked: mpsc::UnboundedReceiver<PriceAsk>,
    refused: Unauthorized,
    stop: Arc<tokio::sync::Notify>,
) {
    loop {
        if client.stopped.load(Relaxed) {
            break;
        }
        let ask = tokio::select! {
            ask = asked.recv() => ask,
            _ = stop.notified() => None,
        };
        let Some(ask) = ask else { break };
        if !(ask.still_wanted)() {
            continue;
        }
        let reply = client.price(&ask.request).await;
        if reply == PriceReply::Unauthorized {
            tell_refused(&refused);
        }
        (ask.on_done)(reply);
    }
    asked.close();
    while let Ok(ask) = asked.try_recv() {
        (ask.on_done)(PriceReply::Failed("the stata thread has stopped".into()));
    }
}

async fn ask_markets(
    client: Arc<StataClient>,
    mut asked: mpsc::UnboundedReceiver<MarketQuery>,
    refused: Unauthorized,
    stop: Arc<tokio::sync::Notify>,
) {
    loop {
        if client.stopped.load(Relaxed) {
            break;
        }
        let ask = tokio::select! {
            ask = asked.recv() => ask,
            _ = stop.notified() => None,
        };
        let Some(ask) = ask else { break };
        if !(ask.still_wanted)() {
            continue;
        }
        let reply = client.market(&ask.request).await;
        if reply == MarketReply::Unauthorized {
            tell_refused(&refused);
        }
        (ask.on_done)(reply);
    }
    asked.close();
    while let Ok(ask) = asked.try_recv() {
        (ask.on_done)(MarketReply::Failed("the stata thread has stopped".into()));
    }
}

async fn refresh_looks(
    client: Arc<StataClient>,
    slot: Arc<Mutex<Option<Arc<Looks>>>>,
) {
    let dir = PathBuf::from("looks-cache");
    let mut ticks = tokio::time::interval(LOOKS_REFRESH);
    loop {
        ticks.tick().await;
        match looks::fetch(&client.http, &client.config, &dir).await {
            Ok(fetched) => {
                let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
                if slot.as_deref() != Some(&fetched) {
                    println!(
                        "[Stata] Looks {}: {} bases, {} items",
                        crate::printable(&fetched.version),
                        fetched.bases.len(),
                        fetched.items.len()
                    );
                    *slot = Some(Arc::new(fetched));
                }
            }
            Err(e) => println!("[Stata] Looks not fetched: {}", crate::printable(&e)),
        }
    }
}

fn newly_seen<'a>(
    seen: &mut std::collections::HashSet<String>,
    alerts: &'a [TzAlert],
) -> Vec<&'a TzAlert> {
    let mut listed = std::collections::HashSet::new();
    let new = (alerts.iter())
        .filter(|alert| listed.insert(alert.id.clone()) && !seen.contains(&alert.id))
        .collect();
    *seen = listed;
    new
}

async fn poll_tz_alerts(client: Arc<StataClient>, slot: TzAlerts, refused: Unauthorized) {
    let (mut etag, mut wait) = (None, Duration::ZERO);
    let mut logged = std::collections::HashSet::new();
    let mut failing: Option<String> = None;
    fn failed(failing: &mut Option<String>, kind: &str, why: String) {
        if failing.as_deref() != Some(kind) {
            println!("[Stata] Terror zone alerts: {}", crate::printable(&why));
            *failing = Some(kind.to_string());
        }
    }
    loop {
        tokio::time::sleep(wait).await;
        if client.stopped.load(Relaxed) {
            return;
        }
        wait = tz::POLL;
        match client.poll_tz(&mut etag).await {
            Polled::Changed(alerts) => {
                failing = None;
                for alert in newly_seen(&mut logged, &alerts) {
                    let at = alert.starts_at.with_timezone(&chrono::Local).format("%H:%M");
                    let star = if alert.starred { " (starred)" } else { "" };
                    println!("[Stata] Terror zone alert: {} at {at}{star}", crate::printable(&alert.names()));
                }
                tell_tz(&slot, alerts);
            }
            Polled::Unchanged => failing = None,
            Polled::Throttled(after) => {
                wait = after;
                failed(&mut failing, "throttled", format!("throttled, next ask in {} s", after.as_secs()));
            }
            Polled::Unauthorized => {
                failed(&mut failing, "unauthorized", "stata.gg refused the token".to_string());
                tell_refused(&refused);
            }
            Polled::Failed { kind, why } => failed(&mut failing, &kind, format!("not fetched ({why})")),
        }
    }
}

pub(crate) fn retry_after(value: &str) -> Option<u64> {
    value.trim().parse::<u64>().ok().map(|wait| wait.clamp(1, MAX_RETRY_AFTER))
}

fn throttled(attempt: Attempt, status: u16, retry_after: Option<u64>, body: &[u8]) -> Attempt {
    match (attempt, retry_after) {
        (Attempt::Retry(reason), Some(wait)) if status == 429 => {
            match serde_json::from_slice::<ErrorBody>(body).ok().map(|b| b.error) {
                Some(error) if error.code == DAILY_CAP => Attempt::Later {
                    reason: error.message,
                    wait,
                    cap: true,
                },
                _ => Attempt::Later {
                    reason,
                    wait,
                    cap: false,
                },
            }
        }
        (attempt, _) => attempt,
    }
}

pub(crate) fn not_the_site(message: String) -> String {
    eprintln!("[Stata] {} (check STATA_URL)", crate::printable(&message));
    message
}

fn judge(status: u16, location: Option<&str>, replayed: bool, body: &[u8]) -> Attempt {
    let site_error = serde_json::from_slice::<ErrorBody>(body)
        .ok()
        .map(|b| b.error);
    let refused = |code: &str, message: String| {
        Attempt::Done(Outcome::Refused {
            status,
            code: code.to_string(),
            message,
        })
    };
    match status {
        200..=299 => match serde_json::from_slice::<Created>(body) {
            Ok(created) => Attempt::Done(Outcome::Sent {
                id: created.id,
                url: created.url,
                replayed,
            }),
            Err(_) => refused(
                "unexpected_answer",
                not_the_site(format!("HTTP {status} without the listing, not the site's answer")),
            ),
        },
        300..=399 => refused(
            "redirected",
            not_the_site(format!(
                "redirected to {}, away from the site",
                location.unwrap_or("nowhere")
            )),
        ),
        408 | 429 | 500..=599 => Attempt::Retry(match site_error {
            Some(error) => format!("HTTP {status}: {}", error.message),
            None => format!("HTTP {status}"),
        }),
        _ => match site_error {
            Some(error) if status == 401 => {
                eprintln!("[Stata] {} (check STATA_TOKEN)", crate::printable(&error.message));
                refused(&error.code, error.message)
            }
            Some(error) => refused(&error.code, error.message),
            None => refused("unexpected_answer", format!("HTTP {status}")),
        },
    }
}

pub(crate) const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

fn too_large() -> String {
    "the site's answer is over 8 MiB".to_string()
}

#[derive(Debug)]
pub(crate) enum BodyError {
    TooLarge,
    Broken(reqwest::Error),
}

impl BodyError {
    pub(crate) fn into_message(self, broken: impl FnOnce(&reqwest::Error) -> String) -> String {
        match self {
            BodyError::TooLarge => too_large(),
            BodyError::Broken(error) => broken(&error),
        }
    }
}

pub(crate) async fn read_body(mut response: reqwest::Response) -> Result<Vec<u8>, BodyError> {
    if response.content_length().is_some_and(|n| n > MAX_RESPONSE_BYTES as u64) {
        return Err(BodyError::TooLarge);
    }
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                    return Err(BodyError::TooLarge);
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => return Ok(body),
            Err(error) => return Err(BodyError::Broken(error)),
        }
    }
}

pub(crate) fn describe(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "the site didn't answer in time".to_string()
    } else if e.is_connect() {
        "can't reach the site".to_string()
    } else if e.is_body() || e.is_request() {
        "the connection broke off".to_string()
    } else {
        let mut e: &dyn std::error::Error = e;
        while let Some(source) = e.source() {
            e = source;
        }
        e.to_string()
    }
}
