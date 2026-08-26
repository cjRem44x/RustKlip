use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

const W: usize = 80;
const H: usize = 45;

/// 40-entry palette: lots of dark variation, stays entirely in the red family.
/// The first 20 entries spend a long time in near-black/deep-maroon territory
/// with subtle purple-black undertones so the dim areas look rich rather than
/// just dark grey. The upper half graduates to deep blood-crimson.
const PALETTE: &[(u8, u8, u8)] = &[
    // ── darks: black → deep maroon, with faint purple-black variation ──
    (0x00, 0x00, 0x00), //  0  pure black
    (0x03, 0x00, 0x00), //  1
    (0x06, 0x00, 0x00), //  2
    (0x09, 0x00, 0x01), //  3  barely-there purple hint
    (0x0d, 0x00, 0x01), //  4
    (0x11, 0x00, 0x01), //  5  deep charcoal-maroon
    (0x16, 0x00, 0x01), //  6
    (0x1b, 0x00, 0x00), //  7  back to pure dark red
    (0x21, 0x00, 0x00), //  8
    (0x27, 0x00, 0x00), //  9
    (0x2e, 0x00, 0x00), // 10
    (0x35, 0x00, 0x00), // 11
    (0x3d, 0x00, 0x00), // 12
    (0x46, 0x00, 0x00), // 13  dark ruby
    (0x4f, 0x00, 0x00), // 14
    (0x59, 0x00, 0x00), // 15
    (0x63, 0x00, 0x00), // 16
    (0x6e, 0x00, 0x00), // 17
    (0x7a, 0x00, 0x00), // 18
    (0x86, 0x00, 0x00), // 19  deep red — still very dark
    // ── mids: dark red → rich crimson ────────────────────────────────
    (0x92, 0x01, 0x00), // 20
    (0x9e, 0x02, 0x00), // 21
    (0xa8, 0x03, 0x00), // 22
    (0xb1, 0x04, 0x00), // 23
    (0xba, 0x05, 0x00), // 24
    (0xc2, 0x06, 0x00), // 25
    (0xc9, 0x08, 0x00), // 26
    (0xcf, 0x09, 0x00), // 27
    (0xd5, 0x0b, 0x00), // 28
    (0xda, 0x0d, 0x00), // 29
    // ── brights: blood red tip, never reaching orange ─────────────────
    (0xdf, 0x0f, 0x00), // 30
    (0xe4, 0x12, 0x00), // 31
    (0xe8, 0x15, 0x00), // 32
    (0xec, 0x18, 0x00), // 33
    (0xef, 0x1b, 0x00), // 34
    (0xf2, 0x1e, 0x00), // 35
    (0xf5, 0x21, 0x00), // 36
    (0xf7, 0x24, 0x00), // 37
    (0xfa, 0x27, 0x00), // 38
    (0xfc, 0x2a, 0x00), // 39  brightest: deep crimson
];

fn fire_rgb(v: u8) -> (f64, f64, f64) {
    let idx = (v as usize * (PALETTE.len() - 1)) / 255;
    let (r, g, b) = PALETTE[idx];
    (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0)
}

/// Attach a Doom-fire animation as the base layer of an `Overlay`.
pub fn attach(overlay: &gtk::Overlay) {
    let buf: Rc<RefCell<Vec<u8>>> = Rc::new(RefCell::new(vec![0u8; W * H]));

    // Seed bottom rows — capped so flames stay dark overall.
    {
        let mut b = buf.borrow_mut();
        for x in 0..W {
            b[(H - 1) * W + x] = 200;
            b[(H - 2) * W + x] = 185;
        }
    }

    let area = gtk::DrawingArea::new();
    area.set_hexpand(true);
    area.set_vexpand(true);
    area.set_can_target(false);

    {
        let buf = buf.clone();
        area.set_draw_func(move |_, cr, width, height| {
            cr.set_source_rgb(0.0, 0.0, 0.0);
            cr.paint().ok();

            let b = buf.borrow();
            let cw = width  as f64 / W as f64;
            let ch = height as f64 / H as f64;
            for y in 0..H {
                for x in 0..W {
                    let v = b[y * W + x];
                    if v < 4 { continue; }
                    let (r, g, bl) = fire_rgb(v);
                    cr.set_source_rgb(r, g, bl);
                    cr.rectangle(x as f64 * cw, y as f64 * ch, cw + 0.5, ch + 0.5);
                    cr.fill().ok();
                }
            }
        });
    }

    area.set_visible(crate::ui::theme::current_index() == crate::ui::theme::FIRE_THEME_INDEX);
    {
        let area = area.clone();
        crate::ui::theme::on_change(move |idx| {
            area.set_visible(idx == crate::ui::theme::FIRE_THEME_INDEX);
        });
    }

    overlay.set_child(Some(&area));

    let buf_t  = buf.clone();
    let area_t = area.clone();
    let mut rng: u32 = 0xdeadbeef;
    let mut frame: u32 = 0;

    glib::timeout_add_local(Duration::from_millis(33), move || {
        if !area_t.is_realized() {
            return glib::ControlFlow::Break;
        }

        frame = frame.wrapping_add(1);

        {
            let mut b = buf_t.borrow_mut();

            // Propagate fire upward.
            for y in 0..H - 1 {
                for x in 0..W {
                    rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let rand = (rng >> 17) % 3; // 0, 1, 2
                    let src  = b[(y + 1) * W + x] as u32;
                    let nx = match rand {
                        0 => x,
                        1 => if x > 0 { x - 1 } else { W - 1 },
                        _ => if x + 1 < W { x + 1 } else { 0 },
                    };
                    // Occasional double-decay for the extra dark variation
                    rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let decay = match rand {
                        0 => 0u32,
                        _ => if (rng >> 28) == 0 { 2 } else { 1 },
                    };
                    b[y * W + nx] = src.saturating_sub(decay) as u8;
                }
            }

            // Re-seed the bottom row with slight per-pixel flicker so flame
            // roots breathe rather than being a solid bar.
            for x in 0..W {
                rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let flicker = (rng >> 24) as u8; // 0-255
                // Oscillate the seed: mostly around 190-210, occasional dips
                b[(H - 1) * W + x] = if flicker < 30 {
                    160 // occasional cooler root
                } else if flicker < 80 {
                    185
                } else {
                    205
                };
            }
        }

        area_t.queue_draw();
        glib::ControlFlow::Continue
    });
}
