use crate::looks;
use crate::pipeline::{Capture, D2Item};
use crate::realm::Realm;
use stata_client::Item;
use stata_quote::listing::{lines_for_listing, parse};

pub use stata_quote::{currency_id, facet_attributes, socketed_ids};

pub fn item(capture: &Capture, shown: &D2Item, realm: Realm) -> Item {
    Item {
        overlay_version: env!("CARGO_PKG_VERSION").into(),
        parse: parse(shown),
        look: None,
        look_score: None,
        economy: realm.economy(),
        lines: lines_for_listing(&capture.lines),
        capture: capture.record.as_ref().and_then(crate::capture_record::Record::json),
    }
}

pub fn read_report(
    report: stata_client::Report,
    capture: &Capture,
    ocr_input: &[u8],
) -> Result<stata_client::ReadReport, String> {
    let hdr = capture.record.as_ref().and_then(|record| record.hdr) == Some(true);
    let screen_crop = hdr.then(|| screen_png(capture)).transpose()?;
    Ok(stata_client::ReadReport::new(report, ocr_input.to_vec(), screen_crop))
}

fn screen_png(capture: &Capture) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    let rgb = image::DynamicImage::ImageRgba8(capture.crop.clone()).to_rgb8();
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(rgb.as_raw(), rgb.width(), rgb.height(), image::ColorType::Rgb8)
        .map_err(|e| format!("the screen's crop as PNG: {e}"))?;
    Ok(png)
}

pub fn has_unknown_lines(item: &Item) -> bool {
    item.parse["unmatched"].as_array().is_some_and(|lines| !lines.is_empty())
}

pub fn set_look(item: &mut Item, capture: &Capture, looks: &stata_client::Looks) {
    let Some(patch) = &capture.item_patch else {
        return;
    };
    let Some((key, base)) = looks::looks_for(&item.parse, looks) else {
        return;
    };
    let started = std::time::Instant::now();
    let Some(found) = looks::match_look(patch, base) else {
        return;
    };
    println!(
        "[Look] {} look {} (score {:.2}, {} art, fits {}) in {} ms",
        key,
        found.look.map_or("unsure".to_string(), |l| l.to_string()),
        found.score,
        found.graphics,
        (found.fits.iter())
            .map(|f| format!("{f:.2}"))
            .collect::<Vec<_>>()
            .join(" "),
        started.elapsed().as_millis()
    );
    item.look = found.look;
    item.look_score = Some(found.score);
}
