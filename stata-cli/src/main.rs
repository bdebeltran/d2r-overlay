use image::{ImageFormat, io::Reader};
use stata_analysis::Analyzer;
use std::error::Error;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str = "Usage: stata-cli analyze <screenshot.png | -> [--assets <directory>]";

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
    let assets = match args.next() {
        None => Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("the CLI crate has a workspace parent")
            .to_owned(),
        Some(flag) if flag == "--assets" => PathBuf::from(args.next().ok_or(USAGE)?),
        Some(_) => return Err(USAGE.into()),
    };
    if args.next().is_some() {
        return Err(USAGE.into());
    }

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
    let document = serde_json::json!({
        "outcome": result.outcome,
        "bbox": result.bbox,
        "lines": result.lines,
        "item": result.item,
        "price_item": price_item.as_ref().map(|item| item.with_fillers()),
        "market_item": market_item,
        "timings": {
            "initialization_ms": initialization_ms,
            "detection_ms": result.timings.detection_ms,
            "ocr_ms": result.timings.ocr_ms,
            "identification_ms": result.timings.identification_ms
        }
    });
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &document)?;
    writeln!(stdout)?;
    Ok(())
}
