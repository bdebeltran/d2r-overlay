pub use stata_analysis::affixes;
pub mod amounts;
pub mod app;
pub mod capture;
pub mod capture_record;
pub mod captures;
pub use stata_analysis::catalog;
pub mod currency_list;
pub use stata_analysis::filler;
pub mod hotkeys;
pub use reader::lexicon;
pub mod market_api;
pub mod looks;
pub mod ocr;
pub mod panel;
pub mod pipeline;
pub mod price_api;
pub mod price_bar;
pub mod px_rect;
pub mod realm;
pub mod rune_list;
pub use stata_analysis::site;
pub use stata_analysis::stat_text;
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
