use crate::Bbox;
use crate::Model;
use crate::lines::*;
use image::{DynamicImage, GenericImageView};
use std::error::Error;

pub const ONNX_INPUT_SIZE: u32 = 512;
pub const CONFIDENCE_THRESHOLD: f32 = 0.25;

pub fn preprocess_for_yolo(img: &DynamicImage) -> (Vec<f32>, f32, f32, f32) {
    let (orig_w, orig_h) = (img.width(), img.height());
    let scale =
        (ONNX_INPUT_SIZE as f32 / orig_w as f32).min(ONNX_INPUT_SIZE as f32 / orig_h as f32);
    let new_w = (orig_w as f32 * scale).round() as u32;
    let new_h = (orig_h as f32 * scale).round() as u32;

    let px = (ONNX_INPUT_SIZE - new_w) / 2;
    let py = (ONNX_INPUT_SIZE - new_h) / 2;

    let resized = img
        .resize_exact(new_w, new_h, image::imageops::FilterType::Triangle)
        .into_rgba8();

    let total = (3 * ONNX_INPUT_SIZE * ONNX_INPUT_SIZE) as usize;
    let mut data = vec![114.0f32 / 255.0; total];
    let plane = (ONNX_INPUT_SIZE * ONNX_INPUT_SIZE) as usize;

    for y in 0..new_h {
        for x in 0..new_w {
            let pixel = resized.get_pixel(x, y);
            let dst_x = (x + px) as usize;
            let dst_y = (y + py) as usize;
            let idx = dst_y * ONNX_INPUT_SIZE as usize + dst_x;
            data[idx] = pixel[0] as f32 / 255.0;
            data[plane + idx] = pixel[1] as f32 / 255.0;
            data[2 * plane + idx] = pixel[2] as f32 / 255.0;
        }
    }

    (data, scale, px as f32, py as f32)
}

pub fn detect_tooltip_onnx(
    session: &mut dyn Model,
    img: &DynamicImage,
) -> Result<Option<Bbox>, Box<dyn Error>> {
    Ok(detect_with_confidence(session, img)?.map(|(bbox, _)| bbox))
}

pub fn detect_with_confidence(
    session: &mut dyn Model,
    img: &DynamicImage,
) -> Result<Option<(Bbox, f32)>, Box<dyn Error>> {
    let (orig_w, orig_h) = (img.width(), img.height());
    let (input_data, scale, pad_x, pad_y) = preprocess_for_yolo(img);

    let s = ONNX_INPUT_SIZE as usize;
    let (shape, data) = session.run([1, 3, s, s], &input_data, "output0")?;
    let num_detections = shape[2];

    let mut best_conf: f32 = 0.0;
    let mut best_bbox: Option<(f32, f32, f32, f32)> = None;

    for i in 0..num_detections {
        let conf = data[4 * num_detections + i];
        if conf > CONFIDENCE_THRESHOLD && conf > best_conf {
            best_conf = conf;
            let cx = data[i];
            let cy = data[num_detections + i];
            let w = data[2 * num_detections + i];
            let h = data[3 * num_detections + i];
            best_bbox = Some((cx, cy, w, h));
        }
    }

    let Some((cx, cy, bw, bh)) = best_bbox else {
        return Ok(None);
    };
    eprintln!(
        "[ONNX] Best detection: conf={:.3}, cx={:.1}, cy={:.1}, w={:.1}, h={:.1}",
        best_conf, cx, cy, bw, bh
    );

    let x1 = ((cx - bw / 2.0) - pad_x) / scale;
    let y1 = ((cy - bh / 2.0) - pad_y) / scale;
    let x2 = ((cx + bw / 2.0) - pad_x) / scale;
    let y2 = ((cy + bh / 2.0) - pad_y) / scale;

    let x1 = x1.clamp(0.0, orig_w as f32 - 1.0) as u32;
    let y1 = y1.clamp(0.0, orig_h as f32 - 1.0) as u32;
    let x2 = x2.clamp(0.0, orig_w as f32 - 1.0) as u32;
    let y2 = y2.clamp(0.0, orig_h as f32 - 1.0) as u32;

    let w = x2.saturating_sub(x1);
    let h = y2.saturating_sub(y1);

    if w < 30 || h < 20 {
        eprintln!("[ONNX] Detection too small ({}x{}), ignoring", w, h);
        return Ok(None);
    }

    Ok(Some(((x1, y1, w, h), best_conf)))
}

pub fn widen_to_text(screen: &DynamicImage, bbox: Bbox) -> Bbox {
    widen_to_text_on(screen, screen, bbox)
}

pub fn widen_to_text_on(screen: &DynamicImage, gray: &DynamicImage, bbox: Bbox) -> Bbox {
    const MAX_ROUNDS: usize = 3;

    let (mut x, y, mut w, h) = bbox;
    let up = if std::ptr::eq(screen, gray) {
        raising(screen, screen, bbox)
    } else {
        raising(screen, screen, bbox).max(raising(screen, gray, bbox))
    };
    if up > 0 {
        eprintln!(
            "[Tooltip] The top line runs past the detected box: raised by {} px",
            up
        );
    }
    let (y, mut h) = (y - up, h + up);
    let down = lowering(screen, (x, y, w, h));
    if down > 0 {
        eprintln!(
            "[Tooltip] The last line runs past the detected box: lowered by {} px",
            down
        );
        h += down;
    }
    for _ in 0..MAX_ROUNDS {
        let crop = screen.crop_imm(x, y, w, h).to_rgba8();
        let Some((height, spans)) = line_spans(&crop) else {
            break;
        };
        let ((mut left, mut right), cut) = widening_and_cut_of(crop.width(), height, &spans);
        let both = cut
            .as_ref()
            .map_or((0, 0), |cut| ends_on_screen(screen, (x, y, w, h), &spans, cut));
        let gaps = letter_gap_ends(screen, (x, y, w, h), height, &spans, cut.as_ref());
        left = left.max(both.0).max(gaps.0);
        right = right.max(both.1).max(gaps.1);
        if left == 0 && right == 0 {
            break;
        }
        let new_x = x.saturating_sub(left);
        let new_right = (x + w + right).min(screen.width());
        eprintln!(
            "[Tooltip] A line runs past the detected box: widened by {} px on the left, {} px on the right",
            x - new_x,
            new_right - x - w
        );
        (x, w) = (new_x, new_right - new_x);
        if both == (0, 0) && gaps == (0, 0) {
            break;
        }
    }
    (x, y, w, h)
}

pub fn raising(screen: &DynamicImage, gray: &DynamicImage, (x, y, w, h): Bbox) -> u32 {
    const MIN_HEIGHT: f32 = 0.7;
    const CENTERED: f32 = 0.25;
    const LOOK_UP: f32 = 3.5;
    const PITCH_TOLERANCE: f32 = 0.25;
    const MIN_LINES: usize = 3;

    let Some((height, spans)) = all_line_spans(&screen.crop_imm(x, y, w, h).to_rgba8()) else {
        return 0;
    };
    if spans.len() < MIN_LINES {
        return 0;
    }
    let mut centers: Vec<i64> = spans.iter().map(|(_, l, r)| (l + r) as i64).collect();
    centers.sort_unstable();
    let middle = centers[centers.len() / 2];
    let mut pitches: Vec<u32> = spans.windows(2).map(|p| p[1].0.top - p[0].0.top).collect();
    pitches.sort_unstable();
    let pitch = pitches[pitches.len() / 2] as f32;

    let look = ((pitch * LOOK_UP) as u32).min(y);
    let above = gray.crop_imm(x, y - look, w, h + look).to_rgba8();
    let Some((_, above)) = all_line_spans_at(&above, GRAY_TEXT_BRIGHTNESS) else {
        return 0;
    };
    let Some(first) = above.iter().position(|(line, _, _)| line.top >= look) else {
        return 0;
    };
    let is_tooltips = |(line, left, right): &LineSpan| {
        let tall = line.bottom - line.top >= (height as f32 * MIN_HEIGHT) as u32;
        let centered =
            ((left + right) as i64 - middle).abs() <= (2.0 * height as f32 * CENTERED) as i64;
        tall && centered
    };
    let mut top = above[first].0.top;
    for span in above[..first].iter().rev() {
        let off = (top - span.0.top) as f32 - pitch;
        if off.abs() > height as f32 * PITCH_TOLERANCE || !is_tooltips(span) {
            break;
        }
        top = span.0.top;
    }
    if top >= look {
        return 0;
    }
    let pad = (height as f32 * LINE_PAD).round() as u32;
    (look - top + pad).min(y)
}

pub fn lowering(screen: &DynamicImage, (x, y, w, h): Bbox) -> u32 {
    const MIN_HEIGHT: f32 = 0.7;
    const CENTERED: f32 = 0.25;
    const PITCH_TOLERANCE: f32 = 0.25;
    const MIN_LINES: usize = 3;
    const LOOK_DOWN: f32 = 4.5;
    const MAX_HEIGHT: f32 = 1.4;

    let Some((height, spans)) = all_line_spans(&screen.crop_imm(x, y, w, h).to_rgba8()) else {
        return 0;
    };
    if spans.len() < MIN_LINES {
        return 0;
    }
    let mut centers: Vec<i64> = spans.iter().map(|(_, l, r)| (l + r) as i64).collect();
    centers.sort_unstable();
    let middle = centers[centers.len() / 2];
    let mut pitches: Vec<u32> = spans.windows(2).map(|p| p[1].0.top - p[0].0.top).collect();
    pitches.sort_unstable();
    let pitch = pitches[pitches.len() / 2] as f32;

    let look = ((pitch * LOOK_DOWN) as u32).min(screen.height() - (y + h));
    if look == 0 {
        return 0;
    }
    let below = screen.crop_imm(x, y, w, h + look).to_rgba8();
    let Some((_, below)) = all_line_spans(&below) else {
        return 0;
    };
    let Some(last) = below.iter().rposition(|(line, _, _)| line.bottom <= h) else {
        return 0;
    };
    let is_tooltips = |(line, left, right): &LineSpan| {
        let tall = (line.bottom - line.top) as f32;
        let centered =
            ((left + right) as i64 - middle).abs() <= (2.0 * height as f32 * CENTERED) as i64;
        tall >= height as f32 * MIN_HEIGHT && tall <= height as f32 * MAX_HEIGHT && centered
    };
    let (mut top, mut bottom) = (below[last].0.top, below[last].0.bottom);
    for span in &below[last + 1..] {
        let off = (span.0.top - top) as f32 - pitch;
        if off.abs() > height as f32 * PITCH_TOLERANCE || !is_tooltips(span) {
            break;
        }
        (top, bottom) = (span.0.top, span.0.bottom);
    }
    if bottom <= h {
        return 0;
    }
    let pad = (height as f32 * LINE_PAD).round() as u32;
    (bottom + pad - h).min(look)
}

pub struct CutBothSides {
    pub lines: Vec<(u32, u32, u32, u32)>,
    pub middle: i64,
    pub height: u32,
}

pub fn widening_and_cut_of(
    width: u32,
    height: u32,
    spans: &[LineSpan],
) -> ((u32, u32), Option<CutBothSides>) {
    const MIN_CUT: f32 = 0.4;
    const MIN_HEIGHT: f32 = 0.8;
    const WHOLE_END_CLEAR: f32 = 0.2;
    const MIN_LINES: usize = 3;
    const CENTERED: f32 = 0.25;

    let min_height = (height as f32 * MIN_HEIGHT) as u32;
    let spans: Vec<_> = spans
        .iter()
        .filter(|(line, _, _)| line.bottom - line.top >= min_height)
        .collect();
    if spans.len() < MIN_LINES {
        return ((0, 0), None);
    }
    let mut centers: Vec<i64> = spans.iter().map(|(_, l, r)| (l + r) as i64).collect();
    centers.sort_unstable();
    let middle = centers[centers.len() / 2];
    let min_cut = (height as f32 * MIN_CUT) as i64;
    let near_edge = (height as f32 * LINE_END_GAP) as i64;
    let clear = (height as f32 * WHOLE_END_CLEAR).round() as i64;
    let pad = (height as f32 * LINE_PAD).round() as i64;
    let centered = (2.0 * height as f32 * CENTERED) as i64;
    let last = width as i64 - 1;

    let mut widening = (0, 0);
    let mut cut_both = Vec::new();
    for (line, left, right) in &spans {
        let (left, right) = (*left as i64, *right as i64);
        let at_left = left <= near_edge && right <= last - clear;
        let at_right = right >= last - near_edge && left >= clear;
        let (whole_right, whole_left) = (middle - left, middle - right);
        let in_word_gaps = left >= clear
            && right <= last - clear
            && left <= near_edge
            && right >= last - near_edge
            && (left + right - middle).abs() > centered;
        if in_word_gaps {
            cut_both.push((line.top, line.bottom, left as u32, right as u32));
        }
        if left < clear && right > last - clear {
            cut_both.push((line.top, line.bottom, left as u32, right as u32));
        } else if at_right && whole_right - last >= min_cut {
            widening.1 = widening.1.max((whole_right + pad - last) as u32);
        } else if at_left && -whole_left >= min_cut {
            widening.0 = widening.0.max((pad - whole_left) as u32);
        } else if (left + right - middle).abs() <= centered {
            if right == last && left >= clear {
                widening.1 = widening.1.max((min_cut + pad) as u32);
            } else if left == 0 && right <= last - clear {
                widening.0 = widening.0.max((min_cut + pad) as u32);
            }
        }
    }
    let cut = (!cut_both.is_empty()).then_some(CutBothSides {
        lines: cut_both,
        middle,
        height,
    });
    (widening, cut)
}

pub fn ends_on_screen(
    screen: &DynamicImage,
    (x, y, w, _): Bbox,
    spans: &[LineSpan],
    cut: &CutBothSides,
) -> (u32, u32) {
    const MAX_REACH: f32 = 15.0;
    const CENTERED: f32 = 0.25;
    const MIN_PAST: f32 = 0.4;
    const EDGE_CLEAR: f32 = 0.2;

    let height = cut.height as f32;
    let end_gap = (height * LINE_END_GAP).round() as u32;
    let reach = (height * MAX_REACH) as u32;
    let pad = (height * LINE_PAD).round() as i64;
    let centered = (2.0 * height * CENTERED) as i64;
    let min_past = (height * MIN_PAST) as i64;
    let middle = 2 * x as i64 + cut.middle;
    let (first, after) = (x.saturating_sub(reach), (x + w + reach).min(screen.width()));

    let mut widening = (0, 0);
    for &(top, bottom, crop_left, crop_right) in &cut.lines {
        let has_text = |sx: u32| {
            (y + top..y + bottom).any(|sy| {
                text_color(&screen.get_pixel(sx, sy), MIN_TEXT_BRIGHTNESS).is_some()
            })
        };
        let color = spans
            .iter()
            .find(|(line, _, _)| line.top == top)
            .and_then(|(line, _, _)| dominant_color(&line.colors));
        let has_own = |sx: u32| {
            (y + top..y + bottom).any(|sy| {
                let text = text_color(&screen.get_pixel(sx, sy), MIN_TEXT_BRIGHTNESS);
                text.is_some() && color.is_none_or(|color| text == Some(color))
            })
        };
        let mut left = x + crop_left;
        for sx in (first..left).rev() {
            if left - sx > end_gap {
                break;
            }
            if has_own(sx) {
                left = sx;
            }
        }
        let mut right = x + crop_right;
        for sx in right + 1..after {
            if sx - right > end_gap {
                break;
            }
            if has_own(sx) {
                right = sx;
            }
        }
        if left >= x && right < x + w {
            continue;
        }
        let left_open = first > 0 && left - first <= end_gap;
        let right_open = after < screen.width() && after - 1 - right <= end_gap;
        let (l, r) = (left as i64, right as i64);
        eprintln!(
            "[Tooltip] The line at y {} runs past the box's sides: from x {} to {}",
            y + top,
            l,
            r
        );
        let (l, r, past) = match (left_open, right_open) {
            (true, true) => (l, r, None),
            (false, true) => (l, middle - l, Some(x as i64 - l)),
            (true, false) => (middle - r, r, Some(r + 1 - (x + w) as i64)),
            _ if (l + r - middle).abs() <= centered => (l, r, Some(i64::MAX)),
            _ if middle - 2 * l <= 2 * r - middle => (l, middle - l, Some(x as i64 - l)),
            _ => (middle - r, r, Some(r + 1 - (x + w) as i64)),
        };
        if past.is_none_or(|past| past < min_past) {
            eprintln!("[Tooltip] Its ends can't be told, left as it is");
            continue;
        }
        let new_left = (l - pad).max(0) as u32;
        let new_right = (r + 1 + pad).min(screen.width() as i64) as u32;
        let edge_clear = ((height * EDGE_CLEAR).round() as u32).max(1);
        let at_new_edge = (new_left < x && (new_left..new_left + edge_clear).any(&has_text))
            || (new_right > x + w && (new_right - edge_clear..new_right).any(&has_text));
        if at_new_edge {
            eprintln!("[Tooltip] Its ends can't be told from what it runs into, left as it is");
            continue;
        }
        widening.0 = widening.0.max(x.saturating_sub(new_left));
        widening.1 = widening.1.max(new_right.saturating_sub(x + w));
    }
    widening
}

pub fn letter_gap_ends(
    screen: &DynamicImage,
    (x, y, w, _): Bbox,
    height: u32,
    spans: &[LineSpan],
    cut: Option<&CutBothSides>,
) -> (u32, u32) {
    const NEAR_SIDE: f32 = LINE_PAD;
    const LETTER_GAP: f32 = 0.5;
    const MAX_REACH: f32 = 3.0;
    const MIN_HEIGHT: f32 = 0.8;
    const MARGIN: f32 = 0.25;

    let height = height as f32;
    let near = (height * NEAR_SIDE).round() as u32;
    let gap = (height * LETTER_GAP).round() as u32;
    let reach = (height * MAX_REACH) as u32;
    let pad = (height * LINE_PAD).round() as u32;
    let min_height = (height * MIN_HEIGHT) as u32;
    let margin = (height * MARGIN).round() as u32;
    let (first, after) = (x.saturating_sub(reach), (x + w + reach).min(screen.width()));

    let mut widening = (0, 0);
    for (line, left, right) in spans {
        let runs_into_both = cut.is_some_and(|cut| cut.lines.iter().any(|l| l.0 == line.top));
        if line.bottom - line.top < min_height || runs_into_both {
            continue;
        }
        let Some(color) = dominant_color(&line.colors) else {
            continue;
        };
        let has_text = |sx: u32| {
            (y + line.top..y + line.bottom).any(|sy| {
                text_color(&screen.get_pixel(sx, sy), MIN_TEXT_BRIGHTNESS) == Some(color)
            })
        };
        let (above, below) = (
            (y + line.top).saturating_sub(margin),
            (y + line.bottom + margin).min(screen.height()),
        );
        let in_margins = |sx: u32| {
            (above..y + line.top)
                .chain(y + line.bottom..below)
                .any(|sy| text_color(&screen.get_pixel(sx, sy), MIN_TEXT_BRIGHTNESS).is_some())
        };
        if (1..=near).contains(left) {
            let (mut end, mut taller) = (x + left, false);
            for sx in (first..end).rev() {
                if end - sx > gap {
                    break;
                }
                taller |= in_margins(sx);
                if has_text(sx) {
                    end = sx;
                }
            }
            if end < x {
                eprintln!(
                    "[Tooltip] The line at y {} goes on past the box's left side through letter gaps: to x {}",
                    y + line.top,
                    end
                );
                if taller {
                    eprintln!("[Tooltip] It runs into something taller than a line, left as it is");
                } else if first > 0 && end - first <= gap {
                    eprintln!("[Tooltip] It is still going there, left as it is");
                } else {
                    widening.0 = widening.0.max(x - end.saturating_sub(pad));
                }
            }
        }
        if *right + near + 1 >= w && *right + 1 < w {
            let (mut end, mut taller) = (x + right, false);
            for sx in end + 1..after {
                if sx - end > gap {
                    break;
                }
                taller |= in_margins(sx);
                if has_text(sx) {
                    end = sx;
                }
            }
            if end >= x + w {
                eprintln!(
                    "[Tooltip] The line at y {} goes on past the box's right side through letter gaps: to x {}",
                    y + line.top,
                    end
                );
                if taller {
                    eprintln!("[Tooltip] It runs into something taller than a line, left as it is");
                } else if after < screen.width() && after - 1 - end <= gap {
                    eprintln!("[Tooltip] It is still going there, left as it is");
                } else {
                    let new_right = (end + 1 + pad).min(screen.width());
                    widening.1 = widening.1.max(new_right - (x + w));
                }
            }
        }
    }
    widening
}

pub fn find_tooltip(session: &mut dyn Model, img: &DynamicImage) -> Result<Option<Bbox>, Box<dyn Error>> {
    let Some(detected) = detect_tooltip_onnx(session, img)? else {
        return Ok(None);
    };
    let found = widen_to_text(img, detected);
    if !is_crop(img) {
        return Ok(Some(found));
    }
    let (x, y, w, h) = detected;
    let Some((top, bottom, pad)) = stacking(img, detected) else {
        return Ok(Some(found));
    };
    if top >= found.1 && bottom <= found.1 + found.3 {
        return Ok(Some(found));
    }
    eprintln!(
        "[Tooltip] The tooltip's lines run on past the detected box on a crop: grown to y {}-{}",
        top, bottom
    );
    let top = top.saturating_sub(pad).min(y);
    let bottom = (bottom + pad).min(img.height()).max(y + h);
    Ok(Some(widen_to_text(img, (x, top, w, bottom - top))))
}

const SMALLEST_SCREEN: (u32, u32) = (1280, 720);

pub fn is_crop(img: &DynamicImage) -> bool {
    img.width() < SMALLEST_SCREEN.0 || img.height() < SMALLEST_SCREEN.1
}

pub fn stacking(screen: &DynamicImage, (x, y, w, h): Bbox) -> Option<(u32, u32, u32)> {
    const MIN_HEIGHT: f32 = 0.7;
    const MAX_HEIGHT: f32 = 1.4;
    const CENTERED: f32 = 0.25;
    const PITCH_TOLERANCE: f32 = 0.25;
    const MIN_LINES: usize = 3;
    const MAX_PITCHES: u32 = 2;

    let (height, spans) = all_line_spans(&screen.crop_imm(x, y, w, h).to_rgba8())?;
    if spans.len() < MIN_LINES {
        return None;
    }
    let mut centers: Vec<i64> = spans.iter().map(|(_, l, r)| (l + r) as i64).collect();
    centers.sort_unstable();
    let middle = centers[centers.len() / 2];
    let mut pitches: Vec<u32> = spans.windows(2).map(|p| p[1].0.top - p[0].0.top).collect();
    pitches.sort_unstable();
    let pitch = pitches[pitches.len() / 2] as f32;

    let (_, column) = all_line_spans(&screen.crop_imm(x, 0, w, screen.height()).to_rgba8())?;
    let first = column.iter().position(|(line, _, _)| line.top >= y)?;
    let last = column.iter().rposition(|(line, _, _)| line.bottom <= y + h)?;
    if last < first {
        return None;
    }
    let tolerance = height as f32 * PITCH_TOLERANCE;
    let reach = MAX_PITCHES as f32 * pitch + tolerance;
    let is_tooltips = |(line, left, right): &LineSpan, off: f32| {
        let tall = (line.bottom - line.top) as f32;
        let centered =
            ((left + right) as i64 - middle).abs() <= (2.0 * height as f32 * CENTERED) as i64;
        let pitched = (1..=MAX_PITCHES).any(|n| (off - n as f32 * pitch).abs() <= tolerance);
        tall >= height as f32 * MIN_HEIGHT && tall <= height as f32 * MAX_HEIGHT && centered && pitched
    };
    let mut top = column[first].0.top;
    for span in column[..first].iter().rev() {
        let off = (top - span.0.top) as f32;
        if off > reach {
            break;
        }
        if is_tooltips(span, off) {
            top = span.0.top;
        }
    }
    let (mut last_top, mut bottom) = (column[last].0.top, column[last].0.bottom);
    for span in &column[last + 1..] {
        let off = (span.0.top - last_top) as f32;
        if off > reach {
            break;
        }
        if is_tooltips(span, off) {
            (last_top, bottom) = (span.0.top, span.0.bottom);
        }
    }
    let pad = (height as f32 * LINE_PAD).round() as u32;
    Some((top, bottom, pad))
}
