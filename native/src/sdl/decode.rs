//! Artwork decoding for the SDL3 build, in place of the TV's SDL2_image: JPEG by zune-jpeg, PNG by the png crate,
//! both into RGBA bytes on the image worker threads (`ui/images.rs`). WebP stays with the TV's libwebp (`sdl::WebP`),
//! which the catalogue asks DR for whenever it loads, so JPEG is the fallback and PNG the menu logo.
//! Measured on an M1 Mac mini (M-series, release): a 384x216 DR tile in 0.17 ms (zune-jpeg) / 0.35 ms (libwebp) /
//! 0.84 ms (image-webp, not used); a 1920x1080 hero in 2.4 / 4.2 / 13 ms. docs/sdl3.md has the armv7 estimate.

/// Decoded pixels: width, height, RGBA rows without padding
pub type Rgba = (u32, u32, Vec<u8>);

/// The largest image accepted (DR's biggest artwork is 1920 wide; a bad header must not allocate gigabytes)
const MAX_SIDE: u32 = 8192;

pub fn decode_rgba(data: &[u8]) -> Result<Rgba, String> {
    if data.starts_with(&[0xFF, 0xD8]) {
        jpeg(data)
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(data)
    } else {
        Err(format!("not a JPEG or PNG ({} bytes)", data.len()))
    }
}

fn jpeg(data: &[u8]) -> Result<Rgba, String> {
    use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA).set_max_width(MAX_SIDE as usize).set_max_height(MAX_SIDE as usize);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), opts);
    let px = d.decode().map_err(|e| format!("JPEG: {e:?}"))?;
    let (w, h) = d.dimensions().ok_or("JPEG: no size")?;
    let (w, h) = (w as u32, h as u32);
    if px.len() != (w * h * 4) as usize {
        return Err(format!("JPEG: {} bytes for {w}x{h}", px.len()));
    }
    Ok((w, h, px))
}

fn png(data: &[u8]) -> Result<Rgba, String> {
    let mut d = png::Decoder::new(std::io::Cursor::new(data));
    d.set_transformations(png::Transformations::normalize_to_color8());
    let mut r = d.read_info().map_err(|e| format!("PNG: {e}"))?;
    let (w, h) = (r.info().width, r.info().height);
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
        return Err(format!("PNG: {w}x{h}"));
    }
    let mut buf = vec![0; r.output_buffer_size().ok_or("PNG: too big")?];
    let info = r.next_frame(&mut buf).map_err(|e| format!("PNG: {e}"))?;
    let src = &buf[..info.buffer_size()];
    let n = (w * h) as usize;
    let px = match info.color_type {
        png::ColorType::Rgba => src.to_vec(),
        png::ColorType::Rgb => src.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => src.as_chunks::<2>().0.iter().flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Grayscale => src.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return Err("PNG: palette not expanded".into()),
    };
    if px.len() != n * 4 {
        return Err(format!("PNG: {} bytes for {w}x{h}", px.len()));
    }
    Ok((w, h, px))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/sdl/fixtures").join(name)).unwrap()
    }

    /// ffmpeg's testsrc2 (synthetic, see fixtures): a colourful frame, so a decode that drops channels shows
    fn assert_picture(w: u32, h: u32, px: &[u8]) {
        assert_eq!(px.len(), (w * h * 4) as usize);
        assert!(px.as_chunks::<4>().0.iter().all(|p| p[3] == 255), "opaque");
        let colourful = px.as_chunks::<4>().0.iter().filter(|p| p[0].abs_diff(p[1]) > 40 || p[1].abs_diff(p[2]) > 40).count();
        assert!(colourful > (w * h / 10) as usize, "{colourful} colourful pixels");
    }

    #[test]
    fn jpeg_and_png_decode_to_rgba() {
        let (w, h, px) = decode_rgba(&fixture("tile.jpg")).unwrap();
        assert_eq!((w, h), (96, 54));
        assert_picture(w, h, &px);
        let (w, h, png_px) = decode_rgba(&fixture("tile.png")).unwrap();
        assert_eq!((w, h), (96, 54));
        assert_picture(w, h, &png_px);
        // The same frame either way, within JPEG's loss
        let diff: u64 = px.iter().zip(&png_px).map(|(a, b)| a.abs_diff(*b) as u64).sum();
        assert!(diff / (px.len() as u64) < 12, "mean difference {}", diff / px.len() as u64);
    }

    #[test]
    fn grey_and_alpha_pngs_become_rgba() {
        let (w, h, px) = decode_rgba(&fixture("gray.png")).unwrap();
        assert_eq!((w, h, px.len()), (40, 30, 40 * 30 * 4));
        assert!(px.as_chunks::<4>().0.iter().all(|p| p[0] == p[1] && p[1] == p[2] && p[3] == 255));
        let (w, h, px) = decode_rgba(&fixture("rgba.png")).unwrap();
        assert_eq!((w, h, px.len()), (40, 30, 40 * 30 * 4));
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        assert!(decode_rgba(b"").is_err());
        assert!(decode_rgba(b"RIFF\0\0\0\0WEBPVP8 ").is_err(), "WebP goes to libwebp, not here");
        let mut cut = fixture("tile.jpg");
        cut.truncate(200);
        let _ = decode_rgba(&cut);
        let mut cut = fixture("tile.png");
        cut.truncate(60);
        assert!(decode_rgba(&cut).is_err());
    }
}
