//! PDF pages as images, rendered on the CPU by `hayro` (replaces pdf.js in the viewer).

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use std::sync::Arc;

/// Pages bigger than this (pixels per side) are scaled down.
const MAX_SIDE: f32 = 4096.0;

/// The size of each page in PDF points, turned as it's shown.
pub fn page_sizes(bytes: &Arc<Vec<u8>>) -> Result<Vec<(f32, f32)>, String> {
    let pdf = Pdf::new(bytes.clone()).map_err(|e| format!("{e:?}"))?;
    let sizes: Vec<_> = pdf.pages().iter().map(|p| p.render_dimensions()).map(|(w, h)| (w.max(1.0), h.max(1.0))).collect();
    if sizes.is_empty() { Err("it has no pages".into()) } else { Ok(sizes) }
}

/// Page `index` (0-based) drawn `width` by `height` pixels big, in BGRA as GPUI takes it.
pub fn render_page(bytes: &Arc<Vec<u8>>, index: usize, (width, height): (u32, u32)) -> Result<image::RgbaImage, String> {
    let pdf = Pdf::new(bytes.clone()).map_err(|e| format!("{e:?}"))?;
    let pages = pdf.pages();
    let page = pages.get(index).ok_or_else(|| format!("no page {}", index + 1))?;
    let (w, h) = page.render_dimensions();
    let (width, height) = (width.max(1) as f32, height.max(1) as f32);
    let shrink = (MAX_SIDE / width.max(height)).min(1.0);
    // hayro cuts the pixels off to whole ones: the bit extra keeps rounding from losing one.
    let scale = |pixels: f32, points: f32| ((pixels * shrink).floor().max(1.0) + 0.05) / points.max(1.0);
    let pixmap = render(
        page,
        &RenderCache::new(),
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings { x_scale: scale(width, w), y_scale: scale(height, h), bg_color: WHITE },
    );
    let mut bgra = pixmap.data_as_u8_slice().to_vec();
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    image::RgbaImage::from_raw(pixmap.width() as u32, pixmap.height() as u32, bgra).ok_or_else(|| "no picture".to_string())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A one-page PDF with a line of text, xref offsets computed.
    pub fn sample() -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
            {
                let stream = "BT /F1 24 Tf 20 40 Td (Hello) Tj ET";
                format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len())
            },
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for o in offsets {
            out.extend(format!("{o:010} 00000 n \n").bytes());
        }
        out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).bytes());
        out
    }

    #[test]
    fn renders_a_page() {
        let bytes = Arc::new(sample());
        assert_eq!(page_sizes(&bytes).unwrap(), [(200.0, 100.0)]);
        let page = render_page(&bytes, 0, (400, 200)).unwrap();
        assert_eq!(page.dimensions(), (400, 200));
        assert_eq!(page.get_pixel(0, 0).0, [255; 4], "the page is white");
        assert!(page.pixels().any(|p| p.0[0] < 50), "with its text on it");
        assert!(render_page(&bytes, 1, (400, 200)).is_err());
        assert!(page_sizes(&Arc::new(b"not a pdf".to_vec())).is_err());
    }

    #[test]
    fn a_page_has_exactly_the_pixels_asked_for_up_to_a_limit() {
        let bytes = Arc::new(sample());
        for size in [(1, 1), (333, 167), (867, 433), (1001, 500)] {
            assert_eq!(render_page(&bytes, 0, size).unwrap().dimensions(), size);
        }
        assert_eq!(render_page(&bytes, 0, (8192, 4096)).unwrap().dimensions(), (4096, 2048));
    }
}
