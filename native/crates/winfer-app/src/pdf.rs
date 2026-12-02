//! PDF pages as images, rendered on the CPU by `hayro` (replaces pdf.js in the viewer).

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use std::sync::Arc;

/// Pages bigger than this (pixels per side) are scaled down.
const MAX_SIDE: f32 = 4096.0;
/// US Letter width in PDF points, used as the reference when sizing to a container.
const REFERENCE_WIDTH_PT: f32 = 612.0;
/// Fallback logical pixels per PDF point before the container width is measured (~1040 px wide).
const DEFAULT_LOGICAL_SCALE: f32 = 1.7;
/// Container width bucket size in logical pixels so resizing does not spam re-renders.
const WIDTH_BUCKET_PX: f32 = 64.0;
/// Bounds for the computed PDF raster scale (pixels per PDF point).
const MIN_RENDER_SCALE: f32 = 0.25;
const MAX_RENDER_SCALE: f32 = 8.0;

/// Buckets a measured container width in logical pixels (returning `None` if not yet laid out).
pub fn bucket_container_width(width: f32) -> Option<f32> {
    if !width.is_finite() || width <= 1.0 {
        return None;
    }
    let clamped = width.clamp(120.0, MAX_SIDE);
    Some((clamped / WIDTH_BUCKET_PX).ceil() * WIDTH_BUCKET_PX)
}

/// Computes the pixels-per-PDF-point scale for `zoom`, window `display_scale`, and optional
/// logical `container_width` (falling back to `1.7 * zoom * display_scale` until measured).
pub fn render_scale(zoom: f32, display_scale: f32, container_width: Option<f32>) -> f32 {
    let zoom = if zoom.is_finite() { zoom.clamp(0.25, 3.0) } else { 1.0 };
    let display_scale = if display_scale.is_finite() { display_scale.clamp(1.0, 4.0) } else { 1.0 };
    let logical_scale = match container_width.and_then(bucket_container_width) {
        Some(width) => (width / REFERENCE_WIDTH_PT).clamp(0.5, 4.0),
        None => DEFAULT_LOGICAL_SCALE,
    };
    (logical_scale * zoom * display_scale).clamp(MIN_RENDER_SCALE, MAX_RENDER_SCALE)
}

pub struct Page {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

pub fn page_count(bytes: &Arc<Vec<u8>>) -> Result<usize, String> {
    let pdf = Pdf::new(bytes.clone()).map_err(|e| format!("{e:?}"))?;
    Ok(pdf.pages().len())
}

/// Page `index` (0-based), `scale` pixels per PDF point.
pub fn render_page(bytes: &Arc<Vec<u8>>, index: usize, scale: f32) -> Result<Page, String> {
    let pdf = Pdf::new(bytes.clone()).map_err(|e| format!("{e:?}"))?;
    let pages = pdf.pages();
    let page = pages.get(index).ok_or_else(|| format!("no page {}", index + 1))?;
    let (w, h) = page.render_dimensions();
    let scale = scale.min(MAX_SIDE / w.max(h).max(1.0)).max(0.05);
    let pixmap = render(
        page,
        &RenderCache::new(),
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE },
    );
    let (width, height) = (pixmap.width() as u32, pixmap.height() as u32);
    let png = pixmap.into_png().map_err(|e| format!("{e:?}"))?;
    Ok(Page { png, width, height })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-page PDF with a line of text, xref offsets computed.
    fn sample() -> Vec<u8> {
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
        assert_eq!(page_count(&bytes).unwrap(), 1);
        let page = render_page(&bytes, 0, 2.0).unwrap();
        assert_eq!((page.width, page.height), (400, 200));
        assert!(page.png.starts_with(&[0x89, b'P', b'N', b'G']));
        assert!(render_page(&bytes, 1, 1.0).is_err());
        assert!(page_count(&Arc::new(b"not a pdf".to_vec())).is_err());
    }

    #[test]
    fn render_scale_accounts_for_retina_zoom_container_and_clamps() {
        // Fallback without measured container width: 1.7 * zoom * display_scale.
        let s1 = render_scale(1.0, 1.0, None);
        let s2 = render_scale(1.0, 2.0, None);
        assert!((s1 - 1.7).abs() < 1e-4);
        assert!((s2 - 3.4).abs() < 1e-4);

        // Zoom 1.0 vs 2.0 doubles the raster scale.
        let z1 = render_scale(1.0, 2.0, Some(612.0));
        let z2 = render_scale(2.0, 2.0, Some(612.0));
        assert!((z2 - z1 * 2.0).abs() < 1e-4);

        // Narrow vs wide container scales proportionally (bucketed to 64px).
        let narrow = render_scale(1.0, 2.0, Some(300.0));
        let wide = render_scale(1.0, 2.0, Some(1200.0));
        assert!(wide > narrow * 3.0);
        assert_eq!(bucket_container_width(600.0), bucket_container_width(620.0));
        assert_eq!(bucket_container_width(0.0), None);

        // Clamping at extremes.
        assert_eq!(render_scale(10.0, 4.0, Some(4000.0)), MAX_RENDER_SCALE);
        assert!(render_scale(0.01, 0.5, Some(50.0)) >= MIN_RENDER_SCALE);
    }
}
