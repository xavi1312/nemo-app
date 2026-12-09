//! The OCR pipeline around the two models: detection (resize, normalize,
//! boxes from the probability map), recognition (crop, resize, CTC decode)
//! and reading order. Everything here is independent of the inference
//! library, so it runs against a fake [`Engine`] in the tests.

use image::imageops::{self, FilterType};
use image::{GrayImage, ImageBuffer, Luma};

use super::{Engine, GrayPage, MAX_PAGE_PIXELS, OcrError};

/// Longest side of the image given to the detector.
const DET_MAX_SIDE: f32 = 1600.0;
/// The detector needs sides that are multiples of this.
const DET_STRIDE: f32 = 32.0;
/// Pixels of the probability map above this belong to text.
const DET_THRESHOLD: f32 = 0.3;
/// Regions whose mean probability is lower are discarded.
const DET_MIN_SCORE: f32 = 0.6;
/// Regions thinner than this, in probability map pixels, are discarded.
const DET_MIN_SIDE: f32 = 3.0;
/// How much a region grows to recover the edge of the text.
const UNCLIP_RATIO: f32 = 1.5;
/// ImageNet statistics, applied to the gray value of the three channels.
const DET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const DET_STD: [f32; 3] = [0.229, 0.224, 0.225];
/// Height of the recognizer input and the widest line it gets.
pub(super) const REC_HEIGHT: u32 = 48;
const REC_MIN_WIDTH: u32 = 8;
const REC_MAX_WIDTH: u32 = 3200;

/// Axis-aligned text box in page pixels; `x1` and `y1` are exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TextBox {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

fn check_size(width: u32, height: u32) -> Result<(), OcrError> {
    if u64::from(width) * u64::from(height) > MAX_PAGE_PIXELS {
        return Err(OcrError::PageTooLarge);
    }
    Ok(())
}

/// Reads the text of `page`.
pub(super) fn recognize(
    engine: &mut dyn Engine,
    dict: &[String],
    page: &GrayPage,
) -> Result<String, OcrError> {
    check_size(page.width, page.height)?;
    let view = ImageBuffer::<Luma<u8>, &[u8]>::from_raw(page.width, page.height, &page.pixels[..])
        .ok_or(OcrError::InvalidPage)?;
    let boxes = detect(engine, &view)?;
    let mut items = Vec::with_capacity(boxes.len());
    for text_box in boxes {
        let Some(crop) = crop(page, text_box) else {
            continue;
        };
        let text = read_line(engine, dict, &crop)?;
        if !text.is_empty() {
            items.push((text_box, text));
        }
    }
    Ok(reading_order(items))
}

/// Copies the pixels of `text_box` (inside the page by construction).
fn crop(page: &GrayPage, text_box: TextBox) -> Option<GrayImage> {
    let (width, height) = (text_box.x1 - text_box.x0, text_box.y1 - text_box.y0);
    let mut pixels = Vec::with_capacity(width as usize * height as usize);
    for y in text_box.y0..text_box.y1 {
        let start = y as usize * page.width as usize + text_box.x0 as usize;
        pixels.extend_from_slice(&page.pixels[start..start + width as usize]);
    }
    GrayImage::from_raw(width, height, pixels)
}

type View<'a> = ImageBuffer<Luma<u8>, &'a [u8]>;

/// Size of the image given to the detector: the long side at most
/// [`DET_MAX_SIDE`] and both sides multiples of [`DET_STRIDE`].
fn detection_size(width: u32, height: u32) -> (u32, u32) {
    let ratio = (DET_MAX_SIDE / width.max(height) as f32).min(1.0);
    let side = |length: u32| {
        // Truncation is intended: the result is a small positive count.
        (((length as f32 * ratio) / DET_STRIDE).round() as u32).max(1) * DET_STRIDE as u32
    };
    (side(width), side(height))
}

fn detect(engine: &mut dyn Engine, view: &View<'_>) -> Result<Vec<TextBox>, OcrError> {
    let (width, height) = view.dimensions();
    let (small_width, small_height) = detection_size(width, height);
    let small = imageops::resize(view, small_width, small_height, FilterType::Triangle);
    let plane = small.len();
    let mut data = vec![0f32; 3 * plane];
    for (index, pixel) in small.pixels().enumerate() {
        let value = f32::from(pixel[0]) / 255.0;
        for channel in 0..3 {
            data[channel * plane + index] = (value - DET_MEAN[channel]) / DET_STD[channel];
        }
    }
    let output = engine.run_det(small_height as usize, small_width as usize, data)?;
    let [1, 1, map_height, map_width] = output.shape[..] else {
        return Err(OcrError::ModelOutputs);
    };
    if map_height == 0 || map_width == 0 || output.data.len() != map_height * map_width {
        return Err(OcrError::ModelOutputs);
    }
    Ok(boxes_from_map(
        &output.data,
        (map_width, map_height),
        (width, height),
    ))
}

/// Binarizes the probability map, finds its connected regions (4
/// neighbours), drops weak and thin ones, grows the rest and maps them to
/// page pixels.
fn boxes_from_map(
    prob: &[f32],
    (map_width, map_height): (usize, usize),
    (width, height): (u32, u32),
) -> Vec<TextBox> {
    let mut seen = vec![false; prob.len()];
    let mut boxes = Vec::new();
    let (scale_x, scale_y) = (
        width as f32 / map_width as f32,
        height as f32 / map_height as f32,
    );
    // Start bounds are inclusive and end bounds exclusive, so an end may
    // reach the page edge itself.
    let start_x = |value: f32| (value * scale_x).clamp(0.0, width as f32 - 1.0) as u32;
    let start_y = |value: f32| (value * scale_y).clamp(0.0, height as f32 - 1.0) as u32;
    let end_x = |value: f32| (value * scale_x).clamp(0.0, width as f32) as u32;
    let end_y = |value: f32| (value * scale_y).clamp(0.0, height as f32) as u32;
    for start in 0..prob.len() {
        if seen[start] || prob[start] <= DET_THRESHOLD {
            continue;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (map_width, map_height, 0, 0);
        let (mut sum, mut count) = (0f32, 0usize);
        let mut stack = vec![start];
        seen[start] = true;
        while let Some(index) = stack.pop() {
            let (x, y) = (index % map_width, index / map_width);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            sum += prob[index];
            count += 1;
            let mut visit = |other: usize| {
                if !seen[other] && prob[other] > DET_THRESHOLD {
                    seen[other] = true;
                    stack.push(other);
                }
            };
            if x > 0 {
                visit(index - 1);
            }
            if x + 1 < map_width {
                visit(index + 1);
            }
            if y > 0 {
                visit(index - map_width);
            }
            if y + 1 < map_height {
                visit(index + map_width);
            }
        }
        let (region_width, region_height) = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);
        if region_width.min(region_height) < DET_MIN_SIDE || sum / (count as f32) < DET_MIN_SCORE {
            continue;
        }
        let distance = unclip_distance(region_width, region_height);
        let text_box = TextBox {
            x0: start_x(x0 as f32 - distance),
            y0: start_y(y0 as f32 - distance),
            x1: end_x(x1 as f32 + 1.0 + distance),
            y1: end_y(y1 as f32 + 1.0 + distance),
        };
        if text_box.x1 > text_box.x0 && text_box.y1 > text_box.y0 {
            boxes.push(text_box);
        }
    }
    boxes
}

/// How far a region of `width` by `height` grows on every side.
fn unclip_distance(width: f32, height: f32) -> f32 {
    width * height * UNCLIP_RATIO / (2.0 * (width + height))
}

/// Crops one text box to a line of the recognizer height and decodes it.
fn read_line(
    engine: &mut dyn Engine,
    dict: &[String],
    crop: &GrayImage,
) -> Result<String, OcrError> {
    let (crop_width, crop_height) = crop.dimensions();
    let width = ((crop_width as f32 * REC_HEIGHT as f32 / crop_height as f32).ceil() as u32)
        .clamp(REC_MIN_WIDTH, REC_MAX_WIDTH);
    let line: GrayImage = imageops::resize(crop, width, REC_HEIGHT, FilterType::Triangle);
    let plane = line.len();
    let mut data = vec![0f32; 3 * plane];
    for (index, pixel) in line.pixels().enumerate() {
        let value = (f32::from(pixel[0]) / 255.0 - 0.5) / 0.5;
        for channel in 0..3 {
            data[channel * plane + index] = value;
        }
    }
    let output = engine.run_rec(width as usize, data)?;
    let [1, steps, classes] = output.shape[..] else {
        return Err(OcrError::ModelOutputs);
    };
    if output.data.len() != steps * classes {
        return Err(OcrError::ModelOutputs);
    }
    ctc_decode(&output.data, steps, classes, dict)
}

/// Greedy CTC decoding: index 0 is the blank, the dictionary follows and the
/// last class is the space.
fn ctc_decode(
    logits: &[f32],
    steps: usize,
    classes: usize,
    dict: &[String],
) -> Result<String, OcrError> {
    if classes != dict.len() + 2 {
        return Err(OcrError::DictionaryMismatch);
    }
    let mut text = String::new();
    let mut previous = 0;
    for row in logits.chunks_exact(classes).take(steps) {
        let best = (0..classes)
            .max_by(|&a, &b| row[a].total_cmp(&row[b]))
            .unwrap_or(0);
        if best != 0 && best != previous {
            if best == classes - 1 {
                text.push(' ');
            } else {
                text.push_str(&dict[best - 1]);
            }
        }
        previous = best;
    }
    Ok(text)
}

/// Boxes whose vertical center falls inside another box of the line form a
/// line; lines go top to bottom and the boxes of a line left to right,
/// separated by one space.
fn reading_order(mut items: Vec<(TextBox, String)>) -> String {
    items.sort_by_key(|(text_box, _)| (text_box.y0 + text_box.y1) / 2);
    let mut lines: Vec<Vec<(TextBox, String)>> = Vec::new();
    for (text_box, text) in items {
        let center = (text_box.y0 + text_box.y1) / 2;
        match lines.last_mut() {
            Some(line)
                if line
                    .iter()
                    .any(|(other, _)| center >= other.y0 && center <= other.y1) =>
            {
                line.push((text_box, text));
            }
            _ => lines.push(vec![(text_box, text)]),
        }
    }
    lines
        .into_iter()
        .map(|mut line| {
            line.sort_by_key(|(text_box, _)| text_box.x0);
            line.into_iter()
                .map(|(_, text)| text)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::ocr::Output;

    fn dict() -> Vec<String> {
        ["a", "b", "ñ"].iter().map(|s| s.to_string()).collect()
    }

    /// One-hot logits: one row per class index in `classes` (0 blank,
    /// 1..=3 dictionary, 4 space).
    fn logits(rows: &[usize]) -> Vec<f32> {
        let mut data = vec![0f32; rows.len() * 5];
        for (step, &class) in rows.iter().enumerate() {
            data[step * 5 + class] = 1.0;
        }
        data
    }

    #[test]
    fn ctc_collapses_repeats_and_drops_blanks() {
        // a a blank a b b space ñ
        let data = logits(&[1, 1, 0, 1, 2, 2, 4, 3]);
        assert_eq!(ctc_decode(&data, 8, 5, &dict()).unwrap(), "aab ñ");
        assert_eq!(ctc_decode(&logits(&[0, 0]), 2, 5, &dict()).unwrap(), "");
    }

    #[test]
    fn ctc_rejects_a_model_that_does_not_match_the_dictionary() {
        assert!(matches!(
            ctc_decode(&logits(&[1]), 1, 5, &["a".to_owned()]),
            Err(OcrError::DictionaryMismatch)
        ));
    }

    #[test]
    fn detection_size_is_capped_and_a_multiple_of_32() {
        assert_eq!(detection_size(2480, 3508), (1120, 1600));
        assert_eq!(detection_size(100, 50), (96, 64));
        assert_eq!(detection_size(1, 1), (32, 32));
        let (w, h) = detection_size(3000, 40);
        assert_eq!((w, h), (1600, 32));
    }

    #[test]
    fn unclip_distance_follows_the_area_over_the_perimeter() {
        // 100 x 10: 100 * 10 * 1.5 / (2 * 110)
        let distance = unclip_distance(100.0, 10.0);
        assert!((distance - 1500.0 / 220.0).abs() < 1e-6);
    }

    /// Map of 40 x 20 with a block of the given probability at x 10..30,
    /// y 5..15.
    fn map(block: f32) -> Vec<f32> {
        let mut prob = vec![0f32; 40 * 20];
        for y in 5..15 {
            for x in 10..30 {
                prob[y * 40 + x] = block;
            }
        }
        prob
    }

    #[test]
    fn a_region_becomes_a_grown_box_in_page_pixels() {
        // Map 40 x 20 over a page of 400 x 200: every map pixel is 10 px.
        let boxes = boxes_from_map(&map(0.9), (40, 20), (400, 200));
        let distance = unclip_distance(20.0, 10.0);
        let expected = TextBox {
            x0: ((10.0 - distance) * 10.0) as u32,
            y0: ((5.0 - distance) * 10.0) as u32,
            x1: ((30.0 + distance) * 10.0) as u32,
            // Clamped to the page edge, which stays inside the box.
            y1: (((15.0 + distance) * 10.0) as u32).min(200),
        };
        assert_eq!(boxes, [expected]);
    }

    #[test]
    fn weak_thin_and_separate_regions_are_handled() {
        // Mean 0.5 is below 0.6: dropped.
        assert!(boxes_from_map(&map(0.5), (40, 20), (400, 200)).is_empty());
        // Two pixels thick: dropped.
        let mut thin = vec![0f32; 40 * 20];
        for x in 5..35 {
            thin[3 * 40 + x] = 0.9;
            thin[4 * 40 + x] = 0.9;
        }
        assert!(boxes_from_map(&thin, (40, 20), (400, 200)).is_empty());
        // Two blocks touching only on a diagonal are two regions (4
        // neighbours).
        let mut two = vec![0f32; 40 * 20];
        for y in 0..5 {
            for x in 0..5 {
                two[y * 40 + x] = 0.9;
                two[(y + 5) * 40 + x + 5] = 0.9;
            }
        }
        assert_eq!(boxes_from_map(&two, (40, 20), (400, 200)).len(), 2);
    }

    fn text_box(x0: u32, y0: u32, x1: u32, y1: u32) -> TextBox {
        TextBox { x0, y0, x1, y1 }
    }

    #[test]
    fn reading_order_groups_lines_and_sorts_boxes() {
        let items = vec![
            (text_box(300, 100, 400, 140), "second line".to_owned()),
            (text_box(200, 12, 280, 52), "right".to_owned()),
            (text_box(10, 10, 100, 50), "left".to_owned()),
            (text_box(110, 20, 190, 60), "middle".to_owned()),
        ];
        assert_eq!(reading_order(items), "left middle right\nsecond line");
        assert_eq!(reading_order(Vec::new()), "");
    }

    /// Engine that answers the detector with a fixed map and the recognizer
    /// with queued outputs, recording what it was asked.
    struct FakeEngine {
        det: Output,
        rec: VecDeque<Output>,
        det_calls: Vec<(usize, usize, usize)>,
        rec_widths: Vec<usize>,
    }

    impl FakeEngine {
        fn new(det: Output, rec: Vec<Output>) -> Self {
            Self {
                det,
                rec: rec.into(),
                det_calls: Vec::new(),
                rec_widths: Vec::new(),
            }
        }
    }

    impl Engine for FakeEngine {
        fn run_det(
            &mut self,
            height: usize,
            width: usize,
            data: Vec<f32>,
        ) -> Result<Output, OcrError> {
            assert_eq!(data.len(), 3 * height * width);
            self.det_calls.push((height, width, data.len()));
            Ok(self.det.clone())
        }

        fn run_rec(&mut self, width: usize, data: Vec<f32>) -> Result<Output, OcrError> {
            assert_eq!(data.len(), 3 * 48 * width);
            self.rec_widths.push(width);
            self.rec.pop_front().ok_or(OcrError::Inference)
        }
    }

    fn rec_output(rows: &[usize]) -> Output {
        Output {
            shape: vec![1, rows.len(), 5],
            data: logits(rows),
        }
    }

    fn det_output() -> Output {
        Output {
            shape: vec![1, 1, 20, 40],
            data: map(0.9),
        }
    }

    #[test]
    fn a_page_is_read_end_to_end_with_a_fake_engine() {
        let page = GrayPage::new(400, 200, vec![200; 400 * 200]).unwrap();
        let mut engine = FakeEngine::new(det_output(), vec![rec_output(&[1, 0, 2, 4, 3])]);
        let text = recognize(&mut engine, &dict(), &page).unwrap();
        assert_eq!(text, "ab ñ");
        assert_eq!(engine.det_calls.len(), 1);
        // 400 x 200 is below the cap: sides rounded to multiples of 32.
        assert_eq!((engine.det_calls[0].0, engine.det_calls[0].1), (192, 416));
        // The box is about 28 x 12 map pixels: wide lines get proportional
        // width at height 48.
        assert_eq!(engine.rec_widths.len(), 1);
        assert!(engine.rec_widths[0] >= 8);
    }

    #[test]
    fn a_page_without_text_gives_an_empty_string() {
        let page = GrayPage::new(64, 64, vec![255; 64 * 64]).unwrap();
        let blank = Output {
            shape: vec![1, 1, 2, 2],
            data: vec![0.0; 4],
        };
        let mut engine = FakeEngine::new(blank, vec![]);
        assert_eq!(recognize(&mut engine, &dict(), &page).unwrap(), "");
        assert!(engine.rec_widths.is_empty());
    }

    #[test]
    fn boxes_that_read_as_nothing_are_left_out() {
        let page = GrayPage::new(400, 200, vec![200; 400 * 200]).unwrap();
        let mut engine = FakeEngine::new(det_output(), vec![rec_output(&[0, 0])]);
        assert_eq!(recognize(&mut engine, &dict(), &page).unwrap(), "");
    }

    #[test]
    fn a_page_over_50_megapixels_is_not_read() {
        let page = GrayPage::new(7072, 7072, vec![0; 7072 * 7072]).unwrap();
        let mut engine = FakeEngine::new(det_output(), vec![]);
        assert!(matches!(
            recognize(&mut engine, &dict(), &page),
            Err(OcrError::PageTooLarge)
        ));
        assert!(engine.det_calls.is_empty());
        // Exactly 50 megapixels is allowed.
        assert!(check_size(10_000, 5_000).is_ok());
        assert!(check_size(10_000, 5_001).is_err());
    }

    #[test]
    fn unexpected_model_outputs_are_errors() {
        let page = GrayPage::new(400, 200, vec![200; 400 * 200]).unwrap();
        let bad_det = Output {
            shape: vec![1, 3, 20, 40],
            data: vec![0.0; 3 * 20 * 40],
        };
        let mut engine = FakeEngine::new(bad_det, vec![]);
        assert!(matches!(
            recognize(&mut engine, &dict(), &page),
            Err(OcrError::ModelOutputs)
        ));
        let mut engine = FakeEngine::new(
            det_output(),
            vec![Output {
                shape: vec![1, 2, 5],
                data: vec![0.0; 3],
            }],
        );
        assert!(matches!(
            recognize(&mut engine, &dict(), &page),
            Err(OcrError::ModelOutputs)
        ));
        // Classes that do not match the dictionary.
        let mut engine = FakeEngine::new(
            det_output(),
            vec![Output {
                shape: vec![1, 1, 7],
                data: vec![0.0; 7],
            }],
        );
        assert!(matches!(
            recognize(&mut engine, &dict(), &page),
            Err(OcrError::DictionaryMismatch)
        ));
    }
}
