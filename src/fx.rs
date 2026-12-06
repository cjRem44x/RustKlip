//! Non-destructive colour effects applied to RGBA frames.
//!
//! Pipeline per pixel:
//!   1. optional RGB split (chromatic aberration): R sampled `split` px to the left,
//!      B sampled `split` px to the right, G untouched
//!   2. 3×3 colour matrix (the LUT preset's channel mix, blended by intensity)
//!   3. per-channel 1D LUT (the preset's tone curve, blended by intensity,
//!      followed by the user's R/G/B offsets)
//!   4. alpha scaled by the user's alpha percentage
//!
//! Everything is folded into a fixed-point matrix plus three 256-entry tables at
//! compile time, so the per-pixel cost is a handful of integer ops and lookups.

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
}

impl Lut {
    pub const ALL: [Lut; 6] = [
        Lut::None, Lut::Blue, Lut::Cyanotype, Lut::TealOrange, Lut::Warm, Lut::Mono,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Lut::None       => "None",
            Lut::Blue       => "Blue",
            Lut::Cyanotype  => "Cyanotype",
            Lut::TealOrange => "Teal & Orange",
            Lut::Warm       => "Warm",
            Lut::Mono       => "Mono",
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

    /// Row-major colour matrix: out[c] = Σ m[c][j] · in[j].
    fn matrix(self) -> [[f32; 3]; 3] {
        const ID: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        // Rec.601 luma weights, used by the monochrome-based looks.
        const L: [f32; 3] = [0.299, 0.587, 0.114];
        match self {
            Lut::None => ID,
            // Cold cinematic blue: pull red down, bleed green/red into blue.
            Lut::Blue => [
                [0.78, 0.12, 0.00],
                [0.04, 0.88, 0.10],
                [0.06, 0.18, 1.00],
            ],
            // Monochrome tinted deep blue (prussian blue print).
            Lut::Cyanotype => [
                [L[0] * 0.45, L[1] * 0.45, L[2] * 0.45],
                [L[0] * 0.78, L[1] * 0.78, L[2] * 0.78],
                [L[0] * 1.05, L[1] * 1.05, L[2] * 1.05],
            ],
            Lut::TealOrange => [
                [1.10, -0.05, -0.05],
                [-0.02, 1.00, 0.02],
                [-0.10, 0.05, 1.05],
            ],
            Lut::Warm => [
                [1.08, 0.04, 0.00],
                [0.02, 1.00, 0.00],
                [0.00, 0.02, 0.86],
            ],
            Lut::Mono => [L, L, L],
        }
    }

    /// Tone curve for channel `c` (0=R, 1=G, 2=B), input and output in 0..=1.
    fn curve(self, c: usize, v: f32) -> f32 {
        match (self, c) {
            (Lut::None | Lut::Mono, _) => v,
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
        }
    }
}

fn smoothstep(v: f32) -> f32 {
    v * v * (3.0 - 2.0 * v)
}

/// User-facing effect settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FxParams {
    pub lut: Lut,
    /// LUT strength, 0..=100 %.
    pub intensity: f32,
    /// Per-channel offsets added after grading, -255..=255.
    pub r: i32,
    pub g: i32,
    pub b: i32,
    /// Alpha scale, 0..=100 %.
    pub alpha: i32,
    /// Horizontal RGB split in pixels (0 = off).
    pub split: u32,
}

impl Default for FxParams {
    fn default() -> Self {
        Self { lut: Lut::None, intensity: 100.0, r: 0, g: 0, b: 0, alpha: 100, split: 0 }
    }
}

impl FxParams {
    pub fn is_identity(&self) -> bool {
        (self.lut == Lut::None || self.intensity <= 0.0)
            && self.r == 0 && self.g == 0 && self.b == 0
            && self.alpha >= 100
            && self.split == 0
    }

    pub fn compile(&self) -> CompiledFx {
        let t = (self.intensity / 100.0).clamp(0.0, 1.0);
        let lut = self.lut;
        let m = lut.matrix();

        // Matrix blended toward identity by intensity, in 10-bit fixed point.
        let mut mat = [[0i32; 3]; 3];
        for (c, row) in mat.iter_mut().enumerate() {
            for (j, out) in row.iter_mut().enumerate() {
                let id = if c == j { 1.0 } else { 0.0 };
                *out = ((id + (m[c][j] - id) * t) * 1024.0).round() as i32;
            }
        }

        let offsets = [self.r, self.g, self.b];
        let mut tables = [[0u8; 256]; 3];
        for (c, table) in tables.iter_mut().enumerate() {
            for (i, out) in table.iter_mut().enumerate() {
                let v = i as f32 / 255.0;
                let graded = v + (lut.curve(c, v).clamp(0.0, 1.0) - v) * t;
                let val = (graded * 255.0).round() as i32 + offsets[c];
                *out = val.clamp(0, 255) as u8;
            }
        }

        let identity_matrix = mat == [[1024, 0, 0], [0, 1024, 0], [0, 0, 1024]];
        CompiledFx {
            mat,
            identity_matrix,
            tables,
            alpha: (self.alpha.clamp(0, 100) * 256 / 100) as u32,
            split: self.split,
        }
    }
}

pub struct CompiledFx {
    mat: [[i32; 3]; 3],
    identity_matrix: bool,
    tables: [[u8; 256]; 3],
    alpha: u32, // 0..=256
    split: u32,
}

impl CompiledFx {
    /// Apply in place to a tightly packed (or `stride`-padded) RGBA8 buffer.
    pub fn apply(&self, buf: &mut [u8], width: usize, height: usize, stride: usize) {
        if self.split > 0 {
            self.apply_split(buf, width, height, stride);
        }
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

    fn apply_split(&self, buf: &mut [u8], width: usize, height: usize, stride: usize) {
        let s = (self.split as usize).min(width.saturating_sub(1));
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: FxParams, px: [u8; 4]) -> [u8; 4] {
        let mut buf = px.to_vec();
        p.compile().apply(&mut buf, 1, 1, 4);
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
    fn offsets_and_alpha() {
        let p = FxParams { r: 50, g: -50, b: 300, alpha: 50, ..Default::default() };
        assert_eq!(run(p, [100, 100, 100, 255]), [150, 50, 255, 127]);
    }

    #[test]
    fn rgb_split_shifts_channels() {
        let p = FxParams { split: 1, ..Default::default() };
        let mut buf = vec![
            10, 20, 30, 255,
            40, 50, 60, 255,
            70, 80, 90, 255,
        ];
        p.compile().apply(&mut buf, 3, 1, 12);
        // middle pixel: R from left neighbour, G own, B from right neighbour
        assert_eq!(&buf[4..8], &[10, 50, 90, 255]);
    }

    #[test]
    fn lut_cycle_wraps() {
        let mut l = Lut::None;
        for _ in 0..Lut::ALL.len() { l = l.next(); }
        assert_eq!(l, Lut::None);
    }
}
