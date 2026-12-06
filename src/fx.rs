//! Non-destructive image effects applied to RGBA frames.
//!
//! Pipeline per frame (`CompiledFx::process`):
//!   1. crop                          (geometry, source pixel coordinates)
//!   2. pixelate                      (block average)
//!   3. RGB split                     (R sampled left, B sampled right)
//!   4. colour: 3×3 matrix, then per-channel 1D tables, then alpha
//!   5. vignette, grain
//!   6. rotate / flip                 (geometry)
//!
//! Colour work is folded at compile time into one fixed-point matrix
//! (LUT channel mix · hue rotation · saturation) and three 256-entry tables
//! (LUT tone curve → temperature → brightness → contrast → R/G/B offsets →
//! posterize), so the per-pixel cost stays a handful of integer ops.

use image::RgbaImage;

/// Colour-grading presets. The order here is the cycle order in the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lut {
    #[default]
    None,
    Blue,
    Cyanotype,
    TealOrange,
    Warm,
    Mono,
    Noir,
    Sepia,
    Vintage,
    Faded,
    BleachBypass,
    Vivid,
    GoldenHour,
    Arctic,
    Cyberpunk,
    Synthwave,
    Matrix,
    NightVision,
    Thermal,
    Infrared,
    Invert,
}

/// Rec.601 luma weights.
const L: [f32; 3] = [0.299, 0.587, 0.114];
const LUMA: [[f32; 3]; 3] = [L, L, L];
const ID: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

impl Lut {
    pub const ALL: [Lut; 21] = [
        Lut::None, Lut::Blue, Lut::Cyanotype, Lut::TealOrange, Lut::Warm, Lut::Mono,
        Lut::Noir, Lut::Sepia, Lut::Vintage, Lut::Faded, Lut::BleachBypass, Lut::Vivid,
        Lut::GoldenHour, Lut::Arctic, Lut::Cyberpunk, Lut::Synthwave, Lut::Matrix,
        Lut::NightVision, Lut::Thermal, Lut::Infrared, Lut::Invert,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Lut::None         => "None",
            Lut::Blue         => "Blue",
            Lut::Cyanotype    => "Cyanotype",
            Lut::TealOrange   => "Teal & Orange",
            Lut::Warm         => "Warm",
            Lut::Mono         => "Mono",
            Lut::Noir         => "Noir",
            Lut::Sepia        => "Sepia",
            Lut::Vintage      => "Vintage",
            Lut::Faded        => "Faded",
            Lut::BleachBypass => "Bleach Bypass",
            Lut::Vivid        => "Vivid",
            Lut::GoldenHour   => "Golden Hour",
            Lut::Arctic       => "Arctic",
            Lut::Cyberpunk    => "Cyberpunk",
            Lut::Synthwave    => "Synthwave",
            Lut::Matrix       => "Matrix",
            Lut::NightVision  => "Night Vision",
            Lut::Thermal      => "Thermal",
            Lut::Infrared     => "Infrared",
            Lut::Invert       => "Invert",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&l| l == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> Lut {
        Self::ALL.get(i).copied().unwrap_or(Lut::None)
    }

    pub fn next(self) -> Lut {
        Self::from_index((self.index() + 1) % Self::ALL.len())
    }

    pub fn prev(self) -> Lut {
        let n = Self::ALL.len();
        Self::from_index((self.index() + n - 1) % n)
    }

    /// Row-major colour matrix: out[c] = Σ m[c][j] · in[j].
    fn matrix(self) -> [[f32; 3]; 3] {
        match self {
            Lut::None | Lut::Invert => ID,
            // Cold cinematic blue: pull red down, bleed green/red into blue.
            Lut::Blue => [[0.78, 0.12, 0.00], [0.04, 0.88, 0.10], [0.06, 0.18, 1.00]],
            // Monochrome tinted deep blue (prussian blue print).
            Lut::Cyanotype => scale_rows(LUMA, [0.45, 0.78, 1.05]),
            Lut::TealOrange => [[1.10, -0.05, -0.05], [-0.02, 1.00, 0.02], [-0.10, 0.05, 1.05]],
            Lut::Warm => [[1.08, 0.04, 0.00], [0.02, 1.00, 0.00], [0.00, 0.02, 0.86]],
            Lut::Mono | Lut::Noir => LUMA,
            Lut::NightVision | Lut::Thermal | Lut::Synthwave => LUMA,
            Lut::Sepia => [[0.393, 0.769, 0.189], [0.349, 0.686, 0.168], [0.272, 0.534, 0.131]],
            Lut::Vintage => [[0.90, 0.10, 0.05], [0.05, 0.85, 0.05], [0.05, 0.10, 0.70]],
            Lut::Faded => saturation_matrix(0.70),
            Lut::BleachBypass => saturation_matrix(0.45),
            Lut::Vivid => saturation_matrix(1.45),
            Lut::GoldenHour => [[1.15, 0.05, 0.00], [0.05, 1.00, 0.00], [0.00, 0.00, 0.75]],
            Lut::Arctic => [[0.85, 0.05, 0.05], [0.05, 0.95, 0.10], [0.05, 0.10, 1.10]],
            Lut::Cyberpunk => [[1.00, -0.10, 0.30], [-0.10, 0.80, 0.10], [0.20, 0.00, 1.10]],
            Lut::Matrix => [[0.60, 0.20, 0.00], [0.10, 1.00, 0.10], [0.00, 0.20, 0.50]],
            // Aerochrome-style: foliage (green) goes red, reds go green-ish.
            Lut::Infrared => [[0.10, 0.90, 0.00], [0.70, 0.10, 0.20], [0.00, 0.20, 0.80]],
        }
    }

    /// Tone curve for channel `c` (0=R, 1=G, 2=B), input and output in 0..=1.
    /// For the luma-matrix presets every channel receives luma, so the curves
    /// act as a gradient map.
    fn curve(self, c: usize, v: f32) -> f32 {
        match (self, c) {
            (Lut::None | Lut::Mono | Lut::Sepia, _) => v,
            (Lut::Invert, _) => 1.0 - v,
            // Blue: crush red, gently darken green, lift blue shadows.
            (Lut::Blue, 0) => v.powf(1.18),
            (Lut::Blue, 1) => v.powf(1.06),
            (Lut::Blue, _) => 0.12 + 0.88 * v.powf(0.88),
            // Cyanotype: lift blacks into blue, keep highlights near white.
            (Lut::Cyanotype, 0) => 0.02 + 0.98 * v,
            (Lut::Cyanotype, 1) => 0.10 + 0.90 * v,
            (Lut::Cyanotype, _) => 0.22 + 0.78 * v.powf(0.85),
            // Teal & orange: teal shadows, orange highlights.
            (Lut::TealOrange, 0) => smoothstep(v).mul_add(0.35, v * 0.65),
            (Lut::TealOrange, 1) => v,
            (Lut::TealOrange, _) => 0.08 + 0.92 * v.powf(1.10),
            (Lut::Warm, 0) => 0.03 + 0.97 * v.powf(0.94),
            (Lut::Warm, 1) => v,
            (Lut::Warm, _) => v.powf(1.08),
            // Noir: crushed blacks, hard S-curve.
            (Lut::Noir, _) => smoothstep(smoothstep(((v - 0.06) / 0.88).clamp(0.0, 1.0))),
            // Vintage: lifted milky blacks, soft highlights, faded blue.
            (Lut::Vintage, 0) => 0.06 + 0.90 * v.powf(0.95),
            (Lut::Vintage, 1) => 0.05 + 0.88 * v,
            (Lut::Vintage, _) => 0.10 + 0.75 * v,
            (Lut::Faded, _) => 0.10 + 0.80 * v,
            (Lut::BleachBypass, _) => smoothstep(v).mul_add(0.7, v * 0.3),
            (Lut::Vivid, _) => smoothstep(v).mul_add(0.3, v * 0.7),
            (Lut::GoldenHour, 0) => 0.04 + 0.96 * v.powf(0.90),
            (Lut::GoldenHour, 1) => v.powf(0.97),
            (Lut::GoldenHour, _) => v.powf(1.15),
            (Lut::Arctic, 2) => 0.15 + 0.85 * v,
            (Lut::Arctic, _) => 0.08 + 0.92 * v,
            (Lut::Cyberpunk, 0) => smoothstep(v).mul_add(0.5, v * 0.5),
            (Lut::Cyberpunk, 1) => v.powf(1.10),
            (Lut::Cyberpunk, _) => 0.10 + 0.90 * v,
            (Lut::Matrix, 0) => v.powf(1.40),
            (Lut::Matrix, 1) => v.powf(0.80),
            (Lut::Matrix, _) => v.powf(1.50),
            (Lut::Infrared, _) => smoothstep(v).mul_add(0.3, v * 0.7),
            (Lut::NightVision, _) => gradient(c, v, &[
                (0.00, [0.00, 0.04, 0.00]),
                (0.45, [0.05, 0.45, 0.05]),
                (0.80, [0.40, 0.95, 0.30]),
                (1.00, [0.85, 1.00, 0.80]),
            ]),
            (Lut::Thermal, _) => gradient(c, v, &[
                (0.00, [0.00, 0.00, 0.00]),
                (0.20, [0.10, 0.00, 0.50]),
                (0.40, [0.65, 0.00, 0.60]),
                (0.60, [1.00, 0.30, 0.00]),
                (0.80, [1.00, 0.85, 0.05]),
                (1.00, [1.00, 1.00, 1.00]),
            ]),
            (Lut::Synthwave, _) => gradient(c, v, &[
                (0.00, [0.08, 0.00, 0.18]),
                (0.40, [0.55, 0.05, 0.55]),
                (0.75, [1.00, 0.35, 0.55]),
                (1.00, [1.00, 0.85, 0.45]),
            ]),
        }
    }
}

fn smoothstep(v: f32) -> f32 {
    v * v * (3.0 - 2.0 * v)
}

fn scale_rows(m: [[f32; 3]; 3], k: [f32; 3]) -> [[f32; 3]; 3] {
    let mut out = m;
    for (row, k) in out.iter_mut().zip(k) {
        for v in row.iter_mut() { *v *= k; }
    }
    out
}

/// Piecewise-linear gradient map: channel `c` of the colour at position `v`.
fn gradient(c: usize, v: f32, stops: &[(f32, [f32; 3])]) -> f32 {
    let v = v.clamp(0.0, 1.0);
    for w in stops.windows(2) {
        let ((p0, c0), (p1, c1)) = (w[0], w[1]);
        if v <= p1 {
            let t = if p1 > p0 { (v - p0) / (p1 - p0) } else { 0.0 };
            return c0[c] + (c1[c] - c0[c]) * t;
        }
    }
    stops.last().map_or(v, |s| s.1[c])
}

fn saturation_matrix(s: f32) -> [[f32; 3]; 3] {
    const W: [f32; 3] = [0.2126, 0.7152, 0.0722];
    let mut m = [[0.0; 3]; 3];
    for (c, row) in m.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = W[j] * (1.0 - s) + if c == j { s } else { 0.0 };
        }
    }
    m
}

fn hue_matrix(degrees: f32) -> [[f32; 3]; 3] {
    let (s, c) = degrees.to_radians().sin_cos();
    [
        [0.213 + 0.787 * c - 0.213 * s, 0.715 - 0.715 * c - 0.715 * s, 0.072 - 0.072 * c + 0.928 * s],
        [0.213 - 0.213 * c + 0.143 * s, 0.715 + 0.285 * c + 0.140 * s, 0.072 - 0.072 * c - 0.283 * s],
        [0.213 - 0.213 * c - 0.787 * s, 0.715 - 0.715 * c + 0.715 * s, 0.072 + 0.928 * c + 0.072 * s],
    ]
}

fn mat_mul(a: [[f32; 3]; 3], b: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let mut out = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            out[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

/// User-facing effect settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FxParams {
    // ── Colour grade ─────────────────────────────
    pub lut: Lut,
    /// LUT strength, 0..=100 %.
    pub intensity: f32,
    // ── Adjust ───────────────────────────────────
    /// -100..=100
    pub brightness: i32,
    /// -100..=100
    pub contrast: i32,
    /// 0..=200 %, 100 = unchanged.
    pub saturation: i32,
    /// Hue rotation, -180..=180 degrees.
    pub hue: i32,
    /// -100 (cool) ..= 100 (warm).
    pub temperature: i32,
    // ── Channels ─────────────────────────────────
    /// Per-channel offsets added after grading, -255..=255.
    pub r: i32,
    pub g: i32,
    pub b: i32,
    /// Alpha scale, 0..=100 %.
    pub alpha: i32,
    /// Horizontal RGB split in pixels (0 = off).
    pub split: u32,
    // ── Stylize ──────────────────────────────────
    /// Edge darkening, 0..=100.
    pub vignette: i32,
    /// Film grain, 0..=100.
    pub grain: i32,
    /// Levels per channel; 0 or 1 = off, otherwise 2..=32.
    pub posterize: u32,
    /// Block size in pixels; 0 or 1 = off.
    pub pixelate: u32,
    // ── Geometry (always applied; not affected by the FX bypass) ──
    /// Crop rectangle `[x, y, w, h]` in source pixels.
    pub crop: Option<[u32; 4]>,
    /// Clockwise rotation: 0, 90, 180 or 270.
    pub rotate: u32,
    pub flip_h: bool,
    pub flip_v: bool,
}

impl Default for FxParams {
    fn default() -> Self {
        Self {
            lut: Lut::None, intensity: 100.0,
            brightness: 0, contrast: 0, saturation: 100, hue: 0, temperature: 0,
            r: 0, g: 0, b: 0, alpha: 100, split: 0,
            vignette: 0, grain: 0, posterize: 0, pixelate: 0,
            crop: None, rotate: 0, flip_h: false, flip_v: false,
        }
    }
}

impl FxParams {
    pub fn is_identity(&self) -> bool {
        self.color_is_identity() && self.geometry_is_identity()
    }

    pub fn color_is_identity(&self) -> bool {
        let mut c = self.without_geometry();
        // A LUT at 0 % (or no LUT at any strength) contributes nothing.
        if c.lut == Lut::None || c.intensity <= 0.0 {
            c.lut = Lut::None;
            c.intensity = 100.0;
        }
        // Posterize/pixelate values of 0 and 1 both mean "off".
        if c.posterize < 2 { c.posterize = 0; }
        if c.pixelate < 2 { c.pixelate = 0; }
        c == FxParams::default()
    }

    pub fn geometry_is_identity(&self) -> bool {
        self.crop.is_none() && self.rotation() == 0 && !self.flip_h && !self.flip_v
    }

    /// Clockwise rotation normalised to 0, 90, 180 or 270.
    pub fn rotation(&self) -> u32 {
        self.rotate % 360
    }

    /// Same colour settings, no crop/rotate/flip.
    pub fn without_geometry(&self) -> FxParams {
        FxParams { crop: None, rotate: 0, flip_h: false, flip_v: false, ..*self }
    }

    /// Same crop/rotate/flip, all colour settings at defaults.
    pub fn geometry_only(&self) -> FxParams {
        FxParams {
            crop: self.crop, rotate: self.rotate, flip_h: self.flip_h, flip_v: self.flip_v,
            ..FxParams::default()
        }
    }

    /// Clamp a crop rectangle to a `w`×`h` image; `None` if it doesn't intersect.
    fn crop_rect(&self, w: u32, h: u32) -> Option<[u32; 4]> {
        let [x, y, cw, ch] = self.crop?;
        if x >= w || y >= h { return None; }
        Some([x, y, cw.min(w - x).max(1), ch.min(h - y).max(1)])
    }

    /// Output size for a `w`×`h` source frame.
    pub fn output_dims(&self, w: u32, h: u32) -> (u32, u32) {
        let (w, h) = match self.crop_rect(w, h) {
            Some([_, _, cw, ch]) => (cw, ch),
            None => (w, h),
        };
        if matches!(self.rotation(), 90 | 270) { (h, w) } else { (w, h) }
    }

    pub fn compile(&self) -> CompiledFx {
        let t = (self.intensity / 100.0).clamp(0.0, 1.0);
        let lut = self.lut;

        // LUT matrix blended toward identity, then hue, then saturation.
        let lm = lut.matrix();
        let mut blended = ID;
        for c in 0..3 {
            for j in 0..3 {
                blended[c][j] = ID[c][j] + (lm[c][j] - ID[c][j]) * t;
            }
        }
        let mut m = blended;
        if self.hue != 0 {
            m = mat_mul(hue_matrix(self.hue as f32), m);
        }
        if self.saturation != 100 {
            m = mat_mul(saturation_matrix(self.saturation.max(0) as f32 / 100.0), m);
        }
        let mut mat = [[0i32; 3]; 3];
        for c in 0..3 {
            for j in 0..3 {
                mat[c][j] = (m[c][j] * 1024.0).round() as i32;
            }
        }

        let temp = self.temperature.clamp(-100, 100) as f32 / 100.0;
        let temp_shift = [temp * 0.12, temp * 0.02, -temp * 0.12];
        let bright = self.brightness.clamp(-100, 100) as f32 / 100.0 * 0.5;
        let con = self.contrast.clamp(-100, 100) as f32 / 100.0;
        let con_factor = if con >= 0.0 { 1.0 + con * 2.0 } else { 1.0 + con };
        let offsets = [self.r, self.g, self.b];
        let levels = if self.posterize >= 2 { self.posterize.min(256) as f32 } else { 0.0 };

        let mut tables = [[0u8; 256]; 3];
        for (c, table) in tables.iter_mut().enumerate() {
            for (i, out) in table.iter_mut().enumerate() {
                let v = i as f32 / 255.0;
                let mut x = v + (lut.curve(c, v).clamp(0.0, 1.0) - v) * t;
                x += temp_shift[c];
                x += bright;
                x = (x - 0.5) * con_factor + 0.5;
                x += offsets[c] as f32 / 255.0;
                x = x.clamp(0.0, 1.0);
                if levels > 0.0 {
                    x = (x * (levels - 1.0)).round() / (levels - 1.0);
                }
                *out = (x * 255.0).round() as u8;
            }
        }

        let identity_matrix = mat == [[1024, 0, 0], [0, 1024, 0], [0, 0, 1024]];
        let identity_tables = tables.iter().all(|t| t.iter().enumerate().all(|(i, &v)| v as usize == i));
        CompiledFx {
            params: *self,
            mat,
            identity_matrix,
            identity_tables,
            tables,
            alpha: (self.alpha.clamp(0, 100) * 256 / 100) as u32,
        }
    }
}

pub struct CompiledFx {
    params: FxParams,
    mat: [[i32; 3]; 3],
    identity_matrix: bool,
    identity_tables: bool,
    tables: [[u8; 256]; 3],
    alpha: u32, // 0..=256
}

impl CompiledFx {
    /// Full pipeline including crop/rotate/flip. `seed` varies the grain per frame.
    pub fn process(&self, img: RgbaImage, seed: u64) -> RgbaImage {
        use image::imageops;
        let p = &self.params;
        let mut img = match p.crop_rect(img.width(), img.height()) {
            Some([x, y, w, h]) => imageops::crop_imm(&img, x, y, w, h).to_image(),
            None => img,
        };
        let (w, h) = img.dimensions();
        self.apply(&mut img, w as usize, h as usize, w as usize * 4, seed);
        img = match p.rotation() {
            90 => imageops::rotate90(&img),
            180 => imageops::rotate180(&img),
            270 => imageops::rotate270(&img),
            _ => img,
        };
        if p.flip_h { imageops::flip_horizontal_in_place(&mut img); }
        if p.flip_v { imageops::flip_vertical_in_place(&mut img); }
        img
    }

    /// Colour and stylize effects, in place, on a `stride`-padded RGBA8 buffer.
    /// Geometry (crop/rotate/flip) is not applied here; see `process`.
    pub fn apply(&self, buf: &mut [u8], width: usize, height: usize, stride: usize, seed: u64) {
        let p = &self.params;
        if p.pixelate >= 2 {
            pixelate(buf, width, height, stride, p.pixelate as usize);
        }
        if p.split > 0 {
            rgb_split(buf, width, height, stride, p.split as usize);
        }
        if !(self.identity_matrix && self.identity_tables && self.alpha >= 256) {
            self.apply_color(buf, width, height, stride);
        }
        if p.vignette > 0 {
            vignette(buf, width, height, stride, p.vignette.min(100) as f32 / 100.0);
        }
        if p.grain > 0 {
            grain(buf, width, height, stride, p.grain.min(100) as f32 / 100.0, seed);
        }
    }

    fn apply_color(&self, buf: &mut [u8], width: usize, height: usize, stride: usize) {
        let [tr, tg, tb] = &self.tables;
        let m = &self.mat;
        for y in 0..height {
            let row = &mut buf[y * stride..y * stride + width * 4];
            for px in row.chunks_exact_mut(4) {
                let (r, g, b) = if self.identity_matrix {
                    (px[0] as usize, px[1] as usize, px[2] as usize)
                } else {
                    let (r, g, b) = (px[0] as i32, px[1] as i32, px[2] as i32);
                    let mix = |c: usize| {
                        ((m[c][0] * r + m[c][1] * g + m[c][2] * b + 512) >> 10).clamp(0, 255) as usize
                    };
                    (mix(0), mix(1), mix(2))
                };
                px[0] = tr[r];
                px[1] = tg[g];
                px[2] = tb[b];
                if self.alpha < 256 {
                    px[3] = ((px[3] as u32 * self.alpha) >> 8) as u8;
                }
            }
        }
    }
}

fn pixelate(buf: &mut [u8], width: usize, height: usize, stride: usize, block: usize) {
    for by in (0..height).step_by(block) {
        for bx in (0..width).step_by(block) {
            let (y1, x1) = ((by + block).min(height), (bx + block).min(width));
            let mut sum = [0u32; 4];
            for y in by..y1 {
                for x in bx..x1 {
                    let i = y * stride + x * 4;
                    for c in 0..4 { sum[c] += buf[i + c] as u32; }
                }
            }
            let n = ((y1 - by) * (x1 - bx)) as u32;
            let avg = sum.map(|s| ((s + n / 2) / n) as u8);
            for y in by..y1 {
                for x in bx..x1 {
                    let i = y * stride + x * 4;
                    buf[i..i + 4].copy_from_slice(&avg);
                }
            }
        }
    }
}

fn rgb_split(buf: &mut [u8], width: usize, height: usize, stride: usize, split: usize) {
    let s = split.min(width.saturating_sub(1));
    if s == 0 { return; }
    let mut src = vec![0u8; width * 4];
    for y in 0..height {
        let row = &mut buf[y * stride..y * stride + width * 4];
        src.copy_from_slice(row);
        for x in 0..width {
            let xr = x.saturating_sub(s);
            let xb = (x + s).min(width - 1);
            row[x * 4] = src[xr * 4];
            row[x * 4 + 2] = src[xb * 4 + 2];
        }
    }
}

fn vignette(buf: &mut [u8], width: usize, height: usize, stride: usize, amount: f32) {
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    let dx2: Vec<f32> = (0..width).map(|x| ((x as f32 + 0.5 - cx) / cx).powi(2)).collect();
    for y in 0..height {
        let dy2 = ((y as f32 + 0.5 - cy) / cy).powi(2);
        let row = &mut buf[y * stride..y * stride + width * 4];
        for (px, dx2) in row.chunks_exact_mut(4).zip(&dx2) {
            // d2 is 0 at the centre, 1 at edge midpoints, 2 at corners.
            let d = ((dx2 + dy2 - 0.25) / 1.5).clamp(0.0, 1.0);
            let k = ((1.0 - amount * smoothstep(d)) * 256.0) as u32;
            for c in &mut px[..3] {
                *c = ((*c as u32 * k) >> 8) as u8;
            }
        }
    }
}

fn grain(buf: &mut [u8], width: usize, height: usize, stride: usize, amount: f32, seed: u64) {
    let strength = (amount * 64.0) as i32;
    let seed = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    for y in 0..height {
        let row = &mut buf[y * stride..y * stride + width * 4];
        for (x, px) in row.chunks_exact_mut(4).enumerate() {
            let mut h = seed ^ ((y as u64) << 32 | x as u64);
            h ^= h >> 33;
            h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
            h ^= h >> 33;
            // Two uniform samples summed → roughly bell-shaped noise in -strength..strength.
            let n = ((h & 0xff) as i32 + ((h >> 8) & 0xff) as i32 - 255) * strength / 255;
            for c in &mut px[..3] {
                *c = (*c as i32 + n).clamp(0, 255) as u8;
            }
        }
    }
}

/// Stable per-frame grain seed derived from the frame's path.
pub fn seed_for(path: &std::path::Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: FxParams, px: [u8; 4]) -> [u8; 4] {
        let mut buf = px.to_vec();
        p.compile().apply(&mut buf, 1, 1, 4, 0);
        [buf[0], buf[1], buf[2], buf[3]]
    }

    #[test]
    fn default_is_identity() {
        let p = FxParams::default();
        assert!(p.is_identity());
        for px in [[0, 0, 0, 255], [255, 255, 255, 255], [12, 200, 77, 128]] {
            assert_eq!(run(p, px), px);
        }
    }

    #[test]
    fn zero_intensity_lut_is_identity() {
        let p = FxParams { lut: Lut::Blue, intensity: 0.0, ..Default::default() };
        assert!(p.is_identity());
        assert_eq!(run(p, [90, 140, 30, 255]), [90, 140, 30, 255]);
    }

    #[test]
    fn blue_lut_cools_neutral_grey() {
        let p = FxParams { lut: Lut::Blue, ..Default::default() };
        let [r, _, b, a] = run(p, [128, 128, 128, 255]);
        assert!(b > r + 20, "expected blue cast, got r={r} b={b}");
        assert_eq!(a, 255);
    }

    #[test]
    fn every_lut_changes_something_and_stays_in_range() {
        for lut in Lut::ALL.into_iter().skip(1) {
            let p = FxParams { lut, ..Default::default() };
            assert!(!p.is_identity(), "{lut:?}");
            let samples = [[200, 60, 30, 255], [30, 160, 60, 255], [128, 128, 128, 255]];
            let changed = samples.iter().any(|&px| run(p, px) != px);
            assert!(changed, "{lut:?} left every sample unchanged");
        }
    }

    #[test]
    fn invert_lut() {
        let p = FxParams { lut: Lut::Invert, ..Default::default() };
        assert_eq!(run(p, [0, 100, 255, 255]), [255, 155, 0, 255]);
    }

    #[test]
    fn zero_saturation_is_grey() {
        let p = FxParams { saturation: 0, ..Default::default() };
        let [r, g, b, _] = run(p, [200, 50, 10, 255]);
        assert!(r.abs_diff(g) <= 1 && g.abs_diff(b) <= 1, "{r} {g} {b}");
    }

    #[test]
    fn brightness_and_contrast() {
        let brighter = run(FxParams { brightness: 50, ..Default::default() }, [100, 100, 100, 255]);
        assert!(brighter[0] > 100);
        let flat = run(FxParams { contrast: -100, ..Default::default() }, [10, 240, 128, 255]);
        assert!(flat[0].abs_diff(128) <= 1 && flat[1].abs_diff(128) <= 1);
    }

    #[test]
    fn temperature_shifts_red_and_blue() {
        let [r, _, b, _] = run(FxParams { temperature: 100, ..Default::default() }, [128, 128, 128, 255]);
        assert!(r > 128 && b < 128);
    }

    #[test]
    fn posterize_two_levels() {
        let p = FxParams { posterize: 2, ..Default::default() };
        assert_eq!(run(p, [30, 200, 100, 255]), [0, 255, 0, 255]);
    }

    #[test]
    fn offsets_and_alpha() {
        let p = FxParams { r: 50, g: -50, b: 300, alpha: 50, ..Default::default() };
        assert_eq!(run(p, [100, 100, 100, 255]), [150, 50, 255, 127]);
    }

    #[test]
    fn rgb_split_shifts_channels() {
        let p = FxParams { split: 1, ..Default::default() };
        let mut buf = vec![10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255];
        p.compile().apply(&mut buf, 3, 1, 12, 0);
        assert_eq!(&buf[4..8], &[10, 50, 90, 255]);
    }

    #[test]
    fn pixelate_averages_blocks() {
        let p = FxParams { pixelate: 2, ..Default::default() };
        let mut buf = vec![0, 0, 0, 255, 100, 100, 100, 255];
        p.compile().apply(&mut buf, 2, 1, 8, 0);
        assert_eq!(buf, vec![50, 50, 50, 255, 50, 50, 50, 255]);
    }

    #[test]
    fn vignette_darkens_corners_not_centre() {
        let p = FxParams { vignette: 100, ..Default::default() };
        let img = RgbaImage::from_pixel(21, 21, image::Rgba([200, 200, 200, 255]));
        let out = p.compile().process(img, 0);
        assert!(out.get_pixel(0, 0)[0] < 100);
        assert_eq!(out.get_pixel(10, 10)[0], 200);
    }

    #[test]
    fn grain_is_deterministic_per_seed() {
        let p = FxParams { grain: 50, ..Default::default() };
        let img = RgbaImage::from_pixel(8, 8, image::Rgba([128, 128, 128, 255]));
        let a = p.compile().process(img.clone(), 1);
        let b = p.compile().process(img.clone(), 1);
        let c = p.compile().process(img, 2);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn crop_rotate_flip() {
        let mut img = RgbaImage::new(4, 2);
        img.put_pixel(1, 0, image::Rgba([255, 0, 0, 255]));
        let p = FxParams { crop: Some([1, 0, 2, 2]), rotate: 90, ..Default::default() };
        assert!(!p.is_identity());
        assert_eq!(p.output_dims(4, 2), (2, 2));
        let out = p.compile().process(img.clone(), 0);
        assert_eq!(out.dimensions(), (2, 2));
        // crop puts red at (0,0); rotating 90° clockwise moves it to (1,0)
        assert_eq!(out.get_pixel(1, 0)[0], 255);

        let flipped = FxParams { flip_h: true, ..Default::default() }.compile().process(img, 0);
        assert_eq!(flipped.get_pixel(2, 0)[0], 255);
    }

    #[test]
    fn crop_is_clamped_to_image() {
        let p = FxParams { crop: Some([2, 1, 100, 100]), ..Default::default() };
        assert_eq!(p.output_dims(4, 3), (2, 2));
        let off = FxParams { crop: Some([10, 10, 5, 5]), ..Default::default() };
        assert_eq!(off.output_dims(4, 3), (4, 3));
    }

    #[test]
    fn geometry_split() {
        let p = FxParams { lut: Lut::Noir, rotate: 180, flip_v: true, ..Default::default() };
        assert!(p.without_geometry().geometry_is_identity());
        assert_eq!(p.without_geometry().lut, Lut::Noir);
        assert!(p.geometry_only().color_is_identity());
        assert_eq!(p.geometry_only().rotate, 180);
    }

    #[test]
    fn lut_cycle_wraps() {
        let mut l = Lut::None;
        for _ in 0..Lut::ALL.len() { l = l.next(); }
        assert_eq!(l, Lut::None);
        assert_eq!(Lut::None.prev(), Lut::Invert);
    }
}
