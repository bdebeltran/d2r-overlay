use base64::Engine;
use image::{DynamicImage, ImageFormat, io::Reader};
use stata_analysis::{Analysis, Analyzer};
use std::error::Error;
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str =
    "Usage: stata-cli analyze <screenshot.png | -> [--assets <directory>] [--listing-preview]";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("stata-cli: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next();
    if command
        .as_deref()
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        println!("{USAGE}");
        return Ok(());
    }
    if !command.as_deref().is_some_and(|arg| arg == "analyze") {
        return Err(USAGE.into());
    }
    let input = PathBuf::from(args.next().ok_or(USAGE)?);
    let mut assets = None;
    let mut include_preview = false;
    while let Some(flag) = args.next() {
        if flag == "--assets" && assets.is_none() {
            assets = Some(PathBuf::from(args.next().ok_or(USAGE)?));
        } else if flag == "--listing-preview" && !include_preview {
            include_preview = true;
        } else {
            return Err(USAGE.into());
        }
    }
    let assets = assets.map_or_else(default_assets, Ok)?;

    let image = if input.as_os_str() == "-" {
        const MAX_PNG_BYTES: u64 = 64 * 1024 * 1024;
        let mut png = Vec::new();
        io::stdin().take(MAX_PNG_BYTES + 1).read_to_end(&mut png)?;
        if png.len() as u64 > MAX_PNG_BYTES {
            return Err("PNG from standard input exceeds 64 MiB".into());
        }
        image::load_from_memory_with_format(&png, ImageFormat::Png)
            .map_err(|error| format!("decode PNG from standard input: {error}"))?
    } else {
        let mut decoder =
            Reader::open(&input).map_err(|error| format!("open {}: {error}", input.display()))?;
        decoder.set_format(ImageFormat::Png);
        decoder
            .decode()
            .map_err(|error| format!("decode PNG {}: {error}", input.display()))?
    };

    let started = Instant::now();
    let mut analyzer = Analyzer::load(&assets)?;
    let initialization_ms = started.elapsed().as_secs_f64() * 1_000.0;
    let result = analyzer.analyze(&image)?;
    let price_item = result
        .item
        .as_ref()
        .and_then(|item| stata_quote::item_block(item, result.template_id, &result.lines));
    let market_item = result.item.as_ref().and_then(|item| {
        stata_quote::market_block(item, &result.lines).map(|block| stata_client::MarketItem {
            item: block,
            socketed: stata_quote::socketed_ids(item),
        })
    });
    let currency_id = result.item.as_ref().and_then(stata_quote::currency_id);
    let mut document = serde_json::json!({
        "outcome": result.outcome,
        "bbox": result.bbox,
        "lines": result.lines,
        "item": result.item,
        "price_item": price_item.as_ref().map(|item| item.with_fillers()),
        "market_item": market_item,
        "currency_id": currency_id,
        "timings": {
            "initialization_ms": initialization_ms,
            "detection_ms": result.timings.detection_ms,
            "ocr_ms": result.timings.ocr_ms,
            "identification_ms": result.timings.identification_ms
        }
    });
    if include_preview && result.item.is_some() {
        match listing_preview(&image, &result) {
            Ok(preview) => document["listing_preview"] = preview,
            Err(error) => document["listing_preview_error"] = serde_json::json!(error.to_string()),
        }
    }
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &document)?;
    writeln!(stdout)?;
    Ok(())
}

fn default_assets() -> Result<PathBuf, Box<dyn Error>> {
    let executable = std::env::current_exe()?;
    if let Some(root) = executable.parent().and_then(Path::parent) {
        let installed = root.join("assets");
        if installed.is_dir() {
            return Ok(installed);
        }
    }
    let working_dir = std::env::current_dir()?;
    executable
        .ancestors()
        .skip(1)
        .chain(std::iter::once(working_dir.as_path()))
        .find(|dir| {
            dir.join("Cargo.toml").is_file()
                && dir.join("ocr.onnx").is_file()
                && dir.join("tooltip.onnx").is_file()
        })
        .map(Path::to_owned)
        .ok_or_else(|| "cannot find the recognition assets; pass --assets <directory>".into())
}

fn listing_preview(
    image: &DynamicImage,
    analysis: &Analysis,
) -> Result<serde_json::Value, Box<dyn Error>> {
    let item = analysis.item.as_ref().ok_or("no recognized item")?;
    let (x, y, w, h) = analysis.bbox.ok_or("no tooltip bounds")?;
    if w == 0
        || h == 0
        || w > image.width().saturating_sub(x)
        || h > image.height().saturating_sub(y)
        || (w == image.width() && h == image.height())
    {
        return Err("no isolated tooltip crop is available".into());
    }
    let rgb = image.crop_imm(x, y, w, h).to_rgba8();
    let crop = stata_client::encode_crop(rgb.as_raw(), w, h)?;
    let decoded = image::load_from_memory_with_format(&crop, ImageFormat::WebP)?;
    let mut png = Cursor::new(Vec::new());
    decoded.write_to(&mut png, ImageFormat::Png)?;
    let encoding = base64::engine::general_purpose::STANDARD;
    Ok(serde_json::json!({
        "crop_webp": encoding.encode(&crop),
        "preview_png": encoding.encode(png.into_inner()),
        "width": w,
        "height": h,
        "bytes": crop.len(),
        "parse": stata_quote::listing::parse(item),
        "lines": stata_quote::listing::lines_for_listing(&analysis.read_lines),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_preview_rejects_the_whole_frame_and_out_of_bounds_boxes() {
        let image = DynamicImage::new_rgba8(20, 15);
        for bbox in [(0, 0, 20, 15), (18, 2, 4, 6), (0, 0, 0, 2)] {
            let analysis = Analysis {
                outcome: stata_analysis::Outcome::Item,
                bbox: Some(bbox),
                lines: Vec::new(),
                item: Some(stata_analysis::D2Item::default()),
                template_id: None,
                read_lines: Vec::new(),
                timings: Default::default(),
            };
            assert!(listing_preview(&image, &analysis).is_err(), "{bbox:?}");
        }
    }
}
