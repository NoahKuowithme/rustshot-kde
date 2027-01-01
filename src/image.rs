//! RGBA image buffer, conversion from KWin's raw pipe format, cropping,
//! pixelation, and PNG encoding.

use crate::geometry::PixelRect;

#[derive(Debug, Clone)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    /// RGBA8, row-major, no padding. len == width * height * 4.
    pub rgba: Vec<u8>,
}

#[derive(Debug)]
pub enum ImageError {
    UnsupportedFormat(u32),
    ShortBuffer { expected: usize, got: usize },
    BadDimensions,
    Png(String),
}

impl std::fmt::Display for ImageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImageError::UnsupportedFormat(code) => {
                write!(f, "KWin 回傳了不支援的像素格式代碼 {code}")
            }
            ImageError::ShortBuffer { expected, got } => {
                write!(
                    f,
                    "擷取資料不完整：預期 {expected} bytes，實際收到 {got} bytes"
                )
            }
            ImageError::BadDimensions => write!(f, "擷取到的影像尺寸異常（寬或高為 0）"),
            ImageError::Png(msg) => write!(f, "PNG 編碼失敗：{msg}"),
        }
    }
}

impl std::error::Error for ImageError {}

/// QImage::Format values KWin can report in the ScreenShot2 results dict.
/// Byte order notes are for little-endian machines (x86_64 / aarch64 LE).
pub mod qimage_format {
    pub const RGB32: u32 = 4; // value 0xFFRRGGBB -> memory B,G,R,X
    pub const ARGB32: u32 = 5; // value 0xAARRGGBB -> memory B,G,R,A
    pub const ARGB32_PREMULTIPLIED: u32 = 6; // memory B,G,R,A, premultiplied
    pub const RGBX8888: u32 = 24; // memory R,G,B,X
    pub const RGBA8888: u32 = 25; // memory R,G,B,A
    pub const RGBA8888_PREMULTIPLIED: u32 = 26; // memory R,G,B,A, premultiplied
}

fn unpremultiply(c: u8, a: u8) -> u8 {
    if a == 0 || a == 255 {
        c
    } else {
        ((c as u32 * 255) / a as u32).min(255) as u8
    }
}

impl Image {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            rgba: vec![0; width as usize * height as usize * 4],
        }
    }

    /// Convert the raw bytes KWin writes to the pipe. `stride` is bytes per
    /// row and may include padding beyond width*4.
    // Kept for tests/perf probe; production capture uses the owned path.
    #[allow(dead_code)]
    pub fn from_kwin_raw(
        bytes: &[u8],
        width: u32,
        height: u32,
        stride: u32,
        format: u32,
    ) -> Result<Image, ImageError> {
        Self::from_kwin_raw_owned(bytes.to_vec(), width, height, stride, format)
    }

    /// Owned variant: converts in place in the capture buffer instead
    /// of allocating a second full frame (zero-filled, then written)
    /// while the raw bytes are still alive. At 2560x1440 that was a
    /// second ~14.7 MB allocation and ~3x the memory traffic on the
    /// PrintScreen startup path; peak RSS drops by one frame.
    pub fn from_kwin_raw_owned(
        mut buf: Vec<u8>,
        width: u32,
        height: u32,
        stride: u32,
        format: u32,
    ) -> Result<Image, ImageError> {
        if width == 0 || height == 0 {
            return Err(ImageError::BadDimensions);
        }
        if !matches!(
            format,
            qimage_format::RGB32
                | qimage_format::ARGB32
                | qimage_format::ARGB32_PREMULTIPLIED
                | qimage_format::RGBX8888
                | qimage_format::RGBA8888
                | qimage_format::RGBA8888_PREMULTIPLIED
        ) {
            return Err(ImageError::UnsupportedFormat(format));
        }
        let row_bytes = width as usize * 4;
        if (stride as usize) < row_bytes {
            return Err(ImageError::BadDimensions);
        }
        let stride = stride as usize;
        let expected = stride * (height as usize - 1) + row_bytes;
        if buf.len() < expected {
            return Err(ImageError::ShortBuffer {
                expected,
                got: buf.len(),
            });
        }
        // Compact padded rows in place (destination always behind
        // source, so copy_within is safe row by row).
        if stride > row_bytes {
            for y in 1..height as usize {
                buf.copy_within(y * stride..y * stride + row_bytes, y * row_bytes);
            }
        }
        buf.truncate(row_bytes * height as usize);
        // Format dispatch hoisted out of the pixel loop; opaque
        // premultiplied (the normal KWin frame) takes the plain
        // R/B swap path.
        match format {
            qimage_format::RGBA8888 => {}
            qimage_format::RGBX8888 => {
                for px in buf.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
            qimage_format::RGB32 => {
                for px in buf.as_chunks_mut::<4>().0 {
                    px.swap(0, 2);
                    px[3] = 255;
                }
            }
            qimage_format::ARGB32 => {
                for px in buf.as_chunks_mut::<4>().0 {
                    px.swap(0, 2);
                }
            }
            qimage_format::ARGB32_PREMULTIPLIED => {
                for px in buf.as_chunks_mut::<4>().0 {
                    if px[3] == 255 {
                        px.swap(0, 2);
                    } else {
                        let (b, g, r, a) = (px[0], px[1], px[2], px[3]);
                        px[0] = unpremultiply(r, a);
                        px[1] = unpremultiply(g, a);
                        px[2] = unpremultiply(b, a);
                    }
                }
            }
            qimage_format::RGBA8888_PREMULTIPLIED => {
                for px in buf.as_chunks_mut::<4>().0 {
                    if px[3] != 255 {
                        let a = px[3];
                        px[0] = unpremultiply(px[0], a);
                        px[1] = unpremultiply(px[1], a);
                        px[2] = unpremultiply(px[2], a);
                    }
                }
            }
            _ => unreachable!("format validated above"),
        }
        Ok(Image {
            width,
            height,
            rgba: buf,
        })
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0, 0, 0, 0];
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        match self.rgba.get(i..i + 4) {
            Some(px) => [px[0], px[1], px[2], px[3]],
            None => [0, 0, 0, 0],
        }
    }

    pub fn set_pixel(&mut self, x: i32, y: i32, color: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        self.rgba[i..i + 4].copy_from_slice(&color);
    }

    /// Alpha-blend `color` over the existing pixel (source-over).
    pub fn blend_pixel(&mut self, x: i32, y: i32, color: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        let a = color[3] as u32;
        for c in 0..3 {
            self.rgba[i + c] =
                ((color[c] as u32 * a + self.rgba[i + c] as u32 * (255 - a)) / 255) as u8;
        }
        self.rgba[i + 3] = 255;
    }

    pub fn crop(&self, rect: PixelRect) -> Option<Image> {
        let r = rect.clamped_to_image(self.width, self.height)?;
        let mut out = Image::new(r.w, r.h);
        let row = r.w as usize * 4;
        for y in 0..r.h as usize {
            let src = ((r.y as usize + y) * self.width as usize + r.x as usize) * 4;
            out.rgba[y * row..(y + 1) * row].copy_from_slice(&self.rgba[src..src + row]);
        }
        Some(out)
    }

    /// Replace each `block`x`block` cell inside `rect` with its average
    /// color. Used for the mosaic/blur annotation tool.
    pub fn pixelate(&mut self, rect: PixelRect, block: u32) {
        let Some(r) = rect.clamped_to_image(self.width, self.height) else {
            return;
        };
        let block = block.max(2);
        let mut by = r.y;
        while by < r.y + r.h as i32 {
            let mut bx = r.x;
            while bx < r.x + r.w as i32 {
                let x_end = (bx + block as i32).min(r.x + r.w as i32);
                let y_end = (by + block as i32).min(r.y + r.h as i32);
                let (mut sr, mut sg, mut sb, mut n) = (0u64, 0u64, 0u64, 0u64);
                for y in by..y_end {
                    for x in bx..x_end {
                        let p = self.pixel(x as u32, y as u32);
                        sr += p[0] as u64;
                        sg += p[1] as u64;
                        sb += p[2] as u64;
                        n += 1;
                    }
                }
                if let (Some(r), Some(g), Some(b)) =
                    (sr.checked_div(n), sg.checked_div(n), sb.checked_div(n))
                {
                    let avg = [r as u8, g as u8, b as u8, 255];
                    for y in by..y_end {
                        for x in bx..x_end {
                            self.set_pixel(x, y, avg);
                        }
                    }
                }
                bx += block as i32;
            }
            by += block as i32;
        }
    }

    /// Downscale to fit `max_w`x`max_h` (aspect preserved, never upscale)
    /// with nearest-neighbor sampling. For the post-save preview card
    /// thumbnail; quality is secondary to not allocating a second
    /// full-size texture.
    pub fn thumbnail(&self, max_w: u32, max_h: u32) -> Image {
        if self.width == 0 || self.height == 0 || max_w == 0 || max_h == 0 {
            return Image::new(1, 1);
        }
        let scale = (max_w as f32 / self.width as f32)
            .min(max_h as f32 / self.height as f32)
            .min(1.0);
        let w = ((self.width as f32 * scale).round() as u32).clamp(1, max_w);
        let h = ((self.height as f32 * scale).round() as u32).clamp(1, max_h);
        let mut out = Image::new(w, h);
        for y in 0..h {
            let sy = (y as u64 * self.height as u64 / h as u64) as u32;
            for x in 0..w {
                let sx = (x as u64 * self.width as u64 / w as u64) as u32;
                let p = self.pixel(sx.min(self.width - 1), sy.min(self.height - 1));
                out.set_pixel(x as i32, y as i32, p);
            }
        }
        out
    }

    fn png_encoder<'a>(
        out: &'a mut Vec<u8>,
        width: u32,
        height: u32,
    ) -> png::Encoder<'a, &'a mut Vec<u8>> {
        let mut encoder = png::Encoder::new(out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        // Level(1), not the png crate default (Balanced = flate2
        // level 6): copy/save encode on the overlay UI thread, and
        // level 6 froze it for seconds on a noisy 1440p frame
        // (measured ~2.8-4.3 s vs ~0.14 s at level 1, file ~20%
        // larger; see perf_probe). Screenshot latency wins.
        // Filter stays Adaptive: fixed Paeth was ~2x faster on a
        // smooth UI frame but slower and larger on a noisy/photo
        // frame (perf_probe, 0.3.12 audit).
        encoder.set_deflate_compression(png::DeflateCompression::Level(1));
        encoder
    }

    pub fn encode_png(&self) -> Result<Vec<u8>, ImageError> {
        if self.width == 0
            || self.height == 0
            || self.rgba.len() != self.width as usize * self.height as usize * 4
        {
            return Err(ImageError::BadDimensions);
        }
        let mut out = Vec::with_capacity(1 << 20);
        {
            let mut writer = Self::png_encoder(&mut out, self.width, self.height)
                .write_header()
                .map_err(|e| ImageError::Png(e.to_string()))?;
            writer
                .write_image_data(&self.rgba)
                .map_err(|e| ImageError::Png(e.to_string()))?;
        }
        Ok(out)
    }

    /// Encode a sub-rectangle by feeding its rows straight to the
    /// encoder: no cropped copy of the selection (up to a full
    /// frame, ~14.7 MB at 1440p) when there are no annotations to
    /// rasterize into it.
    pub fn encode_png_region(&self, rect: PixelRect) -> Result<Vec<u8>, ImageError> {
        use std::io::Write as _;
        let r = rect
            .clamped_to_image(self.width, self.height)
            .ok_or(ImageError::BadDimensions)?;
        if self.rgba.len() != self.width as usize * self.height as usize * 4 {
            return Err(ImageError::BadDimensions);
        }
        let mut out = Vec::with_capacity(1 << 20);
        {
            let mut writer = Self::png_encoder(&mut out, r.w, r.h)
                .write_header()
                .map_err(|e| ImageError::Png(e.to_string()))?;
            let mut stream = writer
                .stream_writer_with_size(1 << 16)
                .map_err(|e| ImageError::Png(e.to_string()))?;
            let row = r.w as usize * 4;
            for y in 0..r.h as usize {
                let src = ((r.y as usize + y) * self.width as usize + r.x as usize) * 4;
                stream
                    .write_all(&self.rgba[src..src + row])
                    .map_err(|e| ImageError::Png(e.to_string()))?;
            }
            stream
                .finish()
                .map_err(|e| ImageError::Png(e.to_string()))?;
        }
        Ok(out)
    }

    /// Thumbnail of a sub-rectangle without materializing the crop
    /// (preview card after saving an unannotated selection).
    pub fn thumbnail_region(&self, rect: PixelRect, max_w: u32, max_h: u32) -> Image {
        let Some(r) = rect.clamped_to_image(self.width, self.height) else {
            return Image::new(1, 1);
        };
        if max_w == 0 || max_h == 0 {
            return Image::new(1, 1);
        }
        let scale = (max_w as f32 / r.w as f32)
            .min(max_h as f32 / r.h as f32)
            .min(1.0);
        let w = ((r.w as f32 * scale).round() as u32).clamp(1, max_w);
        let h = ((r.h as f32 * scale).round() as u32).clamp(1, max_h);
        let mut out = Image::new(w, h);
        for y in 0..h {
            let sy = r.y as u32 + (y as u64 * r.h as u64 / h as u64) as u32;
            for x in 0..w {
                let sx = r.x as u32 + (x as u64 * r.w as u64 / w as u64) as u32;
                let p = self.pixel(
                    sx.min(self.width - 1),
                    sy.min(self.height - 1),
                );
                out.set_pixel(x as i32, y as i32, p);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argb32_premultiplied_bgra_order_and_unpremultiply() {
        // One pixel: premultiplied B=64,G=32,R=128,A=128 -> R~255,G~63,B~127
        let bytes = [64u8, 32, 128, 128];
        let img =
            Image::from_kwin_raw(&bytes, 1, 1, 4, qimage_format::ARGB32_PREMULTIPLIED).unwrap();
        let p = img.pixel(0, 0);
        assert_eq!(p[3], 128);
        assert!(p[0] >= 254);
        assert!((60..=66).contains(&p[1]));
        assert!((124..=130).contains(&p[2]));
    }

    #[test]
    fn rgbx8888_order() {
        let bytes = [10u8, 20, 30, 99];
        let img = Image::from_kwin_raw(&bytes, 1, 1, 4, qimage_format::RGBX8888).unwrap();
        assert_eq!(img.pixel(0, 0), [10, 20, 30, 255]);
    }

    #[test]
    fn stride_padding_is_skipped() {
        // 2x2, stride 12 (4 bytes padding per row), RGB32 memory B,G,R,X.
        let mut bytes = vec![0u8; 12 * 2];
        bytes[0..4].copy_from_slice(&[0, 0, 255, 0]); // (0,0) red
        bytes[12..16].copy_from_slice(&[255, 0, 0, 0]); // (0,1) blue
        let img = Image::from_kwin_raw(&bytes, 2, 2, 12, qimage_format::RGB32).unwrap();
        assert_eq!(img.pixel(0, 0), [255, 0, 0, 255]);
        assert_eq!(img.pixel(0, 1), [0, 0, 255, 255]);
    }

    #[test]
    fn short_buffer_and_bad_format_are_errors() {
        assert!(matches!(
            Image::from_kwin_raw(&[0u8; 4], 10, 10, 40, qimage_format::ARGB32),
            Err(ImageError::ShortBuffer { .. })
        ));
        assert!(matches!(
            Image::from_kwin_raw(&[0u8; 4], 1, 1, 4, 999),
            Err(ImageError::UnsupportedFormat(999))
        ));
    }

    #[test]
    fn crop_and_pixelate() {
        let mut img = Image::new(8, 8);
        for y in 0..8 {
            for x in 0..8 {
                img.set_pixel(x, y, [(x * 30) as u8, (y * 30) as u8, 0, 255]);
            }
        }
        let cropped = img
            .crop(PixelRect {
                x: 2,
                y: 2,
                w: 4,
                h: 4,
            })
            .unwrap();
        assert_eq!((cropped.width, cropped.height), (4, 4));
        assert_eq!(cropped.pixel(0, 0), [60, 60, 0, 255]);

        img.pixelate(
            PixelRect {
                x: 0,
                y: 0,
                w: 8,
                h: 8,
            },
            8,
        );
        let a = img.pixel(0, 0);
        let b = img.pixel(7, 7);
        assert_eq!(a, b, "whole-image pixelate must produce a flat color");
    }

    #[test]
    fn thumbnail_fits_bounds_and_never_upscales() {
        let mut img = Image::new(800, 400);
        img.set_pixel(0, 0, [255, 0, 0, 255]);
        let thumb = img.thumbnail(320, 180);
        assert_eq!((thumb.width, thumb.height), (320, 160));
        assert_eq!(thumb.pixel(0, 0), [255, 0, 0, 255]);

        let small = Image::new(50, 30).thumbnail(320, 180);
        assert_eq!((small.width, small.height), (50, 30));

        let tall = Image::new(200, 1000).thumbnail(320, 180);
        assert_eq!((tall.width, tall.height), (36, 180));
    }

    #[test]
    fn crop_edge_outside_and_tiny_selections() {
        let mut img = Image::new(10, 8);
        for y in 0..8 {
            for x in 0..10 {
                img.set_pixel(x, y, [(x * 20) as u8, (y * 20) as u8, 0, 255]);
            }
        }
        // Flush against the bottom-right edge (fractional-scaling
        // selections commonly land exactly on the boundary).
        let c = img
            .crop(PixelRect {
                x: 8,
                y: 6,
                w: 2,
                h: 2,
            })
            .unwrap();
        assert_eq!((c.width, c.height), (2, 2));
        assert_eq!(c.pixel(1, 1), [180, 140, 0, 255]);
        // Partially outside on every side: clamped, never panics.
        let c = img
            .crop(PixelRect {
                x: -5,
                y: -3,
                w: 20,
                h: 20,
            })
            .unwrap();
        assert_eq!((c.width, c.height), (10, 8));
        let c = img
            .crop(PixelRect {
                x: 9,
                y: 7,
                w: 50,
                h: 50,
            })
            .unwrap();
        assert_eq!((c.width, c.height), (1, 1));
        // 1px selection and fully-outside selection.
        let c = img
            .crop(PixelRect {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
            })
            .unwrap();
        assert_eq!((c.width, c.height), (1, 1));
        assert!(img
            .crop(PixelRect {
                x: 100,
                y: 100,
                w: 5,
                h: 5
            })
            .is_none());
        assert!(img
            .crop(PixelRect {
                x: -50,
                y: 0,
                w: 10,
                h: 5
            })
            .is_none());
        // Out-of-bounds pixel reads are transparent, not a panic.
        assert_eq!(img.pixel(999, 999), [0, 0, 0, 0]);
    }

    #[test]
    fn png_encoding_rejects_bad_buffer() {
        let mut img = Image::new(4, 4);
        img.rgba.truncate(10);
        assert!(matches!(img.encode_png(), Err(ImageError::BadDimensions)));
        assert!(matches!(
            Image::new(0, 4).encode_png(),
            Err(ImageError::BadDimensions)
        ));
    }

    #[test]
    fn png_encoding_has_signature() {
        let img = Image::new(4, 3);
        let png = img.encode_png().unwrap();
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
    }
    #[test]
    fn region_encode_and_thumbnail_match_crop() {
        let mut img = Image::new(10, 8);
        for y in 0..8u32 {
            for x in 0..10u32 {
                img.set_pixel(x as i32, y as i32, [(x * 25) as u8, (y * 30) as u8, 99, 255]);
            }
        }
        // Stream-writer chunking differs from write_image_data, so
        // compare decoded pixels, not PNG bytes.
        fn decode(png_bytes: &[u8]) -> (u32, u32, Vec<u8>) {
            let decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
            let mut reader = decoder.read_info().unwrap();
            let mut buf = vec![0; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut buf).unwrap();
            buf.truncate(info.buffer_size());
            (info.width, info.height, buf)
        }
        let rect = PixelRect { x: 2, y: 1, w: 5, h: 4 };
        let cropped = img.crop(rect).unwrap();
        assert_eq!(
            decode(&img.encode_png_region(rect).unwrap()),
            (5, 4, cropped.rgba.clone())
        );
        // Partially outside rect clamps the same way crop does.
        let outside = PixelRect { x: -3, y: -2, w: 8, h: 6 };
        assert_eq!(
            decode(&img.encode_png_region(outside).unwrap()),
            decode(&img.crop(outside).unwrap().encode_png().unwrap())
        );
        assert!(img.encode_png_region(PixelRect { x: 50, y: 0, w: 4, h: 4 }).is_err());
        let thumb = img.thumbnail_region(rect, 320, 180);
        assert_eq!((thumb.width, thumb.height), (5, 4));
        assert_eq!(thumb.rgba, cropped.rgba);
    }

    #[test]
    fn owned_conversion_compacts_stride_and_swizzles() {
        // 2x2 RGB32 with 4 bytes row padding: B,G,R,X per pixel.
        let raw = vec![
            10, 20, 30, 0, 40, 50, 60, 0, 0, 0, 0, 0, // row 0 + pad
            70, 80, 90, 0, 100, 110, 120, 0, 0, 0, 0, 0, // row 1 + pad
        ];
        let img = Image::from_kwin_raw_owned(raw, 2, 2, 12, qimage_format::RGB32).unwrap();
        assert_eq!(img.rgba.len(), 16);
        assert_eq!(img.pixel(0, 0), [30, 20, 10, 255]);
        assert_eq!(img.pixel(1, 1), [120, 110, 100, 255]);
        assert!(matches!(
            Image::from_kwin_raw_owned(vec![0; 4], 2, 2, 8, 999),
            Err(ImageError::UnsupportedFormat(999))
        ));
    }

    /// Perf probe (not a correctness test): synthetic 2560x1440
    /// screenshot-like frame (gradients + blocks + noise).
    /// cargo test --release perf_probe -- --ignored --nocapture
    #[test]
    #[ignore]
    fn perf_probe() {
        let (w, h) = (2560u32, 1440u32);
        let mut img = Image::new(w, h);
        let mut seed = 0x12345678u32;
        for y in 0..h {
            for x in 0..w {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = ((seed >> 24) & 0x1f) as u8;
                let block = if (x / 320 + y / 240) % 2 == 0 { 40 } else { 0 };
                let i = (y as usize * w as usize + x as usize) * 4;
                img.rgba[i] = ((x * 255 / w) as u8).wrapping_add(noise).wrapping_add(block);
                img.rgba[i + 1] = ((y * 255 / h) as u8).wrapping_add(noise);
                img.rgba[i + 2] = 128u8.wrapping_add(block);
                img.rgba[i + 3] = 255;
            }
        }
        // KWin raw conversion (ARGB32 premultiplied, opaque).
        let mut raw = vec![0u8; img.rgba.len()];
        for (d, s) in raw.as_chunks_mut::<4>().0.iter_mut().zip(img.rgba.as_chunks::<4>().0) {
            d[0] = s[2]; d[1] = s[1]; d[2] = s[0]; d[3] = 255;
        }
        for (name, fmt) in [("ARGB32_PREMULT", qimage_format::ARGB32_PREMULTIPLIED), ("RGB32", qimage_format::RGB32), ("RGBA8888", qimage_format::RGBA8888)] {
            let t = std::time::Instant::now();
            let mut acc = 0usize;
            for _ in 0..20 {
                let im = Image::from_kwin_raw(&raw, w, h, w * 4, fmt).unwrap();
                acc += im.rgba[12345] as usize;
            }
            println!("from_kwin_raw {name}: {:.2} ms/frame (acc {acc})", t.elapsed().as_secs_f64() * 1000.0 / 20.0);
        }
        let t = std::time::Instant::now();
        let mut size = 0;
        for _ in 0..5 {
            size = img.encode_png().unwrap().len();
        }
        println!("encode_png: {:.1} ms, {} bytes", t.elapsed().as_secs_f64() * 1000.0 / 5.0, size);
        for (name, comp) in [("Fast", png::Compression::Fast), ("Fastest", png::Compression::Fastest), ("Balanced", png::Compression::Balanced)] {
            let t = std::time::Instant::now();
            let mut sz = 0;
            for _ in 0..5 {
                let mut out = Vec::new();
                let mut enc = png::Encoder::new(&mut out, w, h);
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                enc.set_compression(comp);
                let mut wr = enc.write_header().unwrap();
                wr.write_image_data(&img.rgba).unwrap();
                drop(wr);
                sz = out.len();
            }
            println!("encode {name}: {:.1} ms, {} bytes", t.elapsed().as_secs_f64() * 1000.0 / 5.0, sz);
        }
        for lvl in [1u8, 2, 3] {
            let t = std::time::Instant::now(); let mut sz = 0;
            for _ in 0..3 {
                let mut out = Vec::new();
                let mut enc = png::Encoder::new(&mut out, w, h);
                enc.set_color(png::ColorType::Rgba); enc.set_depth(png::BitDepth::Eight);
                enc.set_deflate_compression(png::DeflateCompression::Level(lvl));
                let mut wr = enc.write_header().unwrap();
                wr.write_image_data(&img.rgba).unwrap(); drop(wr); sz = out.len();
            }
            println!("encode Level({lvl}): {:.1} ms, {} bytes", t.elapsed().as_secs_f64() * 1000.0 / 3.0, sz);
        }
        // Smooth (UI-like) variant: kill noise, keep gradients/blocks.
        let mut smooth = img.clone();
        for (i, px) in smooth.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = (i as u32) % w; let y = (i as u32) / w;
            px[0] = (x * 255 / w) as u8; px[1] = (y * 255 / h) as u8;
            px[2] = if (x / 320 + y / 240) % 2 == 0 { 168 } else { 128 }; px[3] = 255;
            if x % 97 < 2 || y % 61 < 2 { px[0] = 20; px[1] = 20; px[2] = 20; }
        }
        for (name, comp) in [("Fast", png::Compression::Fast), ("Balanced", png::Compression::Balanced)] {
            let t = std::time::Instant::now(); let mut sz = 0;
            for _ in 0..5 {
                let mut out = Vec::new();
                let mut enc = png::Encoder::new(&mut out, w, h);
                enc.set_color(png::ColorType::Rgba); enc.set_depth(png::BitDepth::Eight);
                enc.set_compression(comp);
                let mut wr = enc.write_header().unwrap();
                wr.write_image_data(&smooth.rgba).unwrap(); drop(wr); sz = out.len();
            }
            println!("smooth encode {name}: {:.1} ms, {} bytes", t.elapsed().as_secs_f64() * 1000.0 / 5.0, sz);
        }
        // Filter choice at deflate Level(1): Adaptive (current
        // default) tries every filter per row.
        for (label, frame) in [("noisy", &img), ("smooth", &smooth)] {
            for (name, filter) in [("Adaptive", png::Filter::Adaptive), ("Up", png::Filter::Up), ("Sub", png::Filter::Sub), ("Paeth", png::Filter::Paeth), ("NoFilter", png::Filter::NoFilter)] {
                let t = std::time::Instant::now(); let mut sz = 0;
                for _ in 0..5 {
                    let mut out = Vec::with_capacity(1 << 20);
                    let mut enc = png::Encoder::new(&mut out, w, h);
                    enc.set_color(png::ColorType::Rgba); enc.set_depth(png::BitDepth::Eight);
                    enc.set_deflate_compression(png::DeflateCompression::Level(1));
                    enc.set_filter(filter);
                    let mut wr = enc.write_header().unwrap();
                    wr.write_image_data(&frame.rgba).unwrap(); drop(wr); sz = out.len();
                }
                println!("{label} Level1+{name}: {:.1} ms, {} bytes", t.elapsed().as_secs_f64() * 1000.0 / 5.0, sz);
            }
        }
        // Crop half frame.
        let t = std::time::Instant::now();
        for _ in 0..50 {
            let _ = img.crop(PixelRect { x: 100, y: 100, w: 1280, h: 720 }).unwrap();
        }
        println!("crop 1280x720: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0 / 50.0);
    }

}