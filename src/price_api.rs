use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use stata_client::{PriceItem, PriceReply, Prices};

use crate::catalog::KnownItem;
use crate::pipeline::D2Item;
pub use stata_quote::market_block;
use crate::realm::Realm;

pub fn item_block(item: &D2Item, known: Option<&KnownItem>, lines: &[String]) -> Option<PriceItem> {
    stata_quote::item_block(item, known.and_then(|known| known.id), lines)
}

#[derive(Debug, PartialEq)]
pub enum SiteAsk {
    Priced(PriceItem),
    Market(PriceItem),
    Currency,
    Nothing,
}

pub fn site_ask(item: &D2Item, known: Option<&KnownItem>, lines: &[String]) -> SiteAsk {
    if let Some(block) = item_block(item, known, lines) {
        return SiteAsk::Priced(block);
    }
    if crate::stata::currency_id(item).is_some() {
        return SiteAsk::Currency;
    }
    match market_block(item, lines) {
        Some(block) => SiteAsk::Market(block),
        None => SiteAsk::Nothing,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SitePrice {
    Waiting,
    Answer(Prices),
    Unauthorized,
    Throttled(Instant),
    Unavailable(String),
    Failed(String),
}

const REFUSED: &str = "stata.gg couldn't price this item";

#[derive(Debug, Clone, PartialEq)]
pub struct PriceSlot {
    pub generation: u64,
    pub realm: Realm,
    pub price: SitePrice,
    pub body: String,
}

#[derive(Debug, Default)]
pub struct Answers {
    answers: HashMap<String, Prices>,
    pending: HashSet<String>,
    held_until: Option<Instant>,
}

impl Answers {
    pub fn before_asking(&self, body: &str, now: Instant) -> Option<SitePrice> {
        if let Some(prices) = self.answers.get(body) {
            return Some(SitePrice::Answer(prices.clone()));
        }
        if self.pending.contains(body) {
            return Some(SitePrice::Waiting);
        }
        match self.held_until {
            Some(until) if until > now => Some(SitePrice::Throttled(until)),
            _ => None,
        }
    }

    pub fn ask(&mut self, body: &str, now: Instant) -> (SitePrice, bool) {
        match self.before_asking(body, now) {
            Some(had) => (had, false),
            None => {
                self.pending.insert(body.to_string());
                (SitePrice::Waiting, true)
            }
        }
    }

    pub fn dropped(&mut self, body: &str) {
        self.pending.remove(body);
    }

    pub fn answered(&mut self, body: String, reply: PriceReply, now: Instant) -> SitePrice {
        self.pending.remove(&body);
        match reply {
            PriceReply::Answer(prices) => {
                self.answers.insert(body, prices.clone());
                SitePrice::Answer(prices)
            }
            PriceReply::Throttled(wait) => {
                let until = now + wait;
                self.held_until = Some(until);
                SitePrice::Throttled(until)
            }
            PriceReply::Unauthorized => SitePrice::Unauthorized,
            PriceReply::Unavailable(why) => SitePrice::Unavailable(why),
            PriceReply::Refused(_) => SitePrice::Unavailable(REFUSED.into()),
            PriceReply::Failed(why) => SitePrice::Failed(why),
        }
    }
}

pub fn describe(reply: &PriceReply) -> String {
    use stata_client::{ModelAnswer, printable};
    match reply {
        PriceReply::Answer(prices) => {
            let as_of = prices.as_of.as_deref().map_or("no date".to_string(), printable);
            match &prices.model {
                ModelAnswer::Priced {
                    grade,
                    x_typical,
                    copies,
                    price,
                    scale,
                    ..
                } => {
                    let runes = price.as_ref().map_or(String::new(), |p| {
                        let ber = (p.ber.filter(|_| p.rune != "Ber"))
                            .map_or(String::new(), |b| format!(" ({} Ber)", crate::amounts::significant(b)));
                        let basis = if p.basis == "current" { String::new() } else { format!(" ({})", printable(&p.basis)) };
                        format!(", ~{} {}{ber}{basis}", crate::amounts::amount(p.count), printable(&p.rune))
                    });
                    let scale = scale.as_deref().map_or(String::new(), describe_scale);
                    format!(
                        "[Price] {}, {x_typical:.2}x a typical copy{runes}{scale} ({copies} copies, as of {as_of}, {} tier)",
                        grade.as_deref().map_or("no grade".to_string(), printable),
                        printable(&prices.tier)
                    )
                }
                ModelAnswer::None { why } => format!("[Price] None: {}", printable(why)),
                ModelAnswer::Declined { why } => format!("[Price] Declined: {}", printable(why)),
            }
        }
        PriceReply::Unauthorized => "[Price] stata.gg refused the token".to_string(),
        PriceReply::Throttled(wait) => format!("[Price] Throttled for {} s", wait.as_secs()),
        PriceReply::Unavailable(why) => format!("[Price] Unavailable: {}", printable(why)),
        PriceReply::Refused(why) => format!("[Price] Refused (422): {}", printable(why)),
        PriceReply::Failed(why) => format!("[Price] Failed: {}", printable(why)),
    }
}

fn describe_scale(scale: &stata_client::PriceScale) -> String {
    use crate::amounts::{amount, significant};
    use stata_client::PriceScale;
    let at = |a: &stata_client::ScaleAnchor| format!("~{} {}", amount(a.count), stata_client::printable(&a.rune));
    match scale {
        PriceScale::Spread { ordinary, good, top, copies } => {
            let top = top.as_ref().map_or("no top".to_string(), at);
            format!(", scale {} / {} / {top} ({copies} copies)", at(ordinary), at(good))
        }
        PriceScale::Flat { ordinary, low_ber, high_ber, copies } => format!(
            ", flat at {} ({}-{} Ber, {copies} copies)",
            at(ordinary),
            significant(*low_ber),
            significant(*high_ber)
        ),
    }
}

pub fn seconds_left(until: Instant, now: Instant) -> u64 {
    let left = until.saturating_duration_since(now);
    (left + Duration::from_millis(999)).as_secs().max(1)
}
