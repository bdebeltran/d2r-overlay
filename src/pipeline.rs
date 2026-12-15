use crate::ocr::{LineReader, ReadLine};
use image::{DynamicImage, RgbaImage};
use ort::session::Session;
pub use reader::Bbox;
use reader::detect::{detect_tooltip_onnx, widen_to_text_on};
pub use reader::lines::TextColor;
pub(crate) use reader::lines::reading_crop;
use reader::lines::reading_jpeg;
use stata_analysis::{TooltipText, locate_sdr_tooltip, read_tooltip};
pub use stata_analysis::{D2Item, local_unknown_item};
use std::error::Error;

pub fn warm_up(session: &mut Session) -> Result<(), Box<dyn Error>> {
    detect_tooltip_onnx(session, &DynamicImage::new_rgba8(1920, 1080)).map(|_| ())
}

struct Located {
    screen: DynamicImage,
    tooltip: Option<Bbox>,
    reader: Option<RgbaImage>,
    white: Option<crate::capture::PaperWhite>,
}

fn locate_tooltip(session: &mut Session, shot: crate::capture::Shot) -> Result<Located, Box<dyn Error>> {
    let crate::capture::Shot { screen, hdr, .. } = shot;
    let mut screen = DynamicImage::ImageRgba8(screen);
    let Some(mut hdr) = hdr else {
        return Ok(Located {
            tooltip: locate_sdr_tooltip(session, &screen)?,
            screen,
            reader: None,
            white: None,
        });
    };
    let detector_screen = DynamicImage::ImageRgba8(hdr.detector_screen());
    let Some(detected) = detect_tooltip_onnx(session, &detector_screen)? else {
        return Ok(Located {
            tooltip: None,
            screen,
            reader: None,
            white: None,
        });
    };
    drop(detector_screen);
    if let Some(again) = hdr.measure_white(detected) {
        screen = DynamicImage::ImageRgba8(again);
    }
    let reader = DynamicImage::ImageRgba8(hdr.reader_screen());
    let tooltip = widen_to_text_on(&reader, &screen, detected);
    let (x, y, w, h) = tooltip;
    Ok(Located {
        tooltip: Some(tooltip),
        screen,
        reader: Some(reader.crop_imm(x, y, w, h).to_rgba8()),
        white: Some(hdr.white),
    })
}

pub fn cursor_position() -> Option<(i32, i32)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetPhysicalCursorPos;
    let mut point = POINT { x: 0, y: 0 };
    (unsafe { GetPhysicalCursorPos(&mut point) } != 0).then_some((point.x, point.y))
}

pub struct Capture {
    pub crop: RgbaImage,
    pub lines: Vec<ReadLine>,
    pub item_patch: Option<crate::looks::ItemPatch>,
    pub record: Option<crate::capture_record::Record>,
    pub ocr_input: Option<std::sync::Arc<Vec<u8>>>,
}

pub enum Captured {
    Item(Bbox, Box<D2Item>),
    Nothing,
}

#[allow(clippy::too_many_arguments)]
pub async fn capture_and_parse(
    ask_price: &dyn Fn(stata_client::PriceItem, Option<Vec<String>>),
    ask_currency: &dyn Fn(),
    ask_market: &dyn Fn(stata_client::PriceItem, Option<Vec<String>>),
    session: &mut Session,
    reader: &mut LineReader,
    on_captured: impl FnOnce(),
    on_detected: impl FnOnce(Bbox),
    on_read: impl FnOnce(Capture),
) -> Result<Captured, Box<dyn Error>> {
    let shot = crate::capture::shoot()?;
    let output = shot.output.clone();
    let cursor = cursor_position();
    on_captured();

    let started = std::time::Instant::now();
    let located = locate_tooltip(session, shot)?;
    let Located { screen: img, tooltip, reader: reader_crop, white, .. } = located;
    let item_patch = cursor.and_then(|cursor| crate::looks::cut_patch(&img, cursor));
    let Some(bbox) = tooltip else {
        return Ok(Captured::Nothing);
    };
    let (x, y, w, h) = bbox;
    println!(
        "Tooltip found in {} ms! Coords: x:{} y:{} w:{} h:{}{}",
        started.elapsed().as_millis(),
        x,
        y,
        w,
        h,
        white.map_or(String::new(), |white| format!(", HDR {white}"))
    );
    on_detected(bbox);

    let cropped = img.crop_imm(x, y, w, h).to_rgba8();
    let gray = reader_crop.is_some().then_some(&cropped);
    let (decoded, buffer) = match reader_crop {
        Some(crop) => reading_jpeg(&DynamicImage::ImageRgba8(crop))?,
        None => reading_crop(&img, bbox)?,
    };
    crate::captures::save(&buffer);

    let started = std::time::Instant::now();
    let read = read_tooltip(reader, &decoded, gray).unwrap_or_else(|e| {
        eprintln!("[OCR] Failed: {}", e);
        vec![]
    });
    let tooltip_text = TooltipText::new(&read);

    if tooltip_text.lines().is_empty() {
        println!("[OCR] No text recognized.");
    } else {
        println!(
            "\n[OCR] Recognized text ({} ms):",
            started.elapsed().as_millis()
        );
        for line in tooltip_text.lines() {
            println!("  {}", line);
        }
    }
    if tooltip_text.is_orb_label() {
        println!("[OCR] An orb's label ({}), not an item: showing the wiki.", tooltip_text.lines()[0]);
        return Ok(Captured::Nothing);
    }
    let record = crate::capture_record::Record::new(
        output.as_ref(),
        white,
        (img.width(), img.height()),
        bbox,
        &read,
    );
    on_read(Capture {
        crop: cropped,
        lines: read,
        item_patch,
        record: Some(record),
        ocr_input: Some(std::sync::Arc::new(buffer)),
    });

    let identified = tooltip_text.identify();
    println!("[Identify] {}", identified.description);
    let item = identified.item?;
    if let Some(filled) = item.filler.as_ref().filter(|f| f.is_filled()) {
        println!(
            "[Filler] {} socket(s): {}",
            filled.sockets,
            filled.socketed_text("Socketed")
        );
    }
    match crate::price_api::site_ask(&item, identified.known, &identified.lines) {
        crate::price_api::SiteAsk::Priced(block) => ask_price(block, crate::stata::socketed_ids(&item)),
        crate::price_api::SiteAsk::Market(block) => ask_market(block, crate::stata::socketed_ids(&item)),
        crate::price_api::SiteAsk::Currency => ask_currency(),
        crate::price_api::SiteAsk::Nothing => {}
    }
    println!(
        "[Panel] {} shown {} ms after reading started ({} stats, {} rolls)",
        item.name,
        started.elapsed().as_millis(),
        item.stats.len(),
        item.rolls.iter().flatten().count()
    );
    Ok(Captured::Item(bbox, Box::new(item)))
}
