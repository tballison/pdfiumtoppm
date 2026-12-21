// Copyright 2026 Tim Allison
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Choosing pages, sizing, rendering and encoding them.

use std::fs::File;
use std::io::{BufWriter, Write};

use image::DynamicImage;
use pdfium_render::prelude::*;

use crate::args::Opts;
use crate::limits::{lock_part, PartGuard};

pub(crate) enum PageError {
    Memory(usize),
    Other(String),
}

impl From<String> for PageError {
    fn from(s: String) -> Self {
        PageError::Other(s)
    }
}

// binary P6/P5 with pdftoppm's exact header layout; maxval on its own line
fn pnm_header(color: bool, w: u32, h: u32) -> String {
    format!("P{}\n{w} {h}\n255\n", if color { 6 } else { 5 })
}

// in place, dropping row padding: each output byte lands at or before its source
fn bgr_to_rgb_or_gray(buf: &mut Vec<u8>, w: usize, h: usize, stride: usize, gray: bool) {
    let mut o = 0;
    for y in 0..h {
        for x in 0..w {
            let i = y * stride + x * 3;
            let (b, g, r) = (buf[i] as u32, buf[i + 1] as u32, buf[i + 2] as u32);
            if gray {
                buf[o] = ((r * 299 + g * 587 + b * 114) / 1000) as u8;
                o += 1;
            } else {
                buf[o..o + 3].copy_from_slice(&[r as u8, g as u8, b as u8]);
                o += 3;
            }
        }
    }
    buf.truncate(o);
}

// reserve without touching, so RLIMIT_AS is checked before pdfium allocates
fn probe(bytes: usize) -> Result<Vec<u8>, PageError> {
    let mut v = Vec::new();
    v.try_reserve_exact(bytes)
        .map_err(|_| PageError::Memory(bytes))?;
    Ok(v)
}

// like pdftoppm: N is the PDF page number, zero-padded to the page count's width
pub(crate) fn out_name(root: &str, pg: u32, n_pages: u32, ext: &str, singlefile: bool) -> String {
    if singlefile {
        return format!("{root}.{ext}");
    }
    let pad = n_pages.to_string().len();
    format!("{root}-{pg:0pad$}.{ext}")
}

/// The pages of `ranges` that the document has, ascending, cut to `max_pages`.
pub(crate) fn select_pages(
    n_pages: u32,
    ranges: &[(u32, u32)],
    max_pages: Option<u32>,
) -> Vec<u32> {
    ranges
        .iter()
        .flat_map(|&(a, b)| a..=b.min(n_pages))
        .take(max_pages.map_or(usize::MAX, |m| m as usize))
        .collect()
}

// clamp like pdftoppm: -f below 1 is 1, -l past the end is the end
pub(crate) fn page_range(
    n_pages: u32,
    first: Option<u32>,
    last: Option<u32>,
    max_pages: Option<u32>,
) -> Result<(u32, u32), (u32, u32)> {
    let first = first.unwrap_or(1).max(1);
    let mut last = last.unwrap_or(n_pages).min(n_pages);
    if let Some(m) = max_pages {
        last = last.min(first.saturating_add(m).saturating_sub(1));
    }
    if first > last {
        Err((first, last))
    } else {
        Ok((first, last))
    }
}

// pixel size for a w x h pt page, the pixels-per-point scale used, and whether -max-pixels shrank it
fn target_size(w: f32, h: f32, opts: &Opts) -> Result<(i32, i32, f32, bool), String> {
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return Err(format!("degenerate page size {w}x{h} pt"));
    }
    let mut scale = match opts.scale_to {
        Some(s) => s as f32 / w.max(h),
        None => opts.dpi / 72.0,
    };
    let mut downscaled = false;
    if let Some(max) = opts.max_pixels {
        let area = (w as f64 * scale as f64) * (h as f64 * scale as f64);
        if area > max as f64 {
            scale *= (max as f64 / area).sqrt() as f32;
            downscaled = true;
        }
    }
    // pdftoppm rounds up
    let (mut w_px, mut h_px) = ((w * scale).ceil() as i32, (h * scale).ceil() as i32);
    if opts
        .max_pixels
        .is_some_and(|m| w_px as u64 * h_px as u64 > m)
    {
        (w_px, h_px) = ((w * scale) as i32, (h * scale) as i32);
    }
    if w_px < 1 || h_px < 1 {
        return Err(format!("image size {w_px}x{h_px} too small"));
    }
    Ok((w_px, h_px, scale, downscaled))
}

// the image and its effective DPI
pub(crate) fn render_page(
    doc: &PdfDocument,
    pg: u32,
    opts: &Opts,
) -> Result<(DynamicImage, f32, bool), PageError> {
    let page = doc
        .pages()
        .get((pg - 1) as PdfPageIndex)
        .map_err(|e| format!("could not load: {e:?}"))?;
    let (w, h) = (page.width().value, page.height().value);
    let (w_px, h_px, scale, downscaled) = match target_size(w, h, opts) {
        Ok((wp, hp, scale, downscaled)) => {
            if downscaled {
                eprintln!(
                    "Warning: page {pg}: downscaled to fit -max-pixels {}",
                    opts.max_pixels.unwrap()
                );
            }
            (wp, hp, scale, downscaled)
        }
        Err(e) => return Err(e.into()),
    };
    let config = PdfRenderConfig::new()
        .set_fixed_size(w_px, h_px)
        // pdfium-render defaults this on, which makes the buffer RGBA while format() still says BGRA
        .set_reverse_byte_order(false)
        .render_form_data(true)
        .render_annotations(true)
        .use_grayscale_rendering(opts.gray);
    // pdfium renders BGR into our buffer, compacted in place: one ~n*3 allocation.
    // Not pdfium's Gray format: it anti-aliases text differently.
    let (w, h) = (w_px as usize, h_px as usize);
    let stride = (w * 3).div_ceil(4) * 4;
    let mut buf = probe(stride * h)?;
    buf.resize(buf.capacity(), 0);
    {
        let mut bitmap = PdfBitmap::from_bytes(w_px, h_px, PdfBitmapFormat::BGR, &mut buf)
            .map_err(|e| format!("could not create bitmap: {e:?}"))?;
        page.render_into_bitmap_with_config(&mut bitmap, &config)
            .map_err(|e| format!("could not render: {e:?}"))?;
    }
    bgr_to_rgb_or_gray(&mut buf, w, h, stride, opts.gray);
    let out = buf;
    let (wu, hu) = (w_px as u32, h_px as u32);
    let img = if opts.gray {
        DynamicImage::ImageLuma8(image::GrayImage::from_raw(wu, hu, out).unwrap())
    } else {
        DynamicImage::ImageRgb8(image::RgbImage::from_raw(wu, hu, out).unwrap())
    };
    Ok((img, scale * 72.0, downscaled))
}

struct Counter<W>(W, u64);

impl<W: Write> Write for Counter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.0.write(buf)?;
        self.1 += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

// via <out>.part and rename, so a crash or full disk never leaves a truncated <out>.
// Returns bytes written and, for a file, the lock to hold until the page is recorded.
pub(crate) fn write_image(
    img: &DynamicImage,
    dpi: f32,
    out: Option<&str>,
    opts: &Opts,
) -> Result<(u64, Option<PartGuard>), Box<dyn std::error::Error>> {
    let Some(out) = out else {
        let mut w = BufWriter::new(Counter(std::io::stdout().lock(), 0));
        encode(img, dpi, &mut w, opts)?;
        return Ok((w.into_inner().map_err(|e| e.into_error())?.1, None));
    };
    let part = format!("{out}.part");
    *lock_part() = Some(part.clone());
    let res = (|| -> Result<(u64, Option<PartGuard>), Box<dyn std::error::Error>> {
        let mut w = BufWriter::new(Counter(File::create(&part)?, 0));
        encode(img, dpi, &mut w, opts)?;
        let n = w.into_inner().map_err(|e| e.into_error())?.1;
        let mut held = lock_part();
        std::fs::rename(&part, out)?;
        *held = None;
        Ok((n, Some(held)))
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&part);
        *lock_part() = None;
    }
    res
}

fn encode(
    img: &DynamicImage,
    dpi: f32,
    mut w: impl Write,
    opts: &Opts,
) -> Result<(), Box<dyn std::error::Error>> {
    if opts.png {
        let mut enc = png::Encoder::new(w, img.width(), img.height());
        enc.set_color(if img.color().has_color() {
            png::ColorType::Rgb
        } else {
            png::ColorType::Grayscale
        });
        enc.set_depth(png::BitDepth::Eight);
        // same mapping as the image crate's PngEncoder for -png-compress
        if opts.png_compress == 0 {
            enc.set_compression(png::Compression::NoCompression);
        } else {
            enc.set_deflate_compression(png::DeflateCompression::Level(opts.png_compress));
        }
        enc.set_filter(png::Filter::Adaptive);
        // pHYs like pdftoppm: tesseract sizes text from it and misreads without it
        let ppm = (dpi / 0.0254).round() as u32;
        enc.set_pixel_dims(Some(png::PixelDimensions {
            xppu: ppm,
            yppu: ppm,
            unit: png::Unit::Meter,
        }));
        let mut wr = enc.write_header()?;
        wr.write_image_data(img.as_bytes())?;
        // drop would write IEND but swallow its error
        wr.finish()?;
        return Ok(());
    }
    if let Some(j) = &opts.jpeg {
        let (Ok(wu), Ok(hu)) = (u16::try_from(img.width()), u16::try_from(img.height())) else {
            return Err(format!(
                "{}x{} exceeds JPEG's 65535 limit",
                img.width(),
                img.height()
            )
            .into());
        };
        // libjpeg clamps quality 0 to 1
        let mut enc = jpeg_encoder::Encoder::new(w, j.quality.max(1));
        // 4:2:0 at every quality, as libjpeg (pdftoppm) does
        enc.set_sampling_factor(jpeg_encoder::SamplingFactor::F_2_2);
        enc.set_progressive(j.progressive);
        enc.set_optimized_huffman_tables(j.optimize);
        enc.set_density(jpeg_encoder::PixelDensity::dpi(
            dpi.round().clamp(1.0, 65535.0) as u16,
        ));
        let color = if img.color().has_color() {
            jpeg_encoder::ColorType::Rgb
        } else {
            jpeg_encoder::ColorType::Luma
        };
        enc.encode(img.as_bytes(), wu, hu, color)?;
        return Ok(());
    }
    w.write_all(pnm_header(img.color().has_color(), img.width(), img.height()).as_bytes())?;
    w.write_all(img.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::args::parse_pages;

    fn opts(dpi: f32, scale_to: Option<u32>, max_pixels: Option<u64>) -> Opts {
        Opts {
            first: None,
            last: None,
            pages: None,
            dpi,
            scale_to,
            max_pages: None,
            max_pixels,
            max_memory: None,
            max_time: None,
            max_page_time: None,
            png: false,
            png_compress: 1,
            jpeg: None,
            gray: false,
            strict: false,
            opw: None,
            upw: None,
            pdfium_dir: None,
            pdf: PathBuf::new(),
            manifest: None,
            root: None,
            singlefile: false,
            jobs: 1,
            worker: None,
            elapsed: 0.0,
            after: None,
            crash_page: None,
        }
    }

    fn size(r: Result<(i32, i32, f32, bool), String>) -> Result<(i32, i32, bool), String> {
        r.map(|(w, h, _, d)| (w, h, d))
    }

    #[test]
    fn pages_list_is_cut_to_the_document_and_max_pages() {
        let ranges = parse_pages("3,7,10-40").unwrap();
        assert_eq!(select_pages(12, &ranges, None), vec![3, 7, 10, 11, 12]);
        assert_eq!(select_pages(12, &ranges, Some(3)), vec![3, 7, 10]);
        assert_eq!(select_pages(5, &ranges, None), vec![3]);
        assert_eq!(select_pages(2, &ranges, None), Vec::<u32>::new());
        assert_eq!(select_pages(0, &ranges, None), Vec::<u32>::new());
        assert_eq!(
            select_pages(3, &parse_pages("1-4294967295").unwrap(), None),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn page_range_clamps_like_pdftoppm() {
        assert_eq!(page_range(12, None, None, None), Ok((1, 12)));
        assert_eq!(page_range(12, Some(0), None, None), Ok((1, 12)));
        assert_eq!(page_range(12, Some(3), Some(100), None), Ok((3, 12)));
        assert_eq!(page_range(12, Some(3), None, Some(4)), Ok((3, 6)));
        assert_eq!(page_range(12, Some(3), Some(4), Some(10)), Ok((3, 4)));
        assert_eq!(page_range(12, Some(3), None, Some(u32::MAX)), Ok((3, 12)));
        assert_eq!(
            page_range(12, Some(u32::MAX), None, Some(1)),
            Err((u32::MAX, 12))
        );
        assert_eq!(page_range(12, Some(20), None, None), Err((20, 12)));
        assert_eq!(page_range(12, Some(5), Some(3), None), Err((5, 3)));
        assert_eq!(page_range(0, None, None, None), Err((1, 0)));
    }

    #[test]
    fn out_name_uses_page_number_and_page_count_width() {
        assert_eq!(out_name("p", 3, 12, "ppm", false), "p-03.ppm");
        assert_eq!(out_name("p", 101, 250, "jpg", false), "p-101.jpg");
        assert_eq!(out_name("p", 1, 9, "png", false), "p-1.png");
        assert_eq!(out_name("p", 7, 1000, "png", false), "p-0007.png");
        assert_eq!(out_name("p", 7, 1000, "png", true), "p.png");
    }

    #[test]
    fn bgr_converts_in_place_and_drops_padding() {
        // 2x2 BGR, stride 8: red, blue | gray, white; 2 padding bytes per row
        let px = [
            0, 0, 255, 255, 0, 0, 9, 9, 128, 128, 128, 255, 255, 255, 9, 9,
        ];
        let mut v = px.to_vec();
        bgr_to_rgb_or_gray(&mut v, 2, 2, 8, false);
        assert_eq!(v, [255, 0, 0, 0, 0, 255, 128, 128, 128, 255, 255, 255]);
        let mut v = px.to_vec();
        bgr_to_rgb_or_gray(&mut v, 2, 2, 8, true);
        assert_eq!(v, [76, 29, 128, 255]);
    }

    #[test]
    fn pnm_header_matches_pdftoppm() {
        assert_eq!(pnm_header(true, 100, 50), "P6\n100 50\n255\n");
        assert_eq!(pnm_header(false, 7, 9), "P5\n7 9\n255\n");
    }

    #[test]
    fn dpi_rounds_up() {
        // 612x792 pt letter: 1275x1650 exact at 150; A4 at 300 rounds up
        assert_eq!(
            size(target_size(612.0, 792.0, &opts(150.0, None, None))),
            Ok((1275, 1650, false))
        );
        assert_eq!(
            size(target_size(595.276, 841.89, &opts(300.0, None, None))),
            Ok((2481, 3508, false))
        );
        assert_eq!(
            size(target_size(612.0, 792.0, &opts(72.0, None, None))),
            Ok((612, 792, false))
        );
    }

    #[test]
    fn scale_to_fits_long_edge_and_ignores_dpi() {
        assert_eq!(
            size(target_size(612.0, 792.0, &opts(999.0, Some(4096), None))),
            Ok((3166, 4096, false))
        );
        assert_eq!(
            size(target_size(792.0, 612.0, &opts(72.0, Some(4096), None))),
            Ok((4096, 3166, false))
        );
        // enlarges, like pdftoppm
        assert_eq!(
            size(target_size(10.0, 10.0, &opts(72.0, Some(100), None))),
            Ok((100, 100, false))
        );
    }

    #[test]
    fn max_pixels_only_downscales_and_never_exceeds() {
        let (w, h, scale, down) =
            target_size(1000.0, 1000.0, &opts(300.0, None, Some(4_000_000))).unwrap();
        assert_eq!((w, h, down), (2000, 2000, true));
        assert!(
            (scale * 72.0 - 144.0).abs() < 0.01,
            "effective dpi {}",
            scale * 72.0
        );
        assert_eq!(
            size(target_size(
                100.0,
                100.0,
                &opts(72.0, None, Some(4_000_000))
            )),
            Ok((100, 100, false))
        );
        // rounding up would cross the cap; floors instead
        for (w, h, max) in [
            (333.0, 777.0, 100_000u64),
            (612.0, 792.0, 123_457),
            (3.0, 5.0, 8),
        ] {
            let (wp, hp, _, _) = target_size(w, h, &opts(150.0, None, Some(max))).unwrap();
            assert!(
                wp as u64 * hp as u64 <= max,
                "{w}x{h} max {max} -> {wp}x{hp}"
            );
        }
    }

    #[test]
    fn degenerate_pages_rejected() {
        for (w, h) in [
            (0.0, 100.0),
            (100.0, -1.0),
            (f32::NAN, 100.0),
            (f32::INFINITY, 100.0),
        ] {
            assert!(target_size(w, h, &opts(72.0, None, None)).is_err());
        }
        // ceil keeps any positive page at least 1x1
        assert_eq!(
            size(target_size(0.001, 0.001, &opts(1.0, None, None))),
            Ok((1, 1, false))
        );
    }
}
