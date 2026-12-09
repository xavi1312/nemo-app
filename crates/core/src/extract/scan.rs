//! Text from pictures with OCR: image files, and the PDF pages that have no
//! text layer.
//!
//! Images are decoded with `image` (PNG, JPEG) and `tiff` (every page of a
//! TIFF), PDF pages are drawn with `hayro`; both are turned into grayscale
//! [`GrayPage`]s for the model. All of it runs under `catch_unwind`, so a
//! malformed file or page fails on its own. As with the PDF reader, the panic
//! message still reaches the process panic hook, which interfaces must have
//! silenced.
//!
//! No error here ever holds recognized text.

use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};

use hayro::hayro_syntax::Pdf;
use image::{DynamicImage, ImageBuffer, ImageDecoder, ImageFormat, ImageReader};
use tiff::ColorType;
use tiff::decoder::{Decoder, DecodingResult};

use super::{ExtractError, Raw};
use crate::ocr::{GrayPage, MAX_PAGE_PIXELS, Ocr};
use crate::progress::{CancellationToken, ProgressEvent, ProgressSink};

const FORMAT: &str = "image";
const TOO_LARGE: &str = "maximum OCR page size (50 megapixels)";
/// Resolution PDF pages are drawn at.
const PDF_DPI: f64 = 300.0;
/// `hayro` draws into a pixmap whose sides are 16-bit.
const MAX_SIDE: f64 = 65_535.0;

/// Why one page of an image could not be turned into a [`GrayPage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageError {
    TooLarge,
    Unreadable,
}

/// Reads one page with the model. `Ok(None)`: this page could not be read and
/// is skipped; an error stops the document (the model did not load).
type Recognize<'a> = dyn FnMut(&GrayPage) -> Result<Option<String>, ExtractError> + 'a;

/// Reads `page` with `ocr`.
fn recognize(ocr: &mut Ocr, page: &GrayPage) -> Result<Option<String>, ExtractError> {
    let model = ocr.model()?;
    Ok(catch_unwind(AssertUnwindSafe(|| model.recognize(page)))
        .ok()
        .and_then(Result::ok))
}

// --- images ---------------------------------------------------------------

/// Extracts the text of a PNG, JPEG or TIFF (every page) with `ocr`.
pub(super) fn extract_image(
    bytes: &[u8],
    ocr: &mut Ocr,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Raw, ExtractError> {
    extract_image_with(bytes, &mut |page| recognize(ocr, page), cancel, progress)
}

fn extract_image_with(
    bytes: &[u8],
    read: &mut Recognize<'_>,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Raw, ExtractError> {
    let format = catch_unwind(|| image::guess_format(bytes))
        .map_err(|_| corrupt())?
        .map_err(|_| corrupt())?;
    match format {
        ImageFormat::Png | ImageFormat::Jpeg => {
            read_pages(1, |_| decode_single(bytes), read, cancel, progress)
        }
        ImageFormat::Tiff => {
            let mut tiff = catch_unwind(AssertUnwindSafe(|| TiffPages::open(bytes)))
                .map_err(|_| corrupt())?
                .ok_or_else(corrupt)?;
            let total = tiff.total;
            read_pages(
                total,
                |index| {
                    catch_unwind(AssertUnwindSafe(|| tiff.page(index)))
                        .unwrap_or(Err(PageError::Unreadable))
                },
                read,
                cancel,
                progress,
            )
        }
        _ => Err(corrupt()),
    }
}

/// Decodes `total` pages one at a time, reads each with `read` and joins the
/// texts. A page that cannot be decoded or read is skipped and counted; the
/// file fails only when no page could be read.
fn read_pages(
    total: usize,
    mut decode: impl FnMut(usize) -> Result<GrayPage, PageError>,
    read: &mut Recognize<'_>,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> Result<Raw, ExtractError> {
    let mut texts = Vec::with_capacity(total);
    let mut skipped = 0;
    let mut too_large = false;
    for index in 0..total {
        if cancel.is_cancelled() {
            return Err(ExtractError::Cancelled);
        }
        let page = index + 1;
        progress.event(ProgressEvent::PageProgress { page, total });
        let text = match decode(index) {
            Ok(gray) => {
                let outcome = read(&gray);
                drop(gray);
                outcome?
            }
            Err(error) => {
                too_large |= error == PageError::TooLarge;
                None
            }
        };
        progress.event(ProgressEvent::OcrPage { page, total });
        match text {
            Some(text) => texts.push(text),
            None => skipped += 1,
        }
    }
    if skipped == total {
        return Err(if too_large {
            ExtractError::TooLarge { limit: TOO_LARGE }
        } else {
            corrupt()
        });
    }
    Ok(Raw {
        ocr_pages: texts.len(),
        text: texts.join("\n\n"),
        needs_ocr: false,
        skipped_parts: skipped,
    })
}

/// Fails for a page of more than [`MAX_PAGE_PIXELS`] pixels or with a side of
/// zero; called from the file header, before anything is allocated.
fn check_dimensions(width: u32, height: u32) -> Result<(), PageError> {
    if width == 0 || height == 0 {
        return Err(PageError::Unreadable);
    }
    if u64::from(width) * u64::from(height) > MAX_PAGE_PIXELS {
        return Err(PageError::TooLarge);
    }
    Ok(())
}

/// A PNG or JPEG as grayscale.
fn decode_single(bytes: &[u8]) -> Result<GrayPage, PageError> {
    catch_unwind(AssertUnwindSafe(|| {
        let reader = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|_| PageError::Unreadable)?;
        let decoder = reader.into_decoder().map_err(|_| PageError::Unreadable)?;
        let (width, height) = decoder.dimensions();
        check_dimensions(width, height)?;
        let image = DynamicImage::from_decoder(decoder).map_err(|_| PageError::Unreadable)?;
        gray_page(image)
    }))
    .unwrap_or(Err(PageError::Unreadable))
}

fn gray_page(image: DynamicImage) -> Result<GrayPage, PageError> {
    let gray = image.into_luma8();
    GrayPage::new(gray.width(), gray.height(), gray.into_raw()).map_err(|_| PageError::Unreadable)
}

/// The pages of a TIFF, decoded one at a time.
struct TiffPages<'a> {
    decoder: Decoder<Cursor<&'a [u8]>>,
    total: usize,
}

impl<'a> TiffPages<'a> {
    /// Opens the TIFF and counts its pages, which only walks the page
    /// directories.
    fn open(bytes: &'a [u8]) -> Option<Self> {
        let mut decoder = Decoder::new(Cursor::new(bytes)).ok()?;
        let mut total = 1;
        while decoder.more_images() && decoder.next_image().is_ok() {
            total += 1;
        }
        Some(Self { decoder, total })
    }

    fn page(&mut self, index: usize) -> Result<GrayPage, PageError> {
        self.decoder
            .seek_to_image(index)
            .map_err(|_| PageError::Unreadable)?;
        let (width, height) = self
            .decoder
            .dimensions()
            .map_err(|_| PageError::Unreadable)?;
        check_dimensions(width, height)?;
        let color = self
            .decoder
            .colortype()
            .map_err(|_| PageError::Unreadable)?;
        let data = self
            .decoder
            .read_image()
            .map_err(|_| PageError::Unreadable)?;
        tiff_gray(width, height, color, data)
    }
}

/// Converts a decoded TIFF page to grayscale. Palette, CMYK and the other
/// rare layouts are not read.
fn tiff_gray(
    width: u32,
    height: u32,
    color: ColorType,
    data: DecodingResult,
) -> Result<GrayPage, PageError> {
    let image = match (color, data) {
        (ColorType::Gray(8), DecodingResult::U8(v)) => {
            ImageBuffer::from_raw(width, height, v).map(DynamicImage::ImageLuma8)
        }
        (ColorType::Gray(16), DecodingResult::U16(v)) => {
            ImageBuffer::from_raw(width, height, v).map(DynamicImage::ImageLuma16)
        }
        (ColorType::GrayA(8), DecodingResult::U8(v)) => {
            ImageBuffer::from_raw(width, height, v).map(DynamicImage::ImageLumaA8)
        }
        (ColorType::GrayA(16), DecodingResult::U16(v)) => {
            ImageBuffer::from_raw(width, height, v).map(DynamicImage::ImageLumaA16)
        }
        (ColorType::RGB(8), DecodingResult::U8(v)) => {
            ImageBuffer::from_raw(width, height, v).map(DynamicImage::ImageRgb8)
        }
        (ColorType::RGB(16), DecodingResult::U16(v)) => {
            ImageBuffer::from_raw(width, height, v).map(DynamicImage::ImageRgb16)
        }
        (ColorType::RGBA(8), DecodingResult::U8(v)) => {
            ImageBuffer::from_raw(width, height, v).map(DynamicImage::ImageRgba8)
        }
        (ColorType::RGBA(16), DecodingResult::U16(v)) => {
            ImageBuffer::from_raw(width, height, v).map(DynamicImage::ImageRgba16)
        }
        (ColorType::Gray(bits @ (1 | 2 | 4)), DecodingResult::U8(v)) => {
            unpack_gray(&v, width, height, bits)
                .and_then(|pixels| ImageBuffer::from_raw(width, height, pixels))
                .map(DynamicImage::ImageLuma8)
        }
        _ => None,
    };
    gray_page(image.ok_or(PageError::Unreadable)?)
}

/// Unpacks 1, 2 or 4-bit gray samples, packed row by row with each row
/// starting on a byte, into 8-bit gray. Samples that already come one per
/// byte are only scaled.
fn unpack_gray(data: &[u8], width: u32, height: u32, bits: u8) -> Option<Vec<u8>> {
    let (width, height, bits) = (width as usize, height as usize, usize::from(bits));
    let max = (1usize << bits) - 1;
    let scale = |value: usize| u8::try_from(value * 255 / max).unwrap_or(u8::MAX);
    let row_bytes = (width * bits).div_ceil(8);
    if data.len() == row_bytes * height {
        let mut pixels = Vec::with_capacity(width * height);
        for row in data.chunks(row_bytes) {
            for x in 0..width {
                let shift = 8 - bits - (x * bits) % 8;
                let value = usize::from(row[x * bits / 8] >> shift) & max;
                pixels.push(scale(value));
            }
        }
        Some(pixels)
    } else if data.len() == width * height {
        Some(data.iter().map(|&v| scale(usize::from(v) & max)).collect())
    } else {
        None
    }
}

// --- PDF pages ------------------------------------------------------------

/// Reader of the pages of a PDF without text: draws page `index` (0-based) at
/// 300 dpi (less for a huge page) and reads it with `ocr`. The PDF is parsed
/// on the first page asked for, and the model is loaded then too.
pub(super) fn scanned_pages<'a>(
    bytes: &'a [u8],
    ocr: &'a mut Ocr,
) -> impl FnMut(usize) -> Result<Option<String>, ExtractError> + 'a {
    let mut pdf: Option<Option<Pdf>> = None;
    move |index| {
        let pdf = pdf.get_or_insert_with(|| {
            catch_unwind(|| Pdf::new(bytes.to_vec()))
                .ok()
                .and_then(Result::ok)
        });
        // Load the model before drawing: a missing model must not be hidden
        // by a page that cannot be drawn.
        ocr.model()?;
        let Some(pdf) = pdf.as_ref() else {
            return Ok(None);
        };
        let Some(gray) = catch_unwind(AssertUnwindSafe(|| {
            let page = pdf.pages().get(index)?;
            rasterize(page)
        }))
        .ok()
        .flatten() else {
            return Ok(None);
        };
        recognize(ocr, &gray)
    }
}

/// Scale from PDF points to pixels: 300 dpi, lowered so the page stays within
/// [`MAX_PAGE_PIXELS`] and the 16-bit sides of the pixmap.
fn render_scale(width_pt: f32, height_pt: f32) -> f64 {
    let mut scale = PDF_DPI / 72.0;
    let width = f64::from(width_pt).max(1.0);
    let height = f64::from(height_pt).max(1.0);
    let pixels = width * scale * height * scale;
    if pixels > MAX_PAGE_PIXELS as f64 {
        scale *= (MAX_PAGE_PIXELS as f64 / pixels).sqrt() * 0.999;
    }
    let longest = width.max(height) * scale;
    if longest > MAX_SIDE {
        scale *= MAX_SIDE / longest * 0.999;
    }
    scale
}

/// Draws a page on white and converts it to grayscale.
fn rasterize(page: &hayro::hayro_syntax::page::Page<'_>) -> Option<GrayPage> {
    let (width, height) = page.render_dimensions();
    let scale = render_scale(width, height) as f32;
    let pixmap = hayro::render(
        page,
        &hayro::RenderCache::new(),
        &Default::default(),
        &Default::default(),
        &hayro::PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: hayro::vello_cpu::color::palette::css::WHITE,
        },
    );
    let (width, height) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
    let (rgba, _) = pixmap.data_as_u8_slice().as_chunks::<4>();
    let pixels: Vec<u8> = rgba
        .iter()
        .map(|px| {
            let weighted = u32::from(px[0]) * 299 + u32::from(px[1]) * 587 + u32::from(px[2]) * 114;
            (weighted / 1000) as u8
        })
        .collect();
    GrayPage::new(width, height, pixels).ok()
}

fn corrupt() -> ExtractError {
    ExtractError::Corrupt { format: FORMAT }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::progress::NoProgress;

    fn tiff_bytes(pages: &[(u32, u32, u8)]) -> Vec<u8> {
        use tiff::encoder::{TiffEncoder, colortype};
        let mut out = Cursor::new(Vec::new());
        let mut encoder = TiffEncoder::new(&mut out).expect("encoder");
        for &(width, height, value) in pages {
            let data = vec![value; (width * height) as usize];
            encoder
                .write_image::<colortype::Gray8>(width, height, &data)
                .expect("page");
        }
        out.into_inner()
    }

    /// Reads every page as `<width>x<height>:<first pixel>`.
    fn describe(bytes: &[u8]) -> Result<Raw, ExtractError> {
        extract_image_with(
            bytes,
            &mut |page| {
                Ok(Some(format!(
                    "{}x{}:{}",
                    page.width(),
                    page.height(),
                    page.pixels()[0]
                )))
            },
            &CancellationToken::new(),
            &NoProgress,
        )
    }

    #[test]
    fn every_page_of_a_tiff_is_read_in_order() {
        let raw = describe(&tiff_bytes(&[(4, 3, 10), (5, 2, 20), (2, 2, 30)])).expect("reads");
        assert_eq!(raw.text, "4x3:10\n\n5x2:20\n\n2x2:30");
        assert_eq!(raw.ocr_pages, 3);
        assert_eq!(raw.skipped_parts, 0);
        assert!(!raw.needs_ocr);
    }

    #[test]
    fn a_single_page_tiff_is_one_page() {
        let raw = describe(&tiff_bytes(&[(4, 3, 7)])).expect("reads");
        assert_eq!(raw.text, "4x3:7");
        assert_eq!(raw.ocr_pages, 1);
    }

    #[test]
    fn a_page_the_model_cannot_read_is_skipped_and_counted() {
        let mut calls = 0;
        let raw = extract_image_with(
            &tiff_bytes(&[(2, 2, 1), (2, 2, 2), (2, 2, 3)]),
            &mut |_| {
                calls += 1;
                Ok((calls != 2).then(|| format!("page {calls}")))
            },
            &CancellationToken::new(),
            &NoProgress,
        )
        .expect("other pages survive");
        assert_eq!(raw.text, "page 1\n\npage 3");
        assert_eq!(raw.ocr_pages, 2);
        assert_eq!(raw.skipped_parts, 1);
    }

    #[test]
    fn an_image_that_no_page_of_can_be_read_is_corrupt() {
        let result = extract_image_with(
            &tiff_bytes(&[(2, 2, 1)]),
            &mut |_| Ok(None),
            &CancellationToken::new(),
            &NoProgress,
        );
        assert!(matches!(
            result,
            Err(ExtractError::Corrupt { format: "image" })
        ));
    }

    #[test]
    fn a_model_that_does_not_load_stops_the_file() {
        let result = extract_image_with(
            &tiff_bytes(&[(2, 2, 1), (2, 2, 2)]),
            &mut |_| {
                Err(ExtractError::OcrModel {
                    reason: "x".to_owned(),
                })
            },
            &CancellationToken::new(),
            &NoProgress,
        );
        assert!(matches!(result, Err(ExtractError::OcrModel { .. })));
    }

    #[test]
    fn bytes_that_are_not_an_image_are_corrupt() {
        for bytes in [&b""[..], b"hello world, not an image", b"GIF89a\x01\x00"] {
            assert!(matches!(
                describe(bytes),
                Err(ExtractError::Corrupt { format: "image" })
            ));
        }
    }

    #[test]
    fn cancelling_stops_between_pages() {
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        let result = extract_image_with(
            &tiff_bytes(&[(2, 2, 1), (2, 2, 2)]),
            &mut |_| {
                trigger.cancel();
                Ok(Some(String::new()))
            },
            &cancel,
            &NoProgress,
        );
        assert!(matches!(result, Err(ExtractError::Cancelled)));
    }

    #[test]
    fn the_page_size_limit_is_checked_from_the_header() {
        assert_eq!(check_dimensions(10_000, 5_000), Ok(()));
        assert_eq!(check_dimensions(10_000, 5_001), Err(PageError::TooLarge));
        assert_eq!(
            check_dimensions(u32::MAX, u32::MAX),
            Err(PageError::TooLarge)
        );
        assert_eq!(check_dimensions(0, 5), Err(PageError::Unreadable));
    }

    /// A PNG whose header declares `width x height` and whose pixel data is empty.
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = u32::MAX;
            for &byte in data {
                crc ^= u32::from(byte);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }
        let chunk = |png: &mut Vec<u8>, kind: &[u8], body: &[u8]| {
            let mut data = kind.to_vec();
            data.extend_from_slice(body);
            png.extend_from_slice(&(body.len() as u32).to_be_bytes());
            png.extend_from_slice(&data);
            png.extend_from_slice(&crc32(&data).to_be_bytes());
        };
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        chunk(&mut png, b"IHDR", &ihdr);
        chunk(&mut png, b"IDAT", &[0x78, 0x9c, 0x03, 0x00]);
        png
    }

    #[test]
    fn an_image_over_50_megapixels_is_refused_before_decoding() {
        let mut asked = false;
        let result = extract_image_with(
            &png_header(40_000, 40_000),
            &mut |_| {
                asked = true;
                Ok(Some(String::new()))
            },
            &CancellationToken::new(),
            &NoProgress,
        );
        assert!(matches!(result, Err(ExtractError::TooLarge { .. })));
        assert!(!asked);
    }

    #[test]
    fn one_bit_gray_is_unpacked_per_row() {
        // 3 pixels wide: each row takes one byte, the low 5 bits are padding.
        let pixels = unpack_gray(&[0b1010_0000, 0b0110_0000], 3, 2, 1).expect("unpacks");
        assert_eq!(pixels, [255, 0, 255, 0, 255, 255]);
        let two = unpack_gray(&[0b0011_1000], 3, 1, 2).expect("unpacks");
        assert_eq!(two, [0, 255, 170]);
        assert_eq!(unpack_gray(&[1, 2, 3], 2, 2, 1), None);
    }

    #[test]
    fn big_pdf_pages_are_drawn_below_the_limits() {
        // A4 at 300 dpi is the normal case.
        assert!((render_scale(595.0, 842.0) - 300.0 / 72.0).abs() < 1e-9);
        for (w, h) in [(5000.0, 5000.0), (14_400.0, 14_400.0), (200.0, 14_400.0)] {
            let scale = render_scale(w, h);
            let (pw, ph) = ((f64::from(w) * scale) as u64, (f64::from(h) * scale) as u64);
            assert!(pw * ph <= MAX_PAGE_PIXELS, "{w}x{h}");
            assert!(pw <= 65_535 && ph <= 65_535, "{w}x{h}");
        }
    }
}
