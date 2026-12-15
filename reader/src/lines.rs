use crate::Bbox;
use crate::lexicon;
use crate::ocr::{LineReader, ReadLine};
use image::{DynamicImage, RgbaImage, codecs::jpeg::JpegEncoder};
use regex::Regex;
use std::error::Error;
use std::sync::OnceLock;

pub fn reading_crop(img: &DynamicImage, (x, y, w, h): Bbox) -> Result<(RgbaImage, Vec<u8>), Box<dyn Error>> {
    reading_jpeg(&img.crop_imm(x, y, w, h))
}

pub fn reading_jpeg(crop: &DynamicImage) -> Result<(RgbaImage, Vec<u8>), Box<dyn Error>> {
    let buffer = encode_jpeg(crop)?;
    Ok((image::load_from_memory(&buffer)?.to_rgba8(), buffer))
}

pub fn encode_jpeg(img: &image::DynamicImage) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut buffer = Vec::new();
    JpegEncoder::new_with_quality(&mut buffer, 80).encode_image(img)?;
    Ok(buffer)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextColor {
    Neutral,
    Blue,
    Yellow,
    Gold,
    Green,
    Orange,
    Red,
}

pub const TEXT_COLORS: [(TextColor, [f32; 3]); 7] = [
    (TextColor::Neutral, [1.0, 1.0, 1.0]),
    (TextColor::Blue, [0.41, 0.41, 1.0]),
    (TextColor::Yellow, [1.0, 1.0, 0.39]),
    (TextColor::Gold, [1.0, 0.9, 0.6]),
    (TextColor::Green, [0.0, 1.0, 0.0]),
    (TextColor::Orange, [1.0, 0.66, 0.0]),
    (TextColor::Red, [1.0, 0.3, 0.3]),
];
pub const MIN_TEXT_BRIGHTNESS: u8 = 110;
pub const GRAY_TEXT_BRIGHTNESS: u8 = 95;
pub const HDR_TEXT_BRIGHTNESS: u8 = 160;
pub const MAX_COLOR_DISTANCE: f32 = 0.20;
pub const MIN_LINE_PIXELS: u32 = 40;
pub const MIN_LINE_HEIGHT: u32 = 8;
pub const TEXT_SEARCH_WIDTH: f32 = 0.6;

pub fn text_color(pixel: &image::Rgba<u8>, min_brightness: u8) -> Option<TextColor> {
    let [r, g, b, _] = pixel.0;
    let max = r.max(g).max(b);
    if max < min_brightness {
        return None;
    }
    let ratios = [r, g, b].map(|c| c as f32 / max as f32);
    TEXT_COLORS
        .iter()
        .map(|(color, reference)| {
            let distance = ratios
                .iter()
                .zip(reference)
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f32>()
                .sqrt();
            (*color, distance)
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .filter(|(_, distance)| *distance < MAX_COLOR_DISTANCE)
        .map(|(color, _)| color)
}

pub struct TextLine {
    pub top: u32,
    pub bottom: u32,
    pub colors: [u32; TEXT_COLORS.len()],
}

pub fn text_lines(img: &RgbaImage, min_brightness: u8) -> Vec<TextLine> {
    let margin = (img.width() as f32 * (1.0 - TEXT_SEARCH_WIDTH) / 2.0) as u32;
    let mut lines = Vec::new();
    let mut current = [0u32; TEXT_COLORS.len()];
    let mut height = 0;
    let mut top = 0;
    for y in 0..=img.height() {
        let mut row = [0u32; TEXT_COLORS.len()];
        if y < img.height() {
            for x in margin..img.width() - margin {
                if let Some(color) = text_color(img.get_pixel(x, y), min_brightness) {
                    row[TEXT_COLORS.iter().position(|(c, _)| *c == color).unwrap()] += 1;
                }
            }
        }
        if row.iter().sum::<u32>() > 0 {
            if height == 0 {
                top = y;
            }
            current
                .iter_mut()
                .zip(row)
                .for_each(|(total, n)| *total += n);
            height += 1;
        } else if height > 0 {
            let is_text = top > 0
                && height >= MIN_LINE_HEIGHT
                && current.iter().sum::<u32>() >= MIN_LINE_PIXELS;
            if is_text {
                lines.push(TextLine {
                    top,
                    bottom: y,
                    colors: current,
                });
            }
            current = [0; TEXT_COLORS.len()];
            height = 0;
        }
    }
    lines
}

pub fn line_boxes_at(img: &RgbaImage, min_brightness: u8) -> Vec<LineBox> {
    let Some((height, spans)) = line_spans_at(img, min_brightness) else {
        return Vec::new();
    };
    spans
        .iter()
        .map(|(line, left, right)| {
            let bbox = line_box(img, height, (line.top, *left, *right));
            (bbox, dominant_color(&line.colors))
        })
        .collect()
}

pub type LineBox = (Bbox, Option<TextColor>);

pub fn line_box(img: &RgbaImage, height: u32, (top, left, right): (u32, u32, u32)) -> Bbox {
    let pad = (height as f32 * LINE_PAD).round() as u32;
    let x = left.saturating_sub(pad);
    let y = top.saturating_sub(pad);
    let w = (right + 1 + pad).min(img.width()) - x;
    let h = (top + height + pad).min(img.height()) - y;
    (x, y, w, h)
}

pub fn gray_name_boxes(
    img: &RgbaImage,
    gray: Option<&RgbaImage>,
    read: &[ReadLine],
    cut: u8,
    bases: &Bases,
) -> Option<(usize, Vec<LineBox>)> {
    name_boxes(img, gray, read, cut, bases, None)
}

pub fn dimmed_name_boxes(
    img: &RgbaImage,
    read: &[ReadLine],
    cut: u8,
    bases: &Bases,
) -> Option<(usize, Vec<LineBox>)> {
    name_boxes(img, None, read, cut, bases, Some(dimmed_gray_cut(img, cut)?))
}

fn name_boxes(
    img: &RgbaImage,
    gray: Option<&RgbaImage>,
    read: &[ReadLine],
    cut: u8,
    bases: &Bases,
    dimmed: Option<u8>,
) -> Option<(usize, Vec<LineBox>)> {
    let snapped = |line: &ReadLine| snap_split(&line.text).swap_remove(0);
    let first = (read.iter())
        .position(|line| !line.text.is_empty() && !is_price_line(&snapped(line)))?;
    let fixed = is_fixed_line(&snapped(&read[first]));
    if !fixed && (read[first].color != Some(TextColor::Neutral) || names_base(&read[first].text, bases)) {
        return None;
    }
    let (height, spans) = line_spans_at(img, cut)?;
    if spans.len() != read.len() {
        return None;
    }
    let from = (read[..first].iter())
        .rposition(|line| !line.text.is_empty())
        .map_or(0, |above| spans[above].0.bottom);
    let to = if fixed {
        spans[first].0.top
    } else {
        spans.get(first + 1).map_or(img.height(), |next| next.0.top)
    };
    if to <= from {
        return None;
    }
    let band =
        image::imageops::crop_imm(gray.unwrap_or(img), 0, from, img.width(), to - from).to_image();
    let found = match dimmed {
        Some(dimmed) => all_line_spans_at(&band, dimmed).map(|(_, found)| found)?,
        None => gray_band_lines(band, gray.is_some())?,
    };
    let boxes = (found.iter())
        .map(|(line, left, right)| {
            let bbox = line_box(img, height, (from + line.top, *left, *right));
            (bbox, dominant_color(&line.colors))
        })
        .collect();
    Some((first, boxes))
}

pub fn gray_base_boxes(
    img: &RgbaImage,
    gray: Option<&RgbaImage>,
    read: &[ReadLine],
    cut: u8,
    bases: &Bases,
) -> Option<(usize, Vec<LineBox>)> {
    let snapped = |line: &ReadLine| snap_split(&line.text).swap_remove(0);
    let first = (read.iter())
        .position(|line| !line.text.is_empty() && !is_price_line(&snapped(line)))?;
    if matches!(read[first].color, None | Some(TextColor::Neutral)) {
        return None;
    }
    let under = read.get(first + 1)?;
    let (height, spans) = line_spans_at(img, cut)?;
    if spans.len() != read.len() {
        return None;
    }
    let fragment = under.color == Some(TextColor::Neutral)
        && !is_fixed_line(&snapped(under))
        && !names_base(&under.text, bases);
    let from = spans[first].0.bottom;
    let to = if fragment {
        spans.get(first + 2).map_or(img.height(), |next| next.0.top)
    } else if spans[first + 1].0.top > from + height {
        spans[first + 1].0.top
    } else {
        return None;
    };
    let band =
        image::imageops::crop_imm(gray.unwrap_or(img), 0, from, img.width(), to - from).to_image();
    let found = gray_band_lines(band, gray.is_some())?;
    let boxes = (found.iter())
        .map(|(line, left, right)| {
            let bbox = line_box(img, height, (from + line.top, *left, *right));
            (bbox, dominant_color(&line.colors))
        })
        .collect();
    Some((first + 1, boxes))
}

pub fn put_gray_base(read: &mut Vec<ReadLine>, at: usize, found: Vec<ReadLine>, bases: &Bases) {
    let Some(base) = found.into_iter().find(|line| names_base(&line.text, bases)) else {
        return;
    };
    let (_, top, _, height) = read[at].bbox;
    if base.bbox.1.abs_diff(top) < height / 2 {
        eprintln!("[OCR] A gray base read again: {:?} -> {:?}", read[at].text, base.text);
        read[at] = base;
    } else if base.bbox.1 < top {
        eprintln!("[OCR] A gray base under the name, read again: {:?}", base.text);
        read.insert(at, base);
    }
}

pub const DIM_WHITE: u8 = 230;

pub const WHITE_SHARE: f32 = 0.9;

pub const MIN_WHITE_PIXELS: usize = 1000;

pub fn dimmed_gray_cut(img: &RgbaImage, cut: u8) -> Option<u8> {
    let (_, spans) = line_spans_at(img, cut)?;
    let mut levels: Vec<u8> = (spans.iter())
        .flat_map(|(line, left, right)| {
            (line.top..line.bottom).flat_map(move |y| (*left..=*right).map(move |x| (x, y)))
        })
        .filter_map(|(x, y)| {
            let pixel = img.get_pixel(x, y);
            (text_color(pixel, cut) == Some(TextColor::Neutral)).then(|| pixel.0[..3].iter().copied().max())?
        })
        .collect();
    levels.sort_unstable();
    if levels.len() < MIN_WHITE_PIXELS {
        return None;
    }
    let at = |share: f32| levels[((levels.len() - 1) as f32 * share) as usize];
    let white = at(WHITE_SHARE);
    (white < DIM_WHITE).then(|| (GRAY_TEXT_BRIGHTNESS as u32 * white as u32 / 255) as u8)
}

pub fn gray_band_lines(mut band: RgbaImage, floored: bool) -> Option<Vec<LineSpan>> {
    let plain = all_line_spans_at(&band, GRAY_TEXT_BRIGHTNESS).map(|(_, found)| found);
    if plain.as_ref().is_some_and(|found| !found.is_empty()) || !floored {
        return plain;
    }
    art_rows_out(&mut band);
    all_line_spans_at(&band, GRAY_TEXT_BRIGHTNESS).map(|(_, found)| found)
}

pub fn art_rows_out(band: &mut RgbaImage) {
    let margin = (band.width() as f32 * (1.0 - TEXT_SEARCH_WIDTH) / 2.0) as u32;
    let counts: Vec<u32> = (0..band.height())
        .map(|y| {
            let count = (margin..band.width() - margin)
                .filter(|&x| text_color(band.get_pixel(x, y), GRAY_TEXT_BRIGHTNESS).is_some())
                .count();
            count as u32
        })
        .collect();
    let busiest = counts.iter().copied().max().unwrap_or(0);
    for (y, &count) in counts.iter().enumerate() {
        if count * 3 < busiest {
            for x in 0..band.width() {
                band.put_pixel(x, y as u32, image::Rgba([0, 0, 0, 255]));
            }
        }
    }
}

pub type LineSpan = (TextLine, u32, u32);

pub const LINE_PAD: f32 = 0.35;
pub const LINE_END_GAP: f32 = 1.5;

pub fn line_spans(img: &RgbaImage) -> Option<(u32, Vec<LineSpan>)> {
    line_spans_at(img, MIN_TEXT_BRIGHTNESS)
}

pub fn line_spans_at(img: &RgbaImage, min_brightness: u8) -> Option<(u32, Vec<LineSpan>)> {
    let (height, mut spans) = all_line_spans_at(img, min_brightness)?;
    if let Some(rule) = hints_rule(img, height, &spans) {
        spans.retain(|(line, _, _)| line.top < rule);
    }
    Some((height, spans))
}

pub fn all_line_spans(img: &RgbaImage) -> Option<(u32, Vec<LineSpan>)> {
    all_line_spans_at(img, MIN_TEXT_BRIGHTNESS)
}

pub fn all_line_spans_at(img: &RgbaImage, min_brightness: u8) -> Option<(u32, Vec<LineSpan>)> {
    let lines = text_lines(img, min_brightness);
    let mut heights: Vec<u32> = lines.iter().map(|l| l.bottom - l.top).collect();
    heights.sort_unstable();
    let &height = heights.get(heights.len() / 2)?;
    let end_gap = (height as f32 * LINE_END_GAP).round() as u32;
    let margin = (img.width() as f32 * (1.0 - TEXT_SEARCH_WIDTH) / 2.0) as u32;

    let spans = lines
        .into_iter()
        .filter_map(|line| {
            let has_text: Vec<bool> = (0..img.width())
                .map(|x| {
                    (line.top..line.bottom)
                        .any(|y| text_color(img.get_pixel(x, y), min_brightness).is_some())
                })
                .collect();
            let in_band = margin..img.width() - margin;
            let mut left = in_band.clone().find(|&x| has_text[x as usize])?;
            let mut right = in_band.rev().find(|&x| has_text[x as usize])?;
            while let Some(x) = (left.saturating_sub(end_gap)..left).find(|&x| has_text[x as usize])
            {
                left = x;
            }
            while let Some(x) = (right + 1..(right + 1 + end_gap).min(img.width()))
                .rev()
                .find(|&x| has_text[x as usize])
            {
                right = x;
            }
            Some((line, left, right))
        })
        .collect();
    Some((height, spans))
}

pub struct RuleBrightness<'a> {
    pub img: &'a RgbaImage,
    pub rows: Vec<std::cell::OnceCell<RuleRow>>,
}

pub struct RuleRow {
    pub any: Vec<u8>,
    pub gray: Vec<u8>,
    pub lit: usize,
}

pub const RULE_MIN_BRIGHTNESS: u8 = 30;

impl<'a> RuleBrightness<'a> {
    pub fn new(img: &'a RgbaImage) -> Self {
        RuleBrightness {
            img,
            rows: (0..img.height())
                .map(|_| std::cell::OnceCell::new())
                .collect(),
        }
    }

    fn row(&self, y: u32) -> &RuleRow {
        const MAX_SPREAD: u8 = 30;
        self.rows[y as usize].get_or_init(|| {
            let width = self.img.width() as usize;
            let pixels = &self.img.as_raw().as_chunks::<4>().0[y as usize * width..][..width];
            let (mut any, mut gray) = (Vec::with_capacity(width), Vec::with_capacity(width));
            for pixel in pixels {
                let (max, min) = (
                    pixel[0].max(pixel[1]).max(pixel[2]),
                    pixel[0].min(pixel[1]).min(pixel[2]),
                );
                any.push(max);
                gray.push(if max - min <= MAX_SPREAD { max } else { 0 });
            }
            let lit = gray.iter().filter(|&&v| v >= RULE_MIN_BRIGHTNESS).count();
            RuleRow { any, gray, lit }
        })
    }
}

pub fn hints_rule(img: &RgbaImage, height: u32, spans: &[LineSpan]) -> Option<u32> {
    if spans.len() < 3 {
        return None;
    }
    let brightness = RuleBrightness::new(img);
    rule_runs(img, &brightness, height, spans)
        .find(RuleRun::is_rule)
        .map(|run| run.top)
}

#[derive(Clone, Copy, Debug)]
pub struct RuleRun {
    pub top: u32,
    pub length: f32,
    pub density: f32,
    pub off_center: f32,
    pub pitch: f32,
}

impl RuleRun {
    pub fn is_rule(&self) -> bool {
        const MIN_LENGTH: f32 = 0.8;
        const MAX_OFF_CENTER: f32 = 0.2;
        const MIN_DENSITY: f32 = 0.93;
        const OFF_PITCH: std::ops::RangeInclusive<f32> = 0.2..=0.8;
        self.length >= MIN_LENGTH
            && self.density >= MIN_DENSITY
            && self.off_center <= MAX_OFF_CENTER
            && self.pitch > 1.0
            && OFF_PITCH.contains(&self.pitch.fract())
    }
}

pub fn rule_runs<'a>(
    img: &'a RgbaImage,
    brightness: &'a RuleBrightness<'a>,
    height: u32,
    spans: &'a [LineSpan],
) -> impl Iterator<Item = RuleRun> + 'a {
    const MAX_ROWS: u32 = 3;
    const MAX_THICKNESS: f32 = 0.2;
    let max_rows = MAX_ROWS.max((height as f32 * MAX_THICKNESS) as u32);
    let middle = lines_middle(spans);
    let second_bottom = spans.get(1).map_or(img.height(), |(l, _, _)| l.bottom);
    let in_line = |y: u32| spans.iter().any(|(l, _, _)| (l.top..l.bottom).contains(&y));
    (second_bottom..img.height())
        .flat_map(move |top| {
            (1..=max_rows)
                .take_while(move |rows| !in_line(top + rows - 1))
                .map(move |rows| (top, rows))
        })
        .filter_map(move |(top, rows)| rule_run(img, brightness, height, spans, middle?, top, rows))
}

pub fn lines_middle(spans: &[LineSpan]) -> Option<u32> {
    let mut centers: Vec<u32> = spans.iter().map(|(_, l, r)| l + r).collect();
    centers.sort_unstable();
    Some(*centers.get(centers.len() / 2)? / 2)
}

pub fn rule_run(
    img: &RgbaImage,
    brightness: &RuleBrightness<'_>,
    height: u32,
    spans: &[LineSpan],
    middle: u32,
    top: u32,
    rows: u32,
) -> Option<RuleRun> {
    const MIN_LINES_ABOVE: usize = 2;
    const MIN_CONTRAST: u8 = 20;
    const TEXT_WIDTH: f32 = 0.75;

    let above = &spans[..spans.partition_point(|(l, _, _)| l.bottom <= top)];
    let below = spans.get(spans.partition_point(|(l, _, _)| l.top < top + rows))?;
    if above.len() < MIN_LINES_ABOVE {
        return None;
    }
    let (over, under) = (top.checked_sub(2)?, top + rows + 1);
    if under >= img.height() {
        return None;
    }
    let mut widths: Vec<u32> = above.iter().map(|(_, l, r)| r - l + 1).collect();
    widths.sort_unstable();
    let text_width = widths[((widths.len() - 1) as f32 * TEXT_WIDTH) as usize];
    let lit: usize = (top..top + rows).map(|y| brightness.row(y).lit).sum();
    if lit * 2 < text_width as usize {
        return None;
    }
    let (over, under) = (&brightness.row(over).any, &brightness.row(under).any);
    let run: Vec<&[u8]> = (top..top + rows)
        .map(|y| brightness.row(y).gray.as_slice())
        .collect();
    let is_rule = |x: usize| {
        let rule = run.iter().map(|row| row[x]).max().unwrap_or(0);
        rule >= RULE_MIN_BRIGHTNESS && rule >= over[x].max(under[x]).saturating_add(MIN_CONTRAST)
    };
    let max_gap = height as usize;
    let mut best: Option<(usize, usize, usize)> = None;
    let mut current: Option<(usize, usize, usize)> = None;
    for x in (0..img.width() as usize).filter(|&x| is_rule(x)) {
        let (left, count) = match current {
            Some((left, right, count)) if x - right <= max_gap + 1 => (left, count + 1),
            _ => (x, 1),
        };
        current = Some((left, x, count));
        if best.is_none_or(|(l, r, _)| r - l < x - left) {
            best = current;
        }
    }
    let (left, right, count) = best?;
    let length = (right - left + 1) as f32;
    let mut pitches: Vec<u32> = above.windows(2).map(|w| w[1].0.top - w[0].0.top).collect();
    pitches.sort_unstable();
    let pitch = pitches[pitches.len() / 2].max(1);
    Some(RuleRun {
        top,
        length: length / text_width as f32,
        density: count as f32 / length,
        off_center: ((left + right) as f32 / 2.0 - middle as f32).abs() / length,
        pitch: (below.0.top - above.last()?.0.top) as f32 / pitch as f32,
    })
}

pub const MIN_YELLOW_TENTHS_OF_GOLD: u32 = 3;

pub fn dominant_color(line: &[u32]) -> Option<TextColor> {
    let total: u32 = line.iter().sum();
    let count_of = |color| line[TEXT_COLORS.iter().position(|(c, _)| *c == color).unwrap()];
    let (yellow, gold) = (count_of(TextColor::Yellow), count_of(TextColor::Gold));
    if (yellow + gold) * 10 >= total * 6 {
        let warm = if yellow * 10 >= gold * MIN_YELLOW_TENTHS_OF_GOLD {
            TextColor::Yellow
        } else {
            TextColor::Gold
        };
        return Some(warm);
    }
    let (index, &count) = line.iter().enumerate().max_by_key(|(_, n)| **n)?;
    (count * 10 >= total * 6).then_some(TEXT_COLORS[index].0)
}

pub fn fixed_lines() -> &'static [Regex; 5] {
    static FIXED: OnceLock<[Regex; 5]> = OnceLock::new();
    FIXED.get_or_init(|| {
        [
            r"^DEFENSE: (\d+)$",
            r"^(?:ONE-HAND|TWO-HAND|THROW) DAMAGE: (\d+ TO \d+)$",
            r"^.+ CLASS - (.+) ATTACK SPEED$",
            r"^REQUIRED LEVEL: (\d+)$",
            r"^(?:DURABILITY|REQUIRED STRENGTH|REQUIRED DEXTERITY|CHANCE TO BLOCK|QUANTITY|BELT SIZE): |^\(\w+ ONLY\)$|^(?:CAN BE INSERTED INTO SOCKETED ITEMS|KEEP IN INVENTORY TO GAIN BONUS|INSERT SCROLLS|SHIFT \+ LEFT CLICK TO UNSTACK)$|^RIGHT CLICK TO",
        ]
        .map(|p| Regex::new(p).unwrap())
    })
}

pub fn is_fixed_line(line: &str) -> bool {
    fixed_lines().iter().any(|re| re.is_match(line)) || stash_hints().is_match(line)
}

/// Vendor pricing is tooltip metadata, even when OCR only finds this line.
pub fn is_price_line(line: &str) -> bool {
    line.starts_with("SELL VALUE:") || line.starts_with("COST:")
}

pub fn stash_hints() -> &'static Regex {
    static HINTS: OnceLock<Regex> = OnceLock::new();
    HINTS.get_or_init(|| {
        Regex::new(r"^HOLD SHIFT TO COMPARE$|^(?:SHIFT|CTRL(?: +\+? *SHIFT)?) +\+ +LEFT CLICK TO ").unwrap()
    })
}

#[derive(Default)]
pub struct Bases(Vec<String>);

impl Bases {
    pub fn new(names: impl IntoIterator<Item = String>) -> Self {
        Self(names.into_iter().map(|name| format!(" {} ", name.to_uppercase())).collect())
    }

    fn in_name(&self, name: &str) -> bool {
        let padded = format!(" {} ", name.to_uppercase());
        self.0.iter().any(|base| padded.contains(base.as_str()))
    }
}

pub fn names_base(line: &str, bases: &Bases) -> bool {
    snap_split(line)
        .iter()
        .any(|text| bases.in_name(text) || lexicon::base_in(text).is_some())
}

pub fn read_tooltip(
    reader: &mut LineReader,
    img: &RgbaImage,
    gray: Option<&RgbaImage>,
    bases: &Bases,
) -> Result<Vec<ReadLine>, Box<dyn Error>> {
    let cut = read_cut(gray);
    let mut read = Vec::new();
    let boxes = line_boxes_at(img, cut);
    let full = boxes.iter().map(|((_, _, _, h), _)| *h).max().unwrap_or(0);
    for (bbox, color) in boxes {
        let text = read_box(reader, img, bbox, full)?;
        read.push(ReadLine { text, bbox, color });
    }
    let names_only = gray.is_some();
    let as_read: Vec<String> = read.iter().map(|line| line.text.clone()).collect();
    let mut read_found = |boxes: Vec<LineBox>| -> Result<Vec<ReadLine>, Box<dyn Error>> {
        let mut found = Vec::new();
        for (bbox, color) in boxes {
            let text = read_box(reader, gray.unwrap_or(img), bbox, full)?;
            if !text.is_empty() {
                found.push(ReadLine { text, bbox, color });
            }
        }
        Ok(found)
    };
    if let Some((at, boxes)) = gray_name_boxes(img, gray, &read, cut, bases) {
        let found = read_found(boxes)?;
        put_gray_name(&mut read, at, found, names_only, bases);
    } else if let Some((at, boxes)) = gray_base_boxes(img, gray, &read, cut, bases) {
        let found = read_found(boxes)?;
        put_gray_base(&mut read, at, found, bases);
    }
    if gray.is_none()
        && read.iter().map(|line| &line.text).eq(as_read.iter())
        && let Some((at, boxes)) = dimmed_name_boxes(img, &read, cut, bases)
    {
        let found = read_found(boxes)?;
        put_gray_name(&mut read, at, found, true, bases);
    }
    Ok(read)
}

pub fn read_box(
    reader: &mut LineReader,
    img: &RgbaImage,
    (x, y, w, h): Bbox,
    full: u32,
) -> Result<String, Box<dyn Error>> {
    let crop = image::imageops::crop_imm(img, x, y, w, h).to_image();
    let margin = (full as f32 * LINE_PAD / (1.0 + 2.0 * LINE_PAD)).round() as u32;
    if y + h < img.height() || full.saturating_sub(h) <= margin / 2 {
        return reader.read_line(crop);
    }
    let text = reader.read_line(crop.clone())?;
    if text.is_empty() {
        return Ok(text);
    }
    let mut padded = RgbaImage::from_pixel(w, full, image::Rgba([0, 0, 0, 255]));
    image::imageops::replace(&mut padded, &crop, 0, 0);
    reader.read_line(padded)
}

pub fn read_cut(gray: Option<&RgbaImage>) -> u8 {
    if gray.is_some() { HDR_TEXT_BRIGHTNESS } else { MIN_TEXT_BRIGHTNESS }
}

pub fn put_gray_name(
    read: &mut Vec<ReadLine>,
    at: usize,
    mut found: Vec<ReadLine>,
    names_only: bool,
    bases: &Bases,
) {
    if is_fixed_line(&snap_split(&read[at].text)[0]) {
        if names_only {
            found.retain(|line| {
                let name = names_base(&line.text, bases);
                if !name {
                    eprintln!("[OCR] A dim line above the first fixed line, no name, left out: {:?}", line.text);
                }
                name
            });
        }
        for line in &found {
            eprintln!("[OCR] A dim line above the first fixed line, read again: {:?}", line.text);
        }
        read.splice(at..at, found);
        return;
    }
    let (_, top, _, height) = read[at].bbox;
    let same_row = |line: &ReadLine| line.bbox.1.abs_diff(top) < height / 2;
    if let Some(name) = found
        .into_iter()
        .find(|line| same_row(line) && names_base(&line.text, bases))
    {
        eprintln!("[OCR] A gray name read again: {:?} -> {:?}", read[at].text, name.text);
        read[at] = name;
    }
}

pub fn snap_split(text: &str) -> Vec<String> {
    static BOTH: OnceLock<Regex> = OnceLock::new();
    let both = BOTH.get_or_init(|| Regex::new(r"^(.+?)[,.]? *([A-Z0-9]+ ?\(\d+\))$").unwrap());
    static SOCKETED: OnceLock<Regex> = OnceLock::new();
    let socketed = SOCKETED.get_or_init(|| Regex::new(r"^SOCKETED \(\d+\)$").unwrap());
    if let Some(c) = both.captures(text) {
        let (ethereal, sockets) = (lexicon::snap(&c[1]), lexicon::snap(&c[2]));
        if ethereal == "ETHEREAL (CANNOT BE REPAIRED)" && socketed.is_match(&sockets) {
            return vec![ethereal, sockets];
        }
    }
    vec![lexicon::snap(text)]
}
