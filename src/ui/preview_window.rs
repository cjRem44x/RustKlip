use crate::fx::{FxParams, Lut};
use gtk::prelude::*;
use gtk::{
    Adjustment, Box as GtkBox, Button, DropDown, FileDialog, Frame, Label, Orientation,
    Picture, ProgressBar, Scale, ScrolledWindow, SpinButton, Window,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;

type Snapshot = (Vec<PathBuf>, Vec<usize>, usize);
type TextureCache = Rc<RefCell<HashMap<PathBuf, gtk::gdk::Texture>>>;

/// Playback / export speed multipliers, slowest to fastest.
const SPEEDS: [f64; 11] = [0.1, 0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0, 8.0];

struct PreviewState {
    loaded_frames: Vec<PathBuf>,
    current_frames: Vec<PathBuf>,
    current_idx: usize,
    playing: bool,
    splits: Vec<usize>,
    history: Vec<Snapshot>,
    future: Vec<Snapshot>,
    /// Colour effect settings (non-destructive; applied in preview and export).
    fx: FxParams,
    /// When false, effects are bypassed (before/after toggle).
    fx_enabled: bool,
    /// Playback and export speed multiplier.
    speed: f64,
}

impl PreviewState {
    fn new(frames: Vec<PathBuf>) -> Self {
        Self {
            loaded_frames: frames.clone(),
            current_frames: frames,
            current_idx: 0,
            playing: false,
            splits: Vec::new(),
            history: Vec::new(),
            future: Vec::new(),
            fx: FxParams::default(),
            fx_enabled: true,
            speed: 1.0,
        }
    }

    fn effective_fx(&self) -> FxParams {
        if self.fx_enabled { self.fx } else { FxParams::default() }
    }

    /// Move one step through `SPEEDS`; returns the new speed.
    fn change_speed(&mut self, dir: isize) -> f64 {
        let cur = SPEEDS.iter()
            .position(|&s| (s - self.speed).abs() < 1e-9)
            .unwrap_or(4) as isize;
        let next = (cur + dir).clamp(0, SPEEDS.len() as isize - 1) as usize;
        self.speed = SPEEDS[next];
        self.speed
    }

    fn snapshot(&self) -> Snapshot {
        (self.current_frames.clone(), self.splits.clone(), self.current_idx)
    }

    fn push_history(&mut self) {
        let snap = self.snapshot();
        self.history.push(snap);
        if self.history.len() > 50 { self.history.remove(0); }
        self.future.clear();
    }

    fn undo(&mut self) -> bool {
        if let Some(snap) = self.history.pop() {
            self.future.push(self.snapshot());
            (self.current_frames, self.splits, self.current_idx) = snap;
            true
        } else { false }
    }

    fn redo(&mut self) -> bool {
        if let Some(snap) = self.future.pop() {
            self.history.push(self.snapshot());
            (self.current_frames, self.splits, self.current_idx) = snap;
            true
        } else { false }
    }

    fn reset(&mut self) {
        self.push_history();
        self.current_frames = self.loaded_frames.clone();
        self.current_idx = 0;
        self.splits.clear();
    }

    fn trim_left(&mut self) {
        if self.current_idx == 0 { return; }
        self.push_history();
        let cut = self.current_idx;
        self.current_frames = self.current_frames.split_off(cut);
        self.splits.retain(|&s| s > cut);
        for s in &mut self.splits { *s -= cut; }
        self.current_idx = 0;
    }

    fn trim_right(&mut self) {
        let idx = self.current_idx;
        if idx + 1 >= self.current_frames.len() { return; }
        self.push_history();
        self.current_frames.truncate(idx + 1);
        self.splits.retain(|&s| s > 0 && s < self.current_frames.len());
    }

    fn delete_current(&mut self) {
        if self.current_frames.is_empty() { return; }
        self.push_history();
        let idx = self.current_idx;
        self.current_frames.remove(idx);
        for s in &mut self.splits { if *s > idx { *s -= 1; } }
        self.splits.retain(|&s| s > 0 && s < self.current_frames.len());
        if self.current_idx >= self.current_frames.len() && self.current_idx > 0 {
            self.current_idx -= 1;
        }
    }

    fn halve(&mut self) {
        if self.current_frames.len() <= 1 { return; }
        self.push_history();
        let parity = self.current_idx % 2;
        self.current_frames = self.current_frames
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 2 == parity)
            .map(|(_, f)| f.clone())
            .collect();
        self.current_idx = (self.current_idx / 2)
            .min(self.current_frames.len().saturating_sub(1));
        self.splits.clear();
    }

    fn append_reverse(&mut self) {
        if self.current_frames.is_empty() { return; }
        self.push_history();
        let rev: Vec<PathBuf> = self.current_frames.iter().rev().cloned().collect();
        self.current_frames.extend(rev);
    }

    fn step(&mut self, delta: isize) {
        let n = self.current_frames.len() as isize;
        if n == 0 { return; }
        self.current_idx = ((self.current_idx as isize + delta).rem_euclid(n)) as usize;
    }

    fn add_split(&mut self) {
        let idx = self.current_idx;
        if idx == 0 || idx >= self.current_frames.len() { return; }
        if let Err(pos) = self.splits.binary_search(&idx) {
            self.push_history();
            self.splits.insert(pos, idx);
        }
    }

    fn clear_splits(&mut self) {
        if self.splits.is_empty() { return; }
        self.push_history();
        self.splits.clear();
    }

    fn next_segment(&mut self) {
        let next = self.splits.iter().find(|&&s| s > self.current_idx).copied();
        self.current_idx = next.unwrap_or(0);
    }

    fn current_segment_range(&self) -> (usize, usize) {
        let n = self.current_frames.len();
        let idx = self.current_idx;
        let start = self.splits.iter().rev().find(|&&s| s <= idx).copied().unwrap_or(0);
        let end   = self.splits.iter().find(|&&s| s > idx).copied().unwrap_or(n);
        (start, end)
    }

    fn delete_current_segment(&mut self) {
        if self.splits.is_empty() { return; }
        let (start, end) = self.current_segment_range();
        if end <= start { return; }
        self.push_history();
        self.current_frames.drain(start..end);
        let removed = end - start;
        self.splits.retain(|&s| s != start && s != end);
        for s in &mut self.splits { if *s > start { *s -= removed; } }
        self.current_idx = start.min(self.current_frames.len().saturating_sub(1));
    }

    fn segments(&self) -> Vec<(usize, usize)> {
        let n = self.current_frames.len();
        let mut out = Vec::new();
        let mut prev = 0;
        for &s in &self.splits {
            out.push((prev, s));
            prev = s;
        }
        out.push((prev, n));
        out
    }
}

pub fn open(dir: PathBuf, _keep_alive: Arc<TempDir>, recording_fps: u32) {
    let mut frames: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|_| panic!("cannot read dir {}", dir.display()))
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map_or(false, |e| e == "jpg" || e == "png"))
        .collect();
    frames.sort();

    if frames.is_empty() {
        eprintln!("No frames found in {}", dir.display());
        return;
    }

    let total = frames.len();
    let state = Arc::new(Mutex::new(PreviewState::new(frames)));
    let texture_cache: TextureCache = Rc::new(RefCell::new(HashMap::new()));
    // Frames with the current colour FX applied; cleared whenever FX settings change.
    let fx_cache: TextureCache = Rc::new(RefCell::new(HashMap::new()));

    let window = Window::builder()
        .title("Preview")
        .default_width(1000)
        .default_height(900)
        .build();

    let root = GtkBox::new(Orientation::Vertical, 0);

    let scroll = ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .min_content_width(400)
        .min_content_height(300)
        .build();
    let picture = Picture::new();
    picture.set_can_shrink(true);
    scroll.set_child(Some(&picture));

    let scrubber_adj = Adjustment::new(1.0, 1.0, total as f64 + 1.0, 1.0, 1.0, 0.0);
    let scrubber = Scale::new(Orientation::Horizontal, Some(&scrubber_adj));
    scrubber.set_digits(0);
    scrubber.set_margin_start(8);
    scrubber.set_margin_end(8);

    let seg_strip = gtk::DrawingArea::new();
    seg_strip.set_content_height(10);
    seg_strip.set_hexpand(true);
    seg_strip.set_margin_start(8);
    seg_strip.set_margin_end(8);
    seg_strip.set_margin_bottom(4);

    let meta_label = Label::new(Some("…"));
    meta_label.set_halign(gtk::Align::Start);
    meta_label.set_margin_start(8);
    meta_label.set_margin_bottom(4);
    meta_label.add_css_class("meta-info");

    let frame_label = Label::new(Some(&format!("1 / {total}")));
    let scrubber_updating = Rc::new(Cell::new(false));

    let show_frame = {
        let state = state.clone();
        let picture = picture.clone();
        let scrubber_adj = scrubber_adj.clone();
        let frame_label = frame_label.clone();
        let scrubber_updating = scrubber_updating.clone();
        let texture_cache = texture_cache.clone();
        let fx_cache = fx_cache.clone();
        let seg_strip = seg_strip.clone();
        move || {
            let (n, idx, path, fx) = {
                let st = state.lock().unwrap();
                let n = st.current_frames.len();
                let idx = st.current_idx;
                let path = st.current_frames.get(idx).cloned();
                (n, idx, path, st.effective_fx())
            };
            scrubber_updating.set(true);
            scrubber_adj.set_upper(n as f64 + 1.0);
            scrubber_adj.set_value(idx as f64 + 1.0);
            scrubber_updating.set(false);
            frame_label.set_text(&format!("{} / {n}", idx + 1));
            if let Some(ref path) = path {
                let cache = texture_cache.borrow();
                let base = cache.get(path);
                let tex = match base {
                    Some(base) if !fx.is_identity() => {
                        let mut fxc = fx_cache.borrow_mut();
                        fxc.entry(path.clone())
                            .or_insert_with(|| apply_fx_texture(base, &fx))
                            .clone()
                    }
                    Some(base) => base.clone(),
                    None => {
                        // Not decoded yet; FX shows once the preload reaches this frame.
                        picture.set_filename(Some(path));
                        seg_strip.queue_draw();
                        return;
                    }
                };
                picture.set_paintable(Some(tex.upcast_ref::<gtk::gdk::Paintable>()));
            }
            seg_strip.queue_draw();
        }
    };

    let refresh_meta = {
        let state = state.clone();
        let meta_label = meta_label.clone();
        let fps = recording_fps.max(1);
        move || {
            let (frames, n_splits, speed) = {
                let st = state.lock().unwrap();
                (st.current_frames.clone(), st.splits.len(), st.speed)
            };
            let n = frames.len();
            let meta_label = meta_label.clone();
            glib::spawn_future_local(async move {
                let (size, dims) = tokio::task::spawn_blocking(move || {
                    let size: u64 = frames.iter()
                        .filter_map(|p| std::fs::metadata(p).ok())
                        .map(|m| m.len())
                        .sum();
                    let dims = frames.first()
                        .and_then(|p| image::image_dimensions(p).ok());
                    (size, dims)
                }).await.unwrap_or((0, None));

                let dur = n as f64 / fps as f64 / speed;
                let n_segs = n_splits + 1;

                let dim_part = dims
                    .map(|(w, h)| format!("  •  {w}×{h}"))
                    .unwrap_or_default();
                let seg_part = if n_splits > 0 {
                    format!("  •  {n_segs} segs")
                } else {
                    String::new()
                };
                let speed_part = if (speed - 1.0).abs() > 1e-9 {
                    format!(" ({})", speed_text(speed))
                } else {
                    String::new()
                };

                meta_label.set_text(&format!(
                    "{n} frames{dim_part}  •  {dur:.2}s @ {fps}fps{speed_part}  •  {} src{}",
                    human_size(size),
                    seg_part,
                ));
            });
        }
    };

    {
        let state = state.clone();
        seg_strip.set_draw_func(move |_, cr, width, height| {
            let st = state.lock().unwrap();
            let n = st.current_frames.len();
            if n == 0 { return; }
            let (cur_start, cur_end) = st.current_segment_range();
            let segs = st.segments();
            drop(st);

            let w = width as f64;
            let h = height as f64;

            for (start, end) in segs {
                let x  = (start as f64 / n as f64) * w;
                let sw = ((end - start) as f64 / n as f64) * w;
                if start == cur_start && end == cur_end {
                    cr.set_source_rgb(0.92, 0.32, 0.04); // magma orange-red
                } else {
                    cr.set_source_rgb(0.14, 0.02, 0.0);
                }
                cr.rectangle(x, 0.0, sw, h);
                let _ = cr.fill();
                if start > 0 {
                    cr.set_source_rgb(0.75, 0.22, 0.0); // magma divider
                    cr.rectangle(x, 0.0, 2.0, h);
                    let _ = cr.fill();
                }
            }
        });
    }

    let update_splits = {
        let state = state.clone();
        let scrubber = scrubber.clone();
        let seg_strip = seg_strip.clone();
        move || {
            scrubber.clear_marks();
            for &s in &state.lock().unwrap().splits {
                scrubber.add_mark(s as f64 + 1.0, gtk::PositionType::Top, None::<&str>);
            }
            seg_strip.queue_draw();
        }
    };

    // --- Theme ---
    let theme_box = GtkBox::new(Orientation::Horizontal, 4);
    theme_box.set_margin_top(4);
    theme_box.set_margin_start(8);
    theme_box.set_margin_end(8);
    theme_box.set_halign(gtk::Align::Center);
    let theme_btn = Button::with_label(&format!("Theme: {} [M]", crate::ui::theme::current_name()));
    theme_btn.set_can_focus(false);
    theme_box.append(&theme_btn);

    // --- Playback controls ---
    let playback_box = flow_row();
    playback_box.set_margin_top(4);
    playback_box.set_margin_bottom(4);
    playback_box.set_margin_start(8);
    playback_box.set_margin_end(8);
    playback_box.set_halign(gtk::Align::Fill);

    let btn_prev = Button::with_label("◀ [,]");
    let btn_play = Button::with_label("▶ Play [Space]");
    let btn_next = Button::with_label("[.] ▶");

    // Prevent playback buttons from ever holding focus (so Space always stays routed
    // to our Capture-phase handler and never activates a focused button).
    for b in [&btn_prev, &btn_play, &btn_next] {
        b.set_can_focus(false);
    }

    let btn_slower = Button::with_label("« [-]");
    let btn_faster = Button::with_label("[+] »");
    let speed_label = Label::new(Some("1×"));
    speed_label.set_width_chars(5);
    btn_slower.set_tooltip_text(Some("Slower (also - or <)"));
    btn_faster.set_tooltip_text(Some("Faster (also + or >)"));
    speed_label.set_tooltip_text(Some("Playback & export speed — Backspace resets to 1×"));
    for b in [&btn_slower, &btn_faster] {
        b.set_can_focus(false);
    }

    playback_box.append(&btn_prev);
    playback_box.append(&btn_play);
    playback_box.append(&btn_next);
    playback_box.append(&frame_label);
    playback_box.append(&Label::new(Some("  Speed")));
    playback_box.append(&btn_slower);
    playback_box.append(&speed_label);
    playback_box.append(&btn_faster);

    // --- Frame tools ---
    let tools_frame = Frame::new(None);
    let tools_vbox = GtkBox::new(Orientation::Vertical, 2);
    tools_vbox.set_margin_top(4); tools_vbox.set_margin_bottom(4);
    tools_vbox.set_margin_start(8); tools_vbox.set_margin_end(8);

    let tools_row1 = flow_row();
    let btn_trim_left  = Button::with_label("Trim left of [1]");
    let btn_trim_right = Button::with_label("Trim right of [2]");
    let btn_delete     = Button::with_label("Delete frame [3]");
    let btn_halve      = Button::with_label("Halve frames [4]");
    let btn_append_rev = Button::with_label("Append Reverse [5]");
    let btn_reset      = Button::with_label("Reset cuts [6]");
    for b in [&btn_trim_left, &btn_trim_right, &btn_delete, &btn_halve, &btn_append_rev, &btn_reset] {
        b.set_can_focus(false);
        tools_row1.append(b);
    }

    let tools_row2 = flow_row();
    let btn_undo = Button::with_label("Undo [Ctrl+Z]");
    let btn_redo = Button::with_label("Redo [Ctrl+Y]");
    btn_undo.set_can_focus(false);
    btn_redo.set_can_focus(false);
    tools_row2.append(&btn_undo);
    tools_row2.append(&btn_redo);

    tools_vbox.append(&tools_row1);
    tools_vbox.append(&tools_row2);
    tools_frame.set_child(Some(&tools_vbox));

    // --- Splicer section ---
    let splicer_frame = Frame::builder().label("Splicer").build();
    let splice_hbox = flow_row();
    splice_hbox.set_margin_top(6); splice_hbox.set_margin_bottom(6);
    splice_hbox.set_margin_start(8); splice_hbox.set_margin_end(8);

    let btn_split        = Button::with_label("Split here [T]");
    let btn_next_seg     = Button::with_label("Next Seg [Tab]");
    let btn_del_seg      = Button::with_label("Delete Seg [D]");
    btn_del_seg.set_sensitive(false);
    let btn_clear_splits = Button::with_label("Clear splits [C]");
    let seg_label        = Label::new(Some("No splits"));
    seg_label.set_hexpand(true);
    seg_label.set_halign(gtk::Align::Center);

    for b in [&btn_split, &btn_next_seg, &btn_del_seg, &btn_clear_splits] {
        b.set_can_focus(false);
    }

    splice_hbox.append(&btn_split);
    splice_hbox.append(&btn_next_seg);
    splice_hbox.append(&btn_del_seg);
    splice_hbox.append(&btn_clear_splits);
    splice_hbox.append(&seg_label);
    splicer_frame.set_child(Some(&splice_hbox));

    // --- Colour FX ---
    let fx_frame = Frame::builder().label("Color FX").build();
    let fx_vbox = GtkBox::new(Orientation::Vertical, 2);
    fx_vbox.set_margin_top(4); fx_vbox.set_margin_bottom(4);
    fx_vbox.set_margin_start(8); fx_vbox.set_margin_end(8);

    let fx_row1 = flow_row();
    let lut_names: Vec<&str> = Lut::ALL.iter().map(|l| l.name()).collect();
    let lut_drop = DropDown::from_strings(&lut_names);
    lut_drop.set_can_focus(false);
    lut_drop.set_tooltip_text(Some("Color LUT [B] cycles"));
    let (intensity_box, intensity_scale) = fx_slider("LUT %", 0.0, 100.0, 100.0);
    let (split_box, split_scale) = fx_slider("RGB split px", 0.0, 40.0, 0.0);
    let btn_fx_toggle = Button::with_label("FX On [F]");
    let btn_fx_reset = Button::with_label("Reset FX [V]");
    for b in [&btn_fx_toggle, &btn_fx_reset] {
        b.set_can_focus(false);
    }
    fx_row1.append(&Label::new(Some("LUT [B]")));
    fx_row1.append(&lut_drop);
    fx_row1.append(&intensity_box);
    fx_row1.append(&split_box);
    fx_row1.append(&btn_fx_toggle);
    fx_row1.append(&btn_fx_reset);

    let fx_row2 = flow_row();
    let (r_box, r_scale) = fx_slider("R", -255.0, 255.0, 0.0);
    let (g_box, g_scale) = fx_slider("G", -255.0, 255.0, 0.0);
    let (b_box, b_scale) = fx_slider("B", -255.0, 255.0, 0.0);
    let (a_box, a_scale) = fx_slider("A %", 0.0, 100.0, 100.0);
    for bx in [&r_box, &g_box, &b_box, &a_box] {
        fx_row2.append(bx);
    }

    fx_vbox.append(&fx_row1);
    fx_vbox.append(&fx_row2);
    fx_frame.set_child(Some(&fx_vbox));

    // --- Delay Unit ---
    let delay_unit_frame = Frame::builder().label("Delay Unit").build();
    let delay_unit_hbox = flow_row();
    delay_unit_hbox.set_margin_top(6); delay_unit_hbox.set_margin_bottom(6);
    delay_unit_hbox.set_margin_start(8); delay_unit_hbox.set_margin_end(8);

    let unit_adj = Adjustment::new(10.0, 1.0, 1000.0, 1.0, 10.0, 0.0);
    let delay_unit_spin = SpinButton::new(Some(&unit_adj), 1.0, 0);
    let unit_dec_btn = Button::with_label("− [J]");
    let unit_inc_btn = Button::with_label("+ [K]");
    let unit_lbl = Label::new(Some("ms / step  (GIF: [[ ]]  WebP: [;]['])"));
    unit_lbl.set_hexpand(true);
    unit_dec_btn.set_can_focus(false);
    unit_inc_btn.set_can_focus(false);

    {
        let s = delay_unit_spin.clone();
        unit_dec_btn.connect_clicked(move |_| {
            s.set_value((s.value() - 1.0).max(1.0));
        });
    }
    {
        let s = delay_unit_spin.clone();
        unit_inc_btn.connect_clicked(move |_| {
            s.set_value(s.value() + 1.0);
        });
    }

    delay_unit_hbox.append(&unit_dec_btn);
    delay_unit_hbox.append(&delay_unit_spin);
    delay_unit_hbox.append(&unit_inc_btn);
    delay_unit_hbox.append(&unit_lbl);
    delay_unit_frame.set_child(Some(&delay_unit_hbox));

    // --- Export sections ---
    let (gif_section, gif_save_btn, gif_delay_spin) =
        build_gif_export(&state, &window, recording_fps);
    let (webp_section, webp_save_btn, webp_delay_spin) =
        build_webp_export(&state, &window, recording_fps);

    // --- Assemble layout ---
    root.append(&theme_box);
    root.append(&scroll);
    root.append(&scrubber);
    root.append(&seg_strip);
    root.append(&meta_label);
    root.append(&playback_box);
    root.append(&tools_frame);
    root.append(&splicer_frame);
    root.append(&fx_frame);
    root.append(&delay_unit_frame);
    root.append(&gif_section);
    root.append(&webp_section);

    let overlay = gtk::Overlay::new();
    crate::ui::fire::attach(&overlay);
    // Overlay children don't contribute to the window's size request, so without
    // this the controls get clipped when the window is smaller than the layout.
    // Scroll instead; rows are FlowBoxes so they wrap before needing to scroll sideways.
    let root_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .child(&root)
        .build();
    // The mouse wheel always scrolls the window: otherwise scrolling past a spin
    // button or slider would silently change its value (e.g. GIF width or delay).
    {
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
        let sw = root_scroll.clone();
        wheel.connect_scroll(move |ctl, dx, dy| {
            let px = if ctl.unit() == gtk::gdk::ScrollUnit::Wheel { 50.0 } else { 1.0 };
            for (adj, d) in [(sw.vadjustment(), dy), (sw.hadjustment(), dx)] {
                let max = (adj.upper() - adj.page_size()).max(adj.lower());
                adj.set_value((adj.value() + d * px).clamp(adj.lower(), max));
            }
            glib::Propagation::Stop
        });
        root_scroll.add_controller(wheel);
    }
    overlay.add_overlay(&root_scroll);
    window.set_child(Some(&overlay));

    // =================== SIGNAL WIRING ===================

    // Scrubber
    {
        let state = state.clone();
        let show_frame = show_frame.clone();
        scrubber.connect_value_changed(move |s| {
            if scrubber_updating.get() { return; }
            let idx = (s.value() as usize).saturating_sub(1);
            {
                let mut st = state.lock().unwrap();
                st.current_idx = idx.min(st.current_frames.len().saturating_sub(1));
                st.playing = false;
            }
            show_frame();
        });
    }

    // ◀ / ▶ step
    {
        let state = state.clone();
        let show_frame = show_frame.clone();
        btn_prev.connect_clicked(move |_| {
            state.lock().unwrap().step(-1);
            show_frame();
        });
    }
    {
        let state = state.clone();
        let show_frame = show_frame.clone();
        btn_next.connect_clicked(move |_| {
            state.lock().unwrap().step(1);
            show_frame();
        });
    }

    // Play / Pause — loops back to frame 0 on last frame.
    // Frame interval = GIF delay / speed, so playback previews the exported timing.
    // A fast tick accumulates elapsed time and skips frames when speed outruns it.
    {
        let state = state.clone();
        let show_frame = show_frame.clone();
        let gif_delay = gif_delay_spin.clone();
        btn_play.connect_clicked(move |btn| {
            let already_playing = {
                let mut st = state.lock().unwrap();
                if st.playing { st.playing = false; true }
                else          { st.playing = true;  false }
            };
            if already_playing { btn.set_label("▶ Play [Space]"); return; }
            btn.set_label("⏸ Pause [Space]");

            let state = state.clone();
            let show_frame = show_frame.clone();
            let btn_t = btn.clone();
            let gif_delay = gif_delay.clone();
            let mut last = Instant::now();
            let mut acc = 0.0f64;
            glib::timeout_add_local(Duration::from_millis(5), move || {
                let now = Instant::now();
                acc += now.duration_since(last).as_secs_f64() * 1000.0;
                last = now;
                {
                    let mut st = state.lock().unwrap();
                    if !st.playing {
                        btn_t.set_label("▶ Play [Space]");
                        return glib::ControlFlow::Break;
                    }
                    let n = st.current_frames.len();
                    if n == 0 {
                        st.playing = false;
                        btn_t.set_label("▶ Play [Space]");
                        return glib::ControlFlow::Break;
                    }
                    let interval = gif_delay.value().max(1.0) / st.speed;
                    if acc < interval {
                        return glib::ControlFlow::Continue;
                    }
                    let steps = (acc / interval) as usize;
                    acc -= steps as f64 * interval;
                    // loop back to 0 on last frame
                    st.current_idx = (st.current_idx + steps) % n;
                }
                show_frame();
                glib::ControlFlow::Continue
            });
        });
    }

    // Frame tools
    wire_tool_btn(&btn_trim_left,  &state, &show_frame, &refresh_meta, |s| s.trim_left());
    wire_tool_btn(&btn_trim_right, &state, &show_frame, &refresh_meta, |s| s.trim_right());
    wire_tool_btn(&btn_delete,     &state, &show_frame, &refresh_meta, |s| s.delete_current());
    wire_tool_btn(&btn_halve,      &state, &show_frame, &refresh_meta, |s| s.halve());
    wire_tool_btn(&btn_append_rev, &state, &show_frame, &refresh_meta, |s| s.append_reverse());
    wire_tool_btn(&btn_reset,      &state, &show_frame, &refresh_meta, |s| s.reset());

    for btn in [&btn_trim_left, &btn_trim_right, &btn_delete, &btn_halve, &btn_append_rev, &btn_reset] {
        let u = update_splits.clone();
        let l = seg_label.clone();
        let d = btn_del_seg.clone();
        let state2 = state.clone();
        btn.connect_clicked(move |_| { u(); refresh_seg_label(&state2, &l, &d); });
    }

    // Undo / Redo
    {
        let state = state.clone();
        let show_frame = show_frame.clone();
        let refresh_meta = refresh_meta.clone();
        let u = update_splits.clone();
        let l = seg_label.clone();
        let d = btn_del_seg.clone();
        btn_undo.connect_clicked(move |_| {
            if state.lock().unwrap().undo() {
                u(); refresh_seg_label(&state, &l, &d);
                show_frame(); refresh_meta();
            }
        });
    }
    {
        let state = state.clone();
        let show_frame = show_frame.clone();
        let refresh_meta = refresh_meta.clone();
        let u = update_splits.clone();
        let l = seg_label.clone();
        let d = btn_del_seg.clone();
        btn_redo.connect_clicked(move |_| {
            if state.lock().unwrap().redo() {
                u(); refresh_seg_label(&state, &l, &d);
                show_frame(); refresh_meta();
            }
        });
    }

    // Splicer
    {
        let state = state.clone();
        let show_frame = show_frame.clone();
        let l = seg_label.clone();
        let d = btn_del_seg.clone();
        btn_next_seg.connect_clicked(move |_| {
            state.lock().unwrap().next_segment();
            refresh_seg_label(&state, &l, &d);
            show_frame();
        });
    }
    {
        let state = state.clone();
        let show_frame = show_frame.clone();
        let refresh_meta = refresh_meta.clone();
        let u = update_splits.clone();
        let l = seg_label.clone();
        let d = btn_del_seg.clone();
        btn_split.connect_clicked(move |_| {
            state.lock().unwrap().add_split();
            u();
            refresh_seg_label(&state, &l, &d);
            show_frame();
            refresh_meta();
        });
    }
    {
        let state = state.clone();
        let show_frame = show_frame.clone();
        let refresh_meta = refresh_meta.clone();
        let u = update_splits.clone();
        let l = seg_label.clone();
        let d = btn_del_seg.clone();
        btn_del_seg.connect_clicked(move |_| {
            state.lock().unwrap().delete_current_segment();
            u();
            refresh_seg_label(&state, &l, &d);
            show_frame();
            refresh_meta();
        });
    }
    {
        let state = state.clone();
        let refresh_meta = refresh_meta.clone();
        let u = update_splits.clone();
        let l = seg_label.clone();
        let d = btn_del_seg.clone();
        btn_clear_splits.connect_clicked(move |_| {
            state.lock().unwrap().clear_splits();
            u();
            refresh_seg_label(&state, &l, &d);
            refresh_meta();
        });
    }

    // Speed
    let change_speed = {
        let state = state.clone();
        let speed_label = speed_label.clone();
        let refresh_meta = refresh_meta.clone();
        move |dir: isize| {
            let speed = {
                let mut st = state.lock().unwrap();
                if dir == 0 { st.speed = 1.0; st.speed } else { st.change_speed(dir) }
            };
            speed_label.set_text(&speed_text(speed));
            refresh_meta();
        }
    };
    {
        let cs = change_speed.clone();
        btn_slower.connect_clicked(move |_| cs(-1));
        let cs = change_speed.clone();
        btn_faster.connect_clicked(move |_| cs(1));
    }

    // Colour FX: every control writes the full parameter set back into state.
    let fx_syncing = Rc::new(Cell::new(false));
    let apply_fx_controls = {
        let state = state.clone();
        let fx_cache = fx_cache.clone();
        let show_frame = show_frame.clone();
        let fx_syncing = fx_syncing.clone();
        let lut_drop = lut_drop.clone();
        let (intensity_scale, split_scale) = (intensity_scale.clone(), split_scale.clone());
        let (r_scale, g_scale, b_scale, a_scale) =
            (r_scale.clone(), g_scale.clone(), b_scale.clone(), a_scale.clone());
        move || {
            if fx_syncing.get() { return; }
            let fx = FxParams {
                lut: Lut::from_index(lut_drop.selected() as usize),
                intensity: intensity_scale.value() as f32,
                r: r_scale.value().round() as i32,
                g: g_scale.value().round() as i32,
                b: b_scale.value().round() as i32,
                alpha: a_scale.value().round() as i32,
                split: split_scale.value().round() as u32,
            };
            {
                let mut st = state.lock().unwrap();
                if st.fx == fx { return; }
                st.fx = fx;
            }
            fx_cache.borrow_mut().clear();
            show_frame();
        }
    };
    {
        let f = apply_fx_controls.clone();
        lut_drop.connect_selected_notify(move |_| f());
        for scale in [&intensity_scale, &split_scale, &r_scale, &g_scale, &b_scale, &a_scale] {
            let f = apply_fx_controls.clone();
            scale.connect_value_changed(move |_| f());
        }
    }
    {
        let state = state.clone();
        let fx_cache = fx_cache.clone();
        let show_frame = show_frame.clone();
        btn_fx_toggle.connect_clicked(move |btn| {
            let on = {
                let mut st = state.lock().unwrap();
                st.fx_enabled = !st.fx_enabled;
                st.fx_enabled
            };
            btn.set_label(if on { "FX On [F]" } else { "FX Off [F]" });
            fx_cache.borrow_mut().clear();
            show_frame();
        });
    }
    {
        let apply = apply_fx_controls.clone();
        let fx_syncing = fx_syncing.clone();
        let lut_drop = lut_drop.clone();
        let (intensity_scale, split_scale) = (intensity_scale.clone(), split_scale.clone());
        let (r_scale, g_scale, b_scale, a_scale) =
            (r_scale.clone(), g_scale.clone(), b_scale.clone(), a_scale.clone());
        btn_fx_reset.connect_clicked(move |_| {
            let d = FxParams::default();
            fx_syncing.set(true);
            lut_drop.set_selected(d.lut.index() as u32);
            intensity_scale.set_value(d.intensity as f64);
            split_scale.set_value(d.split as f64);
            r_scale.set_value(d.r as f64);
            g_scale.set_value(d.g as f64);
            b_scale.set_value(d.b as f64);
            a_scale.set_value(d.alpha as f64);
            fx_syncing.set(false);
            apply();
        });
    }

    {
        let theme_btn_clone = theme_btn.clone();
        theme_btn.connect_clicked(move |_| {
            let name = crate::ui::theme::cycle();
            theme_btn_clone.set_label(&format!("Theme: {name} [M]"));
        });
    }

    // =================== KEYBOARD SHORTCUTS ===================
    // Capture phase: window sees every key before any focused child widget.
    // This guarantees Space always hits play/pause regardless of button focus.
    {
        let state      = state.clone();
        let show_frame = show_frame.clone();

        let btn_play_kh      = btn_play.clone();
        // prev/next use state+show_frame directly, no separate clone needed
        let btn_trim_left_kh = btn_trim_left.clone();
        let btn_trim_right_kh= btn_trim_right.clone();
        let btn_delete_kh    = btn_delete.clone();
        let btn_halve_kh     = btn_halve.clone();
        let btn_append_kh    = btn_append_rev.clone();
        let btn_reset_kh     = btn_reset.clone();
        let btn_undo_kh      = btn_undo.clone();
        let btn_redo_kh      = btn_redo.clone();
        let btn_split_kh     = btn_split.clone();
        let btn_next_seg_kh  = btn_next_seg.clone();
        let btn_del_seg_kh   = btn_del_seg.clone();
        let btn_clr_kh       = btn_clear_splits.clone();
        let gif_save_kh      = gif_save_btn.clone();
        let gif_delay_kh     = gif_delay_spin.clone();
        let webp_save_kh     = webp_save_btn.clone();
        let webp_delay_kh    = webp_delay_spin.clone();
        let delay_unit_kh    = delay_unit_spin.clone();
        let theme_btn_kh     = theme_btn.clone();
        let change_speed_kh  = change_speed.clone();
        let lut_drop_kh      = lut_drop.clone();
        let fx_toggle_kh     = btn_fx_toggle.clone();
        let fx_reset_kh      = btn_fx_reset.clone();

        let key_ctrl = gtk::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            use gtk::gdk::{Key, ModifierType};
            let ctrl = mods.contains(ModifierType::CONTROL_MASK);

            match key {
                // ── Playback ──────────────────────────────────────────
                Key::space => {
                    btn_play_kh.emit_clicked();
                    glib::Propagation::Stop
                }
                Key::comma | Key::Left if !ctrl => {
                    state.lock().unwrap().step(-1);
                    show_frame();
                    glib::Propagation::Stop
                }
                Key::period | Key::Right if !ctrl => {
                    state.lock().unwrap().step(1);
                    show_frame();
                    glib::Propagation::Stop
                }

                // ── Speed  (- / +, < / >, Backspace = 1×) ─────────────
                Key::minus | Key::KP_Subtract | Key::less if !ctrl => {
                    change_speed_kh(-1);
                    glib::Propagation::Stop
                }
                Key::equal | Key::plus | Key::KP_Add | Key::greater if !ctrl => {
                    change_speed_kh(1);
                    glib::Propagation::Stop
                }
                Key::BackSpace if !ctrl => {
                    change_speed_kh(0);
                    glib::Propagation::Stop
                }

                // ── Colour FX ─────────────────────────────────────────
                Key::b | Key::B if !ctrl => {
                    let next = Lut::from_index(lut_drop_kh.selected() as usize).next();
                    lut_drop_kh.set_selected(next.index() as u32);
                    glib::Propagation::Stop
                }
                Key::f | Key::F if !ctrl => { fx_toggle_kh.emit_clicked(); glib::Propagation::Stop }
                Key::v | Key::V if !ctrl => { fx_reset_kh.emit_clicked();  glib::Propagation::Stop }

                // ── Frame tools ───────────────────────────────────────
                Key::_1 if !ctrl => { btn_trim_left_kh.emit_clicked();  glib::Propagation::Stop }
                Key::_2 if !ctrl => { btn_trim_right_kh.emit_clicked(); glib::Propagation::Stop }
                Key::_3 if !ctrl => { btn_delete_kh.emit_clicked();     glib::Propagation::Stop }
                Key::_4 if !ctrl => { btn_halve_kh.emit_clicked();      glib::Propagation::Stop }
                Key::_5 if !ctrl => { btn_append_kh.emit_clicked();     glib::Propagation::Stop }
                Key::_6 if !ctrl => { btn_reset_kh.emit_clicked();      glib::Propagation::Stop }

                // ── Theme ─────────────────────────────────────────────
                Key::m | Key::M if !ctrl => { theme_btn_kh.emit_clicked(); glib::Propagation::Stop }

                // ── Undo / Redo ───────────────────────────────────────
                Key::z if ctrl => { btn_undo_kh.emit_clicked(); glib::Propagation::Stop }
                Key::y if ctrl => { btn_redo_kh.emit_clicked(); glib::Propagation::Stop }

                // ── Splicer ───────────────────────────────────────────
                Key::t | Key::T if !ctrl => { btn_split_kh.emit_clicked();    glib::Propagation::Stop }
                Key::Tab                 => { btn_next_seg_kh.emit_clicked(); glib::Propagation::Stop }
                Key::d | Key::D if !ctrl => { btn_del_seg_kh.emit_clicked();  glib::Propagation::Stop }
                Key::c | Key::C if !ctrl => { btn_clr_kh.emit_clicked();      glib::Propagation::Stop }

                // ── Export ────────────────────────────────────────────
                Key::p | Key::P if !ctrl => { gif_save_kh.emit_clicked();  glib::Propagation::Stop }
                Key::l | Key::L if !ctrl => { webp_save_kh.emit_clicked(); glib::Propagation::Stop }

                // GIF delay  [  /  ]  — step by Delay Unit
                Key::bracketleft if !ctrl => {
                    let unit = delay_unit_kh.value();
                    gif_delay_kh.set_value((gif_delay_kh.value() - unit).max(16.0));
                    glib::Propagation::Stop
                }
                Key::bracketright if !ctrl => {
                    let unit = delay_unit_kh.value();
                    gif_delay_kh.set_value(gif_delay_kh.value() + unit);
                    glib::Propagation::Stop
                }

                // WebP delay  ;  /  '  — step by Delay Unit
                Key::semicolon if !ctrl => {
                    let unit = delay_unit_kh.value();
                    webp_delay_kh.set_value((webp_delay_kh.value() - unit).max(16.0));
                    glib::Propagation::Stop
                }
                Key::apostrophe if !ctrl => {
                    let unit = delay_unit_kh.value();
                    webp_delay_kh.set_value(webp_delay_kh.value() + unit);
                    glib::Propagation::Stop
                }

                // Delay Unit  J / K
                Key::j | Key::J if !ctrl => {
                    delay_unit_kh.set_value((delay_unit_kh.value() - 1.0).max(1.0));
                    glib::Propagation::Stop
                }
                Key::k | Key::K if !ctrl => {
                    delay_unit_kh.set_value(delay_unit_kh.value() + 1.0);
                    glib::Propagation::Stop
                }

                _ => glib::Propagation::Proceed,
            }
        });
        window.add_controller(key_ctrl);
    }

    // Initial display
    show_frame();
    refresh_meta();
    update_splits();
    refresh_seg_label(&state, &seg_label, &btn_del_seg);

    // Preload all frames as GPU textures
    {
        let all_frames: Vec<PathBuf> = state.lock().unwrap().loaded_frames.clone();
        let cache = texture_cache.clone();
        let show_frame = show_frame.clone();
        glib::spawn_future_local(async move {
            for path in all_frames {
                let path2 = path.clone();
                let decoded = tokio::task::spawn_blocking(move || {
                    let img = image::open(&path2)?;
                    let rgba = img.into_rgba8();
                    let (w, h) = rgba.dimensions();
                    anyhow::Ok((w, h, rgba.into_raw()))
                }).await;
                if let Ok(Ok((w, h, pixels))) = decoded {
                    let bytes = glib::Bytes::from_owned(pixels);
                    let texture = gtk::gdk::MemoryTexture::new(
                        w as i32, h as i32,
                        gtk::gdk::MemoryFormat::R8g8b8a8,
                        &bytes,
                        (w * 4) as usize,
                    );
                    cache.borrow_mut().insert(path, texture.upcast());
                    show_frame();
                }
            }
        });
    }

    // Close: explicitly free textures and frame data so memory is released
    // immediately instead of waiting for GC.
    let keep_cell = Rc::new(RefCell::new(Some(_keep_alive)));
    {
        let texture_cache = texture_cache.clone();
        let fx_cache = fx_cache.clone();
        let state = state.clone();
        window.connect_close_request(move |_win| {
            keep_cell.borrow_mut().take();
            texture_cache.borrow_mut().clear();
            fx_cache.borrow_mut().clear();
            let mut st = state.lock().unwrap();
            st.current_frames.clear();
            st.loaded_frames.clear();
            st.history.clear();
            st.future.clear();
            glib::Propagation::Proceed
        });
    }

    window.present();
}

// =================== EXPORT SECTIONS ===================

fn build_gif_export(
    state: &Arc<Mutex<PreviewState>>,
    parent: &Window,
    recording_fps: u32,
) -> (Frame, Button, SpinButton) {
    let export_frame = Frame::builder().label("Encode GIF").build();
    let vbox = GtkBox::new(Orientation::Vertical, 4);
    vbox.set_margin_top(8); vbox.set_margin_bottom(8);
    vbox.set_margin_start(8); vbox.set_margin_end(8);

    let hbox = flow_row();
    let save_btn = Button::with_label("Save GIF [P]");
    save_btn.set_can_focus(false);

    let delay_vbox = GtkBox::new(Orientation::Vertical, 2);
    let default_ms = (1000 / recording_fps.max(1)) as f64;
    let delay_adj = Adjustment::new(default_ms, 16.0, 5000.0, 1.0, 10.0, 0.0);
    let delay_spin = SpinButton::new(Some(&delay_adj), 1.0, 0);
    delay_vbox.append(&delay_spin);
    delay_vbox.append(&Label::new(Some("GIF Delay ms [[ ]]")));

    let width_vbox = GtkBox::new(Orientation::Vertical, 2);
    let width_adj = Adjustment::new(640.0, 0.0, 3840.0, 8.0, 64.0, 0.0);
    let width_spin = SpinButton::new(Some(&width_adj), 1.0, 0);
    width_vbox.append(&width_spin);
    width_vbox.append(&Label::new(Some("Max px wide (0=off)")));

    let fps_vbox = GtkBox::new(Orientation::Vertical, 2);
    let fps_adj = Adjustment::new(15.0, 0.0, 60.0, 1.0, 5.0, 0.0);
    let fps_cap_spin = SpinButton::new(Some(&fps_adj), 1.0, 0);
    fps_vbox.append(&fps_cap_spin);
    fps_vbox.append(&Label::new(Some("Max fps (0=off)")));

    hbox.append(&save_btn);
    hbox.append(&delay_vbox);
    hbox.append(&width_vbox);
    hbox.append(&fps_vbox);

    let progress_row = GtkBox::new(Orientation::Horizontal, 4);
    let progress_bar = ProgressBar::new();
    progress_bar.set_hexpand(true);
    let step_label = Label::new(Some(""));
    progress_row.append(&progress_bar);
    progress_row.append(&step_label);
    progress_row.set_visible(false);

    vbox.append(&hbox);
    vbox.append(&progress_row);
    export_frame.set_child(Some(&vbox));

    let state = state.clone();
    let parent = parent.clone();
    let delay_spin_c = delay_spin.clone();
    let width_spin_c = width_spin.clone();
    let fps_cap_spin_c = fps_cap_spin.clone();
    save_btn.connect_clicked(move |btn| {
        let (frames, speed, fx) = export_inputs(&state);
        let delay_ms = delay_spin_c.value() as u32;
        let max_width = width_spin_c.value() as u32;
        let fps_cap = fps_cap_spin_c.value() as u32;
        let btn = btn.clone();
        let pr = progress_row.clone();
        let pb = progress_bar.clone();
        let sl = step_label.clone();
        let dialog = FileDialog::new();
        dialog.save(Some(&parent), gio::Cancellable::NONE, move |result: Result<gio::File, glib::Error>| {
            if let Ok(file) = result {
                if let Some(path) = file.path() {
                    btn.set_sensitive(false);
                    pr.set_visible(true);

                    let step: Arc<Mutex<String>> = Arc::new(Mutex::new("Starting…".to_string()));
                    let done = Rc::new(Cell::new(false));

                    let step_t = step.clone(); let pb_t = pb.clone();
                    let sl_t = sl.clone();     let done_t = done.clone();
                    glib::timeout_add_local(Duration::from_millis(100), move || {
                        sl_t.set_text(&step_t.lock().unwrap().clone());
                        pb_t.pulse();
                        if done_t.get() { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
                    });

                    let btn2 = btn.clone(); let sl2 = sl.clone(); let pr2 = pr.clone();
                    let step_enc = step.clone();
                    glib::spawn_future_local(async move {
                        let res = tokio::task::spawn_blocking(move || {
                            crate::export::make_gif(&frames, &path, delay_ms, max_width, fps_cap, speed, fx, step_enc)
                        }).await;
                        done.set(true);
                        match res {
                            Ok(Ok(())) => sl2.set_text("Done"),
                            Ok(Err(e)) => { eprintln!("GIF export failed: {e:?}"); sl2.set_text(&format!("Error: {e}")); }
                            Err(e)     => { eprintln!("Export panicked: {e:?}");   sl2.set_text("Error"); }
                        }
                        let pr3 = pr2.clone();
                        glib::timeout_add_local(Duration::from_secs(3), move || {
                            pr3.set_visible(false); glib::ControlFlow::Break
                        });
                        btn2.set_sensitive(true);
                    });
                }
            }
        });
    });

    (export_frame, save_btn, delay_spin)
}

fn build_webp_export(
    state: &Arc<Mutex<PreviewState>>,
    parent: &Window,
    recording_fps: u32,
) -> (Frame, Button, SpinButton) {
    let export_frame = Frame::builder().label("Encode WebP").build();
    let vbox = GtkBox::new(Orientation::Vertical, 4);
    vbox.set_margin_top(8); vbox.set_margin_bottom(8);
    vbox.set_margin_start(8); vbox.set_margin_end(8);

    let hbox = flow_row();
    let save_btn = Button::with_label("Save WebP [L]");
    save_btn.set_can_focus(false);

    let delay_vbox = GtkBox::new(Orientation::Vertical, 2);
    let default_ms = (1000 / recording_fps.max(1)) as f64;
    let delay_adj = Adjustment::new(default_ms, 16.0, 5000.0, 1.0, 10.0, 0.0);
    let delay_spin = SpinButton::new(Some(&delay_adj), 1.0, 0);
    delay_vbox.append(&delay_spin);
    delay_vbox.append(&Label::new(Some("WebP Delay ms [;][']")));

    let width_vbox = GtkBox::new(Orientation::Vertical, 2);
    let width_adj = Adjustment::new(960.0, 0.0, 3840.0, 8.0, 64.0, 0.0);
    let width_spin = SpinButton::new(Some(&width_adj), 1.0, 0);
    width_vbox.append(&width_spin);
    width_vbox.append(&Label::new(Some("Max px wide (0=off)")));

    hbox.append(&save_btn);
    hbox.append(&delay_vbox);
    hbox.append(&width_vbox);

    let progress_row = GtkBox::new(Orientation::Horizontal, 4);
    let progress_bar = ProgressBar::new();
    progress_bar.set_hexpand(true);
    let step_label = Label::new(Some(""));
    progress_row.append(&progress_bar);
    progress_row.append(&step_label);
    progress_row.set_visible(false);

    vbox.append(&hbox);
    vbox.append(&progress_row);
    export_frame.set_child(Some(&vbox));

    let state = state.clone();
    let parent = parent.clone();
    let delay_spin_c = delay_spin.clone();
    let width_spin_c = width_spin.clone();
    save_btn.connect_clicked(move |btn| {
        let (frames, speed, fx) = export_inputs(&state);
        let delay_ms = delay_spin_c.value() as u32;
        let max_width = width_spin_c.value() as u32;
        let btn = btn.clone();
        let pr = progress_row.clone(); let pb = progress_bar.clone(); let sl = step_label.clone();
        let dialog = FileDialog::new();
        dialog.save(Some(&parent), gio::Cancellable::NONE, move |result: Result<gio::File, glib::Error>| {
            if let Ok(file) = result {
                if let Some(path) = file.path() {
                    btn.set_sensitive(false);
                    pr.set_visible(true);
                    let step: Arc<Mutex<String>> = Arc::new(Mutex::new("Starting…".to_string()));
                    let done = Rc::new(Cell::new(false));
                    let step_t = step.clone(); let pb_t = pb.clone();
                    let sl_t = sl.clone();     let done_t = done.clone();
                    glib::timeout_add_local(Duration::from_millis(100), move || {
                        sl_t.set_text(&step_t.lock().unwrap().clone());
                        pb_t.pulse();
                        if done_t.get() { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
                    });
                    let btn2 = btn.clone(); let sl2 = sl.clone(); let pr2 = pr.clone();
                    let step_enc = step.clone();
                    glib::spawn_future_local(async move {
                        let res = tokio::task::spawn_blocking(move || {
                            crate::export::make_webp(&frames, &path, delay_ms, max_width, speed, fx, step_enc)
                        }).await;
                        done.set(true);
                        match res {
                            Ok(Ok(())) => sl2.set_text("Done"),
                            Ok(Err(e)) => { eprintln!("WebP export failed: {e:?}"); sl2.set_text(&format!("Error: {e}")); }
                            Err(e)     => { eprintln!("Export panicked: {e:?}");    sl2.set_text("Error"); }
                        }
                        let pr3 = pr2.clone();
                        glib::timeout_add_local(Duration::from_secs(3), move || {
                            pr3.set_visible(false); glib::ControlFlow::Break
                        });
                        btn2.set_sensitive(true);
                    });
                }
            }
        });
    });

    (export_frame, save_btn, delay_spin)
}

// =================== HELPERS ===================

fn refresh_seg_label(state: &Arc<Mutex<PreviewState>>, label: &Label, del_btn: &Button) {
    let st = state.lock().unwrap();
    let n_splits = st.splits.len();
    del_btn.set_sensitive(n_splits > 0);
    if n_splits == 0 {
        label.set_text("Split to create segments");
    } else {
        let n_segs = n_splits + 1;
        let (cur_start, _) = st.current_segment_range();
        let seg_num = st.splits.iter().filter(|&&s| s <= cur_start).count() + 1;
        label.set_text(&format!("Segment {seg_num} / {n_segs}  —  navigate then Delete segment"));
    }
}

fn human_size(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB"];
    let mut val = bytes as f64;
    let mut unit = UNITS[0];
    for u in &UNITS[1..] {
        if val < 1024.0 { break; }
        val /= 1024.0;
        unit = u;
    }
    if val < 10.0 { format!("{val:.1} {unit}") } else { format!("{val:.0} {unit}") }
}

fn wire_tool_btn<F, R, M>(
    btn: &Button,
    state: &Arc<Mutex<PreviewState>>,
    show_frame: &R,
    refresh_meta: &M,
    action: F,
) where
    F: Fn(&mut PreviewState) + 'static,
    R: Fn() + Clone + 'static,
    M: Fn() + Clone + 'static,
{
    let state = state.clone();
    let show_frame = show_frame.clone();
    let refresh_meta = refresh_meta.clone();
    btn.connect_clicked(move |_| {
        action(&mut state.lock().unwrap());
        show_frame();
        refresh_meta();
    });
}

/// Frames, speed and effective colour FX to hand to an export job.
fn export_inputs(state: &Arc<Mutex<PreviewState>>) -> (Vec<PathBuf>, f64, FxParams) {
    let st = state.lock().unwrap();
    (st.current_frames.clone(), st.speed, st.effective_fx())
}

fn speed_text(speed: f64) -> String {
    let s = format!("{speed:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{s}×")
}

/// A row of controls that wraps onto extra lines when the window is too narrow.
fn flow_row() -> gtk::FlowBox {
    let row = gtk::FlowBox::new();
    row.set_selection_mode(gtk::SelectionMode::None);
    row.set_homogeneous(false);
    row.set_max_children_per_line(32);
    row.set_column_spacing(4);
    row.set_row_spacing(4);
    row.set_can_focus(false);
    row.set_valign(gtk::Align::Start);
    row
}

/// Labelled horizontal slider for the Color FX panel.
fn fx_slider(label: &str, min: f64, max: f64, value: f64) -> (GtkBox, Scale) {
    let bx = GtkBox::new(Orientation::Horizontal, 6);
    bx.set_hexpand(true);
    bx.set_margin_start(6);
    let scale = Scale::with_range(Orientation::Horizontal, min, max, 1.0);
    scale.set_value(value);
    scale.set_digits(0);
    scale.set_draw_value(true);
    scale.set_value_pos(gtk::PositionType::Right);
    scale.set_hexpand(true);
    scale.set_width_request(160);
    // Keep arrow keys / Space routed to the window shortcuts.
    scale.set_can_focus(false);
    bx.append(&Label::new(Some(label)));
    bx.append(&scale);
    (bx, scale)
}

/// Read a cached frame texture back as RGBA, grade it, and upload a new texture.
fn apply_fx_texture(base: &gtk::gdk::Texture, fx: &FxParams) -> gtk::gdk::Texture {
    let mut dl = gtk::gdk::TextureDownloader::new(base);
    dl.set_format(gtk::gdk::MemoryFormat::R8g8b8a8);
    let (bytes, stride) = dl.download_bytes();
    let (w, h) = (base.width() as usize, base.height() as usize);
    let mut pixels = bytes.to_vec();
    fx.compile().apply(&mut pixels, w, h, stride);
    gtk::gdk::MemoryTexture::new(
        w as i32, h as i32,
        gtk::gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from_owned(pixels),
        stride,
    ).upcast()
}
