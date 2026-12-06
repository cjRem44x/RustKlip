//! Text and sticker overlays drawn on top of the processed frames.
//!
//! An [`Overlay`] is rasterised once into one or more RGBA images (several for
//! an animated GIF sticker), sized relative to the output frame. The same
//! raster is drawn in the preview and composited into exported frames, so both
//! always match. Overlays sit above all colour effects, so a LUT never tints
//! the text.

use anyhow::{Context, Result};
use gtk::{cairo, pango};
use image::RgbaImage;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A raster revision number that is never reused, so a cached raster can't be
/// mistaken for a different version of the same overlay (e.g. after undo).
pub fn next_rev() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static REV: AtomicU64 = AtomicU64::new(1);
    REV.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug)]
pub enum OverlayKind {
    /// Text or emoji, rendered with Pango.
    Text(String),
    /// Image sticker; more than one frame for an animated GIF.
    Image { path: PathBuf, frames: Arc<Vec<RgbaImage>> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// Pango font description without a size, e.g. "Sans Bold".
    pub font: String,
    /// Straight (non-premultiplied) RGBA, 0..=1.
    pub fill: [f64; 4],
    pub outline: [f64; 4],
    /// Outline thickness as a fraction of the font size (0 = none).
    pub outline_width: f64,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            font: "Sans Bold".into(),
            fill: [1.0, 1.0, 1.0, 1.0],
            outline: [0.0, 0.0, 0.0, 1.0],
            outline_width: 0.08,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Overlay {
    pub id: u64,
    /// Bumped whenever anything that affects the raster changes.
    pub rev: u64,
    pub kind: OverlayKind,
    pub style: TextStyle,
    /// Centre position as a fraction of the output frame (0..=1).
    pub x: f64,
    pub y: f64,
    /// Height as a fraction of the output frame height (text: font size).
    pub size: f64,
    /// 0..=1
    pub opacity: f64,
    /// First and last frame index (inclusive) the overlay is shown on.
    pub start: usize,
    pub end: Option<usize>,
}

impl Overlay {
    pub fn text(id: u64, text: &str) -> Self {
        Self {
            id, rev: next_rev(),
            kind: OverlayKind::Text(text.into()),
            style: TextStyle::default(),
            x: 0.5, y: 0.85, size: 0.12, opacity: 1.0,
            start: 0, end: None,
        }
    }

    pub fn emoji(id: u64, emoji: &str) -> Self {
        Self {
            style: TextStyle { outline_width: 0.0, ..TextStyle::default() },
            x: 0.5, y: 0.5, size: 0.22,
            ..Self::text(id, emoji)
        }
    }

    pub fn image(id: u64, path: PathBuf, frames: Vec<RgbaImage>) -> Self {
        Self {
            kind: OverlayKind::Image { path, frames: Arc::new(frames) },
            x: 0.5, y: 0.5, size: 0.3,
            ..Self::text(id, "")
        }
    }

    pub fn is_text(&self) -> bool {
        matches!(self.kind, OverlayKind::Text(_))
    }

    /// Short description for lists.
    pub fn label(&self) -> String {
        match &self.kind {
            OverlayKind::Text(t) => {
                let t: String = t.chars().take(18).collect();
                if t.chars().all(|c| !c.is_alphanumeric()) { format!("Sticker {t}") } else { format!("Text \"{t}\"") }
            }
            OverlayKind::Image { path, frames } => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if frames.len() > 1 { format!("Sticker {name} ({} frames)", frames.len()) } else { format!("Sticker {name}") }
            }
        }
    }

    pub fn visible_at(&self, idx: usize) -> bool {
        idx >= self.start && self.end.is_none_or(|e| idx <= e)
    }

    /// Render to RGBA frames for an output `out_h` pixels tall (opacity baked in).
    pub fn rasterize(&self, out_h: u32) -> Vec<RgbaImage> {
        let target_h = (self.size * out_h as f64).max(4.0);
        let mut frames = match &self.kind {
            OverlayKind::Text(text) => render_text(text, &self.style, target_h)
                .map(|img| vec![img])
                .unwrap_or_else(|e| {
                    eprintln!("text overlay failed: {e:?}");
                    Vec::new()
                }),
            OverlayKind::Image { frames, .. } => frames.iter().map(|f| {
                let scale = target_h / f.height().max(1) as f64;
                let w = ((f.width() as f64 * scale).round() as u32).max(1);
                let h = (target_h.round() as u32).max(1);
                image::imageops::resize(f, w, h, image::imageops::FilterType::Triangle)
            }).collect(),
        };
        if self.opacity < 1.0 {
            let k = self.opacity.clamp(0.0, 1.0);
            for f in &mut frames {
                for px in f.pixels_mut() {
                    px[3] = (px[3] as f64 * k).round() as u8;
                }
            }
        }
        frames
    }

    /// Top-left position in output pixels for a raster of `w`×`h`.
    pub fn place(&self, w: u32, h: u32, out_w: u32, out_h: u32) -> (i64, i64) {
        (
            (self.x * out_w as f64 - w as f64 / 2.0).round() as i64,
            (self.y * out_h as f64 - h as f64 / 2.0).round() as i64,
        )
    }

    /// Rasterise and position for export.
    pub fn to_raster(&self, out_w: u32, out_h: u32) -> Raster {
        let frames = self.rasterize(out_h);
        let (x, y) = frames.first()
            .map(|f| self.place(f.width(), f.height(), out_w, out_h))
            .unwrap_or((0, 0));
        Raster { frames, x, y, start: self.start, end: self.end }
    }
}

/// A positioned, rasterised overlay ready to composite (Send, for export threads).
pub struct Raster {
    pub frames: Vec<RgbaImage>,
    pub x: i64,
    pub y: i64,
    pub start: usize,
    pub end: Option<usize>,
}

impl Raster {
    /// The image to show on frame `idx`, if any. Animated stickers start
    /// playing from the overlay's first frame and loop.
    pub fn frame_at(&self, idx: usize) -> Option<&RgbaImage> {
        if self.frames.is_empty() || idx < self.start || self.end.is_some_and(|e| idx > e) {
            return None;
        }
        self.frames.get((idx - self.start) % self.frames.len())
    }

    pub fn composite(&self, img: &mut RgbaImage, idx: usize) {
        if let Some(f) = self.frame_at(idx) {
            image::imageops::overlay(img, f, self.x, self.y);
        }
    }
}

/// Animated-sticker frame for overlay frame `idx` (same rule as [`Raster::frame_at`]).
pub fn sticker_frame(start: usize, n_frames: usize, idx: usize) -> usize {
    if n_frames == 0 { 0 } else { idx.saturating_sub(start) % n_frames }
}

/// Load an image sticker. Animated GIFs keep all frames.
pub fn load_sticker(path: &Path) -> Result<Vec<RgbaImage>> {
    use image::AnimationDecoder;
    let is_gif = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gif"));
    if is_gif {
        let file = std::io::BufReader::new(std::fs::File::open(path)?);
        let frames = image::codecs::gif::GifDecoder::new(file)?
            .into_frames()
            .collect_frames()
            .context("decoding GIF frames")?;
        let frames: Vec<RgbaImage> = frames.into_iter().map(|f| f.into_buffer()).collect();
        anyhow::ensure!(!frames.is_empty(), "GIF has no frames");
        return Ok(frames);
    }
    Ok(vec![image::open(path).with_context(|| format!("opening {}", path.display()))?.into_rgba8()])
}

/// Render `text` with Pango at a font size of `px` pixels.
pub fn render_text(text: &str, style: &TextStyle, px: f64) -> Result<RgbaImage> {
    let text = if text.is_empty() { " " } else { text };
    let mut desc = pango::FontDescription::from_string(&style.font);
    desc.set_absolute_size(px * pango::SCALE as f64);

    let make_layout = |cr: &cairo::Context| {
        let layout = pangocairo::functions::create_layout(cr);
        layout.set_font_description(Some(&desc));
        layout.set_alignment(pango::Alignment::Center);
        layout.set_text(text);
        layout
    };

    // Measure.
    let probe = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1)?;
    let (_, logical) = make_layout(&cairo::Context::new(&probe)?).pixel_extents();
    let stroke = (style.outline_width * px).max(0.0);
    let pad = stroke.ceil() as i32 + 2;
    let (w, h) = (logical.width().max(1) + 2 * pad, logical.height().max(1) + 2 * pad);

    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h)?;
    {
        let cr = cairo::Context::new(&surface)?;
        let layout = make_layout(&cr);
        let origin = ((pad - logical.x()) as f64, (pad - logical.y()) as f64);
        if stroke > 0.0 {
            cr.move_to(origin.0, origin.1);
            pangocairo::functions::layout_path(&cr, &layout);
            let [r, g, b, a] = style.outline;
            cr.set_source_rgba(r, g, b, a);
            // The stroke is centred on the glyph edge; double it so `stroke` shows outside.
            cr.set_line_width(stroke * 2.0);
            cr.set_line_join(cairo::LineJoin::Round);
            cr.stroke()?;
        }
        cr.move_to(origin.0, origin.1);
        let [r, g, b, a] = style.fill;
        cr.set_source_rgba(r, g, b, a);
        pangocairo::functions::show_layout(&cr, &layout);
    }
    surface.flush();
    let stride = surface.stride() as usize;
    let data = surface.data().context("reading text surface")?;
    Ok(argb32_to_rgba(&data, w as u32, h as u32, stride))
}

/// Cairo ARGB32 (premultiplied, native-endian) → straight RGBA8.
fn argb32_to_rgba(data: &[u8], w: u32, h: u32, stride: usize) -> RgbaImage {
    let mut out = RgbaImage::new(w, h);
    for y in 0..h as usize {
        for x in 0..w as usize {
            let i = y * stride + x * 4;
            let px = u32::from_ne_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
            let a = (px >> 24) & 0xff;
            let unpremul = |c: u32| (c * 255 + a / 2).checked_div(a).map_or(0, |v| v.min(255) as u8);
            out.put_pixel(x as u32, y as u32, image::Rgba([
                unpremul((px >> 16) & 0xff),
                unpremul((px >> 8) & 0xff),
                unpremul(px & 0xff),
                a as u8,
            ]));
        }
    }
    out
}

/// Straight RGBA8 → cairo ARGB32 surface, for drawing rasters in the preview.
pub fn rgba_to_surface(img: &RgbaImage) -> Option<cairo::ImageSurface> {
    let (w, h) = img.dimensions();
    let stride = cairo::Format::ARgb32.stride_for_width(w).ok()? as usize;
    let mut data = vec![0u8; stride * h as usize];
    for (x, y, p) in img.enumerate_pixels() {
        let [r, g, b, a] = p.0.map(|c| c as u32);
        let pm = |c: u32| (c * a + 127) / 255;
        let px = (a << 24) | (pm(r) << 16) | (pm(g) << 8) | pm(b);
        let i = y as usize * stride + x as usize * 4;
        data[i..i + 4].copy_from_slice(&px.to_ne_bytes());
    }
    cairo::ImageSurface::create_for_data(data, cairo::Format::ARgb32, w as i32, h as i32, stride as i32).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_renders_with_fill_and_outline() {
        let style = TextStyle::default();
        let img = render_text("Hi", &style, 40.0).unwrap();
        assert!(img.width() > 20 && img.height() > 30);
        let white = img.pixels().filter(|p| p[0] > 240 && p[1] > 240 && p[2] > 240 && p[3] > 240).count();
        let black = img.pixels().filter(|p| p[0] < 20 && p[1] < 20 && p[2] < 20 && p[3] > 240).count();
        assert!(white > 20, "fill missing ({white})");
        assert!(black > 20, "outline missing ({black})");
        // corners stay transparent
        assert_eq!(img.get_pixel(0, 0)[3], 0);
    }

    #[test]
    fn opacity_is_baked_in() {
        let mut o = Overlay::text(1, "X");
        o.style.outline_width = 0.0;
        o.opacity = 0.5;
        let frames = o.rasterize(200);
        let max_a = frames[0].pixels().map(|p| p[3]).max().unwrap();
        assert!((120..=135).contains(&max_a), "{max_a}");
    }

    #[test]
    fn image_sticker_scales_to_size() {
        let src = RgbaImage::from_pixel(40, 20, image::Rgba([255, 0, 0, 255]));
        let mut o = Overlay::image(1, "s.png".into(), vec![src]);
        o.size = 0.5;
        let r = o.to_raster(200, 100);
        assert_eq!(r.frames[0].dimensions(), (100, 50));
        assert_eq!((r.x, r.y), (50, 25)); // centred
    }

    #[test]
    fn raster_respects_frame_range_and_loops() {
        let frames = (0..3).map(|i| RgbaImage::from_pixel(2, 2, image::Rgba([i, 0, 0, 255]))).collect();
        let r = Raster { frames, x: 0, y: 0, start: 2, end: Some(6) };
        assert!(r.frame_at(1).is_none());
        assert_eq!(r.frame_at(2).unwrap().get_pixel(0, 0)[0], 0);
        assert_eq!(r.frame_at(5).unwrap().get_pixel(0, 0)[0], 0);
        assert_eq!(r.frame_at(6).unwrap().get_pixel(0, 0)[0], 1);
        assert!(r.frame_at(7).is_none());
        assert_eq!(sticker_frame(2, 3, 6), 1);
    }

    #[test]
    fn composite_blends_and_clips() {
        let mut img = RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 255, 255]));
        let r = Raster {
            frames: vec![RgbaImage::from_pixel(3, 3, image::Rgba([255, 0, 0, 255]))],
            x: -1, y: -1, start: 0, end: None,
        };
        r.composite(&mut img, 0);
        assert_eq!(img.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(1, 1).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(2, 2).0, [0, 0, 255, 255]);
    }

    #[test]
    fn surface_roundtrip() {
        let img = RgbaImage::from_pixel(3, 2, image::Rgba([200, 100, 50, 255]));
        let s = rgba_to_surface(&img).unwrap();
        assert_eq!((s.width(), s.height()), (3, 2));
    }

    #[test]
    fn loads_animated_gif_sticker() {
        use image::codecs::gif::GifEncoder;
        use image::{Delay, Frame};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gif");
        {
            let mut enc = GifEncoder::new(std::fs::File::create(&path).unwrap());
            for i in 0..3u8 {
                let f = RgbaImage::from_pixel(4, 4, image::Rgba([i * 80, 0, 0, 255]));
                enc.encode_frame(Frame::from_parts(f, 0, 0, Delay::from_numer_denom_ms(100, 1))).unwrap();
            }
        }
        assert_eq!(load_sticker(&path).unwrap().len(), 3);
    }
}
