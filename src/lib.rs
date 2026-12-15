pub use stata_analysis::affixes;
#[cfg(windows)]
pub mod amounts;
#[cfg(windows)]
pub mod app;
#[cfg(windows)]
pub mod capture;
#[cfg(windows)]
pub mod capture_record;
#[cfg(windows)]
pub mod captures;
pub use stata_analysis::catalog;
#[cfg(windows)]
pub mod currency_list;
pub use stata_analysis::filler;
#[cfg(windows)]
pub mod hotkeys;
pub use reader::lexicon;
#[cfg(windows)]
pub mod market_api;
#[cfg(windows)]
pub mod looks;
pub mod ocr;
#[cfg(windows)]
pub mod panel;
#[cfg(windows)]
pub mod pipeline;
#[cfg(windows)]
pub mod price_api;
#[cfg(windows)]
pub mod price_bar;
pub mod px_rect;
#[cfg(windows)]
pub mod realm;
#[cfg(windows)]
pub mod rune_list;
pub use stata_analysis::site;
pub use stata_analysis::stat_text;
#[cfg(windows)]
pub mod stata;
pub use stata_analysis::wiki;

pub use stata_analysis::{read_capped, read_capped_text};

pub fn read_small(path: &std::path::Path, max: u64) -> Option<Vec<u8>> {
    match read_capped(path, max) {
        Ok(bytes) => Some(bytes),
        Err(e) => {
            if e.kind() == std::io::ErrorKind::FileTooLarge {
                println!("[Files] {} not read: {e}", path.display());
            }
            None
        }
    }
}
