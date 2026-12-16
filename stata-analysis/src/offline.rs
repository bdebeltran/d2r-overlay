use crate::{D2Item, TooltipText, read_tooltip, site};
use image::DynamicImage;
use ort::session::Session;
use reader::detect::{detect_tooltip_onnx, widen_to_text};
use reader::lines::reading_crop;
use reader::ocr::{LineReader, ReadLine};
use reader::{Bbox, Model};
use serde::Serialize;
use std::error::Error;
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Item,
    NoTooltip,
    NonItemLabel,
    UnreadableText,
}

#[derive(Debug, Default, Serialize)]
pub struct Timings {
    pub detection_ms: f64,
    pub ocr_ms: Option<f64>,
    pub identification_ms: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct Analysis {
    pub outcome: Outcome,
    pub bbox: Option<Bbox>,
    pub lines: Vec<String>,
    pub item: Option<D2Item>,
    pub template_id: Option<u32>,
    #[serde(skip)]
    pub read_lines: Vec<ReadLine>,
    pub timings: Timings,
}

pub struct Analyzer {
    detector: Session,
    reader: LineReader,
}

impl Analyzer {
    /// Load both models and the local catalog. The first catalog load is shared
    /// across analyzers in this process, as it is in the desktop application.
    pub fn load(assets: &Path) -> Result<Self, Box<dyn Error>> {
        let detector_path = assets.join("tooltip.onnx");
        let detector = Session::builder()?
            .commit_from_file(&detector_path)
            .map_err(|error| format!("load detector {}: {error}", detector_path.display()))?;
        let reader_path = assets.join("ocr.onnx");
        let reader = LineReader::load(&reader_path)
            .map_err(|error| format!("load OCR model {}: {error}", reader_path.display()))?;
        let data_path = assets.join("data");
        site::load_from(&data_path)
            .ok_or_else(|| format!("no usable item catalog in {}", data_path.display()))?;
        Ok(Self { detector, reader })
    }

    pub fn analyze(&mut self, image: &DynamicImage) -> Result<Analysis, Box<dyn Error>> {
        let started = Instant::now();
        let bbox = locate_sdr_tooltip(&mut self.detector, image)
            .map_err(|error| format!("tooltip detection: {error}"))?;
        let mut timings = Timings {
            detection_ms: elapsed_ms(started),
            ..Timings::default()
        };
        let Some(bbox) = bbox else {
            return Ok(Analysis {
                outcome: Outcome::NoTooltip,
                bbox: None,
                lines: Vec::new(),
                item: None,
                template_id: None,
                read_lines: Vec::new(),
                timings,
            });
        };

        let started = Instant::now();
        let (crop, _) =
            reading_crop(image, bbox).map_err(|error| format!("tooltip preprocessing: {error}"))?;
        let read = read_tooltip(&mut self.reader, &crop, None)
            .map_err(|error| format!("tooltip OCR: {error}"))?;
        timings.ocr_ms = Some(elapsed_ms(started));

        let started = Instant::now();
        let tooltip = TooltipText::new(&read);
        let (outcome, lines, item, template_id) = if tooltip.is_orb_label() {
            (Outcome::NonItemLabel, tooltip.lines().to_vec(), None, None)
        } else {
            let identified = tooltip.identify();
            match identified.item {
                Ok(item) => (
                    Outcome::Item,
                    identified.lines,
                    Some(item),
                    identified.known.and_then(|known| known.id),
                ),
                Err(_) => (Outcome::UnreadableText, identified.lines, None, None),
            }
        };
        timings.identification_ms = Some(elapsed_ms(started));
        Ok(Analysis {
            outcome,
            bbox: Some(bbox),
            lines,
            item,
            template_id,
            read_lines: read,
            timings,
        })
    }
}

/// Find and expand the tooltip box in physical pixels of an SDR frame.
pub fn locate_sdr_tooltip(
    detector: &mut dyn Model,
    image: &DynamicImage,
) -> Result<Option<Bbox>, Box<dyn Error>> {
    if image.width() == 0 || image.height() == 0 {
        return Err("analysis requires a nonempty frame".into());
    }
    Ok(detect_tooltip_onnx(detector, image)?.map(|bbox| widen_to_text(image, bbox)))
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1_000.0
}
