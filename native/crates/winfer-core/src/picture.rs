//! Pictures of pages for other screens (a paired desktop, a phone), made smaller here. Chromium
//! could scale them itself (`Page.captureScreenshot` with a `clip`), but it does so by giving the
//! page another size and scale until the shot is taken: a page shown in a native view shows that
//! on screen, so it flickered at another scale for each picture.

use base64::Engine as _;
use std::io::Cursor;

/// `jpeg` at most `max_width` pixels wide, at `quality`; None when it is already, or nearly (a
/// picture that is made again takes up to 0.1 s), or can't be read.
pub fn fit(jpeg: &[u8], max_width: u32, quality: u8) -> Option<Vec<u8>> {
    let (width, height) = image::ImageReader::with_format(Cursor::new(jpeg), image::ImageFormat::Jpeg).into_dimensions().ok()?;
    let max_width = max_width.max(200);
    if width <= max_width + max_width / 4 {
        return None;
    }
    let rgb = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).ok()?.into_rgb8();
    let height = ((f64::from(height) * f64::from(max_width) / f64::from(width)).round() as u32).max(1);
    let small = image::imageops::thumbnail(&rgb, max_width, height);
    let mut out = Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(20, 95)).encode_image(&small).ok()?;
    Some(out.into_inner())
}

/// [`fit`] for a base64 JPEG, as Chromium gives them: `data` itself when it fits already.
pub fn fit_base64(data: String, max_width: u32, quality: u8) -> String {
    let engine = base64::engine::general_purpose::STANDARD;
    match engine.decode(&data).ok().and_then(|jpeg| fit(&jpeg, max_width, quality)) {
        Some(small) => engine.encode(small),
        None => data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(width, height, |x, y| image::Rgb([(x % 256) as u8, (y % 256) as u8, 128]));
        let mut out = Cursor::new(Vec::new());
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80).encode_image(&img).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_picture_wider_than_shown_gets_smaller_and_keeps_its_shape() {
        let small = fit(&jpeg(2400, 1600), 1200, 70).expect("made smaller");
        let (w, h) = image::load_from_memory(&small).unwrap().into_rgb8().dimensions();
        assert_eq!((w, h), (1200, 800));
    }

    #[test]
    fn one_that_fits_stays_as_it_is() {
        assert!(fit(&jpeg(1200, 800), 1200, 70).is_none());
        assert!(fit(&jpeg(1400, 900), 1200, 70).is_none(), "nearly fits");
        let data = base64::engine::general_purpose::STANDARD.encode(jpeg(800, 600));
        assert_eq!(fit_base64(data.clone(), 1600, 70), data);
        assert_eq!(fit_base64("not a picture".into(), 100, 70), "not a picture");
    }
}
