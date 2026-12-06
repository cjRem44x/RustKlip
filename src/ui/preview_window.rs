use crate::fx::{FxParams, Lut};
use super::history::History;
use super::overlay_panel::{self, OverlaySnap};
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

/// One undo step: the state of one part of the edit *before* a change.
enum Edit {
    /// Frame list, splits and position (frame tools, splicer).
    Frames(Snapshot),
    /// Colour effects and crop/rotate/flip.
    Fx(FxParams),
    /// Text and sticker overlays.
    Overlays(OverlaySnap),
}

/// What an undo/redo changed, so the UI refreshes the right parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditKind { Frames, Fx, Overlays }

impl Edit {
    fn kind(&self) -> EditKind {
        match self {
            Edit::Frames(_) => EditKind::Frames,
            Edit::Fx(_) => EditKind::Fx,
            Edit::Overlays(_) => EditKind::Overlays,
        }
    }
}
type TextureCache = Rc<RefCell<HashMap<PathBuf, gtk::gdk::Texture>>>;

/// Playback / export speed multipliers, slowest to fastest.
const SPEEDS: [f64; 11] = [0.1, 0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0, 8.0];

struct PreviewState {
    loaded_frames: Vec<PathBuf>,
    current_frames: Vec<PathBuf>,
    current_idx: usize,
    playing: bool,
    splits: Vec<usize>,
    /// Undo history shared by frame edits, FX and overlays.
    history: History<Edit>,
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
            history: History::new(200),
            fx: FxParams::default(),
            fx_enabled: true,
            speed: 1.0,
        }
    }

    /// Settings to render/export with. The FX bypass drops colour effects only;
    /// crop/rotate/flip are edits and always apply.
    fn effective_fx(&self) -> FxParams {
        if self.fx_enabled { self.fx } else { self.fx.geometry_only() }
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
        self.history.push(Edit::Frames(snap), None);
    }

    /// Change the FX settings as one undo step (coalesced by `key`).
    fn set_fx(&mut self, fx: FxParams, key: Option<&str>) -> bool {
        if fx == self.fx { return false; }
        self.history.push(Edit::Fx(self.fx), key);
        self.fx = fx;
        true
    }

    /// Restore `e`, returning the state it replaced.
    fn apply_edit(&mut self, e: Edit, overlays: &mut overlay_panel::Overlays) -> Edit {
        match e {
            Edit::Frames(snap) => {
                let before = self.snapshot();
                (self.current_frames, self.splits, self.current_idx) = snap;
                self.current_idx = self.current_idx.min(self.current_frames.len().saturating_sub(1));
                Edit::Frames(before)
            }
            Edit::Fx(fx) => Edit::Fx(std::mem::replace(&mut self.fx, fx)),
            Edit::Overlays(snap) => Edit::Overlays(overlays.restore(snap)),
        }
    }

    fn undo(&mut self, overlays: &mut overlay_panel::Overlays) -> Option<EditKind> {
        let kind = self.history.peek_undo()?.kind();
        let mut history = std::mem::replace(&mut self.history, History::new(0));
        history.undo(|e| self.apply_edit(e, overlays));
        self.history = history;
        Some(kind)
    }

    fn redo(&mut self, overlays: &mut overlay_panel::Overlays) -> Option<EditKind> {
        let kind = self.history.peek_redo()?.kind();
        let mut history = std::mem::replace(&mut self.history, History::new(0));
        history.redo(|e| self.apply_edit(e, overlays));
        self.history = history;
        Some(kind)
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

    /// Play the whole clip backwards.
    fn reverse(&mut self) {
        let n = self.current_frames.len();
        if n <= 1 { return; }
        self.push_history();
        self.current_frames.reverse();
        for s in &mut self.splits { *s = n - *s; }
        self.splits.sort_unstable();
        self.current_idx = n - 1 - self.current_idx;
    }

    /// Insert a copy of the current frame after it (a hold) and move onto it,
    /// so repeated presses lengthen the hold.
    fn duplicate_current(&mut self) {
        if self.current_frames.is_empty() { return; }
        self.push_history();
        let idx = self.current_idx;
        let frame = self.current_frames[idx].clone();
        self.current_frames.insert(idx + 1, frame);
        for s in &mut self.splits { if *s > idx { *s += 1; } }
        self.current_idx = idx + 1;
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
        .min_content_height(140)
        .build();
    let picture = Picture::new();
    picture.set_can_shrink(true);
    picture.set_content_fit(gtk::ContentFit::Contain);
    // Crop selection is drawn (and dragged) on a layer above the picture.
    // Also draws text/sticker overlays and handles dragging them.
    let crop_area = gtk::DrawingArea::new();
    let pic_overlay = gtk::Overlay::new();
    pic_overlay.set_child(Some(&picture));
    pic_overlay.add_overlay(&crop_area);
    scroll.set_child(Some(&pic_overlay));

    // Crop mode shows the uncropped source so a new rectangle can be dragged.
    let crop_mode = Rc::new(Cell::new(false));
    // Selection being dragged, in source pixels: [x0, y0, x1, y1].
    let crop_sel: Rc<Cell<Option<[f64; 4]>>> = Rc::new(Cell::new(None));
    // Source size of the frame on screen (before crop/rotate).
    let src_dims = Rc::new(Cell::new((0u32, 0u32)));
    // Size of the frame as displayed (after crop/rotate), which overlays are placed on.
    let out_dims = Rc::new(Cell::new((0u32, 0u32)));

    // Text & sticker overlays.
    let overlays: overlay_panel::Shared = Rc::new(RefCell::new(Default::default()));
    let overlay_cache = Rc::new(overlay_panel::RasterCache::default());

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
        let crop_mode = crop_mode.clone();
        let crop_area = crop_area.clone();
        let src_dims = src_dims.clone();
        let out_dims = out_dims.clone();
        move || {
            let (n, idx, path, mut fx) = {
                let st = state.lock().unwrap();
                let n = st.current_frames.len();
                let idx = st.current_idx;
                let path = st.current_frames.get(idx).cloned();
                (n, idx, path, st.effective_fx())
            };
            if crop_mode.get() {
                fx = fx.without_geometry();
            }
            scrubber_updating.set(true);
            scrubber_adj.set_upper(n as f64 + 1.0);
            scrubber_adj.set_value(idx as f64 + 1.0);
            scrubber_updating.set(false);
            frame_label.set_text(&format!("{} / {n}", idx + 1));
            if let Some(ref path) = path {
                let cache = texture_cache.borrow();
                let base = cache.get(path);
                if let Some(base) = base {
                    let (w, h) = (base.width() as u32, base.height() as u32);
                    src_dims.set((w, h));
                    out_dims.set(fx.output_dims(w, h));
                    crop_area.queue_draw();
                }
                let tex = match base {
                    Some(base) if !fx.is_identity() => {
                        let mut fxc = fx_cache.borrow_mut();
                        fxc.entry(path.clone())
                            .or_insert_with(|| apply_fx_texture(base, &fx, crate::fx::seed_for(path)))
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
            let (frames, n_splits, speed, fx) = {
                let st = state.lock().unwrap();
                (st.current_frames.clone(), st.splits.len(), st.speed, st.effective_fx())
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
                        .and_then(|p| image::image_dimensions(p).ok())
                        .map(|(w, h)| fx.output_dims(w, h));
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
    let btn_reverse    = Button::with_label("Reverse [7]");
    let btn_duplicate  = Button::with_label("Hold frame [8]");
    btn_duplicate.set_tooltip_text(Some("Duplicate the current frame (press repeatedly for a longer hold)"));
    for b in [&btn_trim_left, &btn_trim_right, &btn_delete, &btn_halve, &btn_append_rev,
              &btn_reverse, &btn_duplicate, &btn_reset] {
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
    lut_drop.set_tooltip_text(Some("Color LUT — B next, Shift+B previous"));
    let btn_fx_toggle = Button::with_label("FX On [F]");
    btn_fx_toggle.set_tooltip_text(Some("Bypass colour effects to compare before/after"));
    let btn_fx_reset = Button::with_label("Reset FX [V]");
    for b in [&btn_fx_toggle, &btn_fx_reset] {
        b.set_can_focus(false);
    }
    fx_row1.append(&Label::new(Some("LUT [B]")));
    fx_row1.append(&lut_drop);
    fx_vbox.append(&fx_row1);

    // Every slider, paired with the spec that maps it onto FxParams.
    let mut fx_scales: Vec<(Scale, &'static FxSliderSpec)> = Vec::new();
    for (title, specs) in FX_GROUPS {
        let row = if title.is_empty() { fx_row1.clone() } else {
            let heading = Label::new(Some(title));
            heading.add_css_class("dim-label");
            heading.set_xalign(0.0);
            heading.set_margin_top(4);
            fx_vbox.append(&heading);
            let row = flow_row();
            row.set_homogeneous(true);
            row.set_min_children_per_line(1);
            row.set_max_children_per_line(5);
            fx_vbox.append(&row);
            row
        };
        for spec in specs.iter() {
            let (bx, scale) = fx_slider(spec.label, spec.min, spec.max, spec.default);
            row.append(&bx);
            fx_scales.push((scale, spec));
        }
    }
    fx_row1.append(&btn_fx_toggle);
    fx_row1.append(&btn_fx_reset);
    fx_frame.set_child(Some(&fx_vbox));

    // --- Transform ---
    let transform_frame = Frame::builder().label("Transform").build();
    let tf_row = flow_row();
    tf_row.set_margin_top(6); tf_row.set_margin_bottom(6);
    tf_row.set_margin_start(8); tf_row.set_margin_end(8);
    let btn_crop       = Button::with_label("Crop [X]");
    btn_crop.set_tooltip_text(Some("Then drag a rectangle on the preview (Esc cancels)"));
    let btn_crop_clear = Button::with_label("Clear crop");
    let btn_rotate     = Button::with_label("Rotate 90° [R]");
    let btn_flip_h     = Button::with_label("Flip H [H]");
    let btn_flip_v     = Button::with_label("Flip V [U]");
    let btn_tf_reset   = Button::with_label("Reset transform");
    let tf_label       = Label::new(None);
    for b in [&btn_crop, &btn_crop_clear, &btn_rotate, &btn_flip_h, &btn_flip_v, &btn_tf_reset] {
        b.set_can_focus(false);
        tf_row.append(b);
    }
    tf_row.append(&tf_label);
    transform_frame.set_child(Some(&tf_row));

    // --- Text & Stickers ---
    let overlay_ui = overlay_panel::build(
        overlays.clone(),
        &window,
        {
            let area = crop_area.clone();
            Rc::new(move || area.queue_draw())
        },
        {
            let state = state.clone();
            Rc::new(move || state.lock().unwrap().current_idx)
        },
        {
            let (state, overlays) = (state.clone(), overlays.clone());
            Rc::new(move |key: Option<String>| {
                let snap = overlays.borrow().snapshot();
                state.lock().unwrap().history.push(Edit::Overlays(snap), key.as_deref());
            })
        },
    );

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
        build_gif_export(&state, &overlays, &window, recording_fps);
    let (webp_section, webp_save_btn, webp_delay_spin) =
        build_webp_export(&state, &overlays, &window, recording_fps);

    // --- Assemble layout ---
    // Top pane: preview + transport, always visible.
    root.append(&theme_box);
    root.append(&scroll);
    root.append(&scrubber);
    root.append(&seg_strip);
    root.append(&meta_label);
    root.append(&playback_box);
    // Bottom pane: tool panels, scrolls independently.
    let panels = GtkBox::new(Orientation::Vertical, 0);
    panels.append(&tools_frame);
    panels.append(&splicer_frame);
    panels.append(&fx_frame);
    panels.append(&transform_frame);
    panels.append(&overlay_ui.frame);
    panels.append(&delay_unit_frame);
    panels.append(&gif_section);
    panels.append(&webp_section);

    let overlay = gtk::Overlay::new();
    crate::ui::fire::attach(&overlay);
    // Overlay children don't contribute to the window's size request, so without
    // this the controls get clipped when the window is smaller than the layout.
    // The panels scroll instead (rows are FlowBoxes, so they wrap before needing
    // to scroll sideways), while the preview stays put above a draggable divider
    // so you can watch the image while adjusting effects.
    let root_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .child(&panels)
        .build();
    let paned = gtk::Paned::builder()
        .orientation(Orientation::Vertical)
        .start_child(&root)
        .end_child(&root_scroll)
        .resize_start_child(true)
        .resize_end_child(true)
        .shrink_start_child(true)
        .shrink_end_child(true)
        .wide_handle(true)
        .position(470)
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
    overlay.add_overlay(&paned);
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
    wire_tool_btn(&btn_reverse,    &state, &show_frame, &refresh_meta, |s| s.reverse());
    wire_tool_btn(&btn_duplicate,  &state, &show_frame, &refresh_meta, |s| s.duplicate_current());

    for btn in [&btn_trim_left, &btn_trim_right, &btn_delete, &btn_halve, &btn_append_rev,
                &btn_reset, &btn_reverse, &btn_duplicate] {
        let u = update_splits.clone();
        let l = seg_label.clone();
        let d = btn_del_seg.clone();
        let state2 = state.clone();
        btn.connect_clicked(move |_| { u(); refresh_seg_label(&state2, &l, &d); });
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

    // Colour FX: every control writes its own fields back into state.fx
    // (crop/rotate/flip live there too and are left alone here).
    let fx_syncing = Rc::new(Cell::new(false));
    let fx_scales = Rc::new(fx_scales);
    let apply_fx_controls = {
        let state = state.clone();
        let fx_cache = fx_cache.clone();
        let show_frame = show_frame.clone();
        let fx_syncing = fx_syncing.clone();
        let lut_drop = lut_drop.clone();
        let fx_scales = fx_scales.clone();
        // `key` names the control, so a slider drag is a single undo step.
        move |key: Option<&str>| {
            if fx_syncing.get() { return; }
            {
                let mut st = state.lock().unwrap();
                let mut fx = st.fx;
                fx.lut = Lut::from_index(lut_drop.selected() as usize);
                for (scale, spec) in fx_scales.iter() {
                    (spec.set)(&mut fx, scale.value());
                }
                if !st.set_fx(fx, key) { return; }
            }
            fx_cache.borrow_mut().clear();
            show_frame();
        }
    };
    // Push state.fx back into the controls (after undo/redo) without recording.
    let sync_fx_widgets = {
        let state = state.clone();
        let fx_syncing = fx_syncing.clone();
        let lut_drop = lut_drop.clone();
        let fx_scales = fx_scales.clone();
        move || {
            let fx = state.lock().unwrap().fx;
            fx_syncing.set(true);
            lut_drop.set_selected(fx.lut.index() as u32);
            for (scale, spec) in fx_scales.iter() {
                scale.set_value((spec.get)(&fx));
            }
            fx_syncing.set(false);
        }
    };
    {
        let f = apply_fx_controls.clone();
        lut_drop.connect_selected_notify(move |_| f(Some("lut")));
        for (scale, spec) in fx_scales.iter() {
            let f = apply_fx_controls.clone();
            let key = spec.label;
            scale.connect_value_changed(move |_| f(Some(key)));
            // Double-click a slider to reset just that one.
            let click = gtk::GestureClick::new();
            let (sc, default) = (scale.clone(), spec.default);
            click.connect_pressed(move |_, n, _, _| if n == 2 { sc.set_value(default); });
            scale.add_controller(click);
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
        let fx_scales = fx_scales.clone();
        btn_fx_reset.connect_clicked(move |_| {
            fx_syncing.set(true);
            lut_drop.set_selected(Lut::None.index() as u32);
            for (scale, spec) in fx_scales.iter() {
                scale.set_value(spec.default);
            }
            fx_syncing.set(false);
            apply(None);
        });
    }

    // Transform: crop / rotate / flip
    let geometry_changed = {
        let state = state.clone();
        let fx_cache = fx_cache.clone();
        let show_frame = show_frame.clone();
        let refresh_meta = refresh_meta.clone();
        let tf_label = tf_label.clone();
        let src_dims = src_dims.clone();
        move || {
            fx_cache.borrow_mut().clear();
            show_frame();
            refresh_meta();
            let fx = state.lock().unwrap().fx;
            let (w, h) = src_dims.get();
            let mut parts = Vec::new();
            if let Some([_, _, cw, ch]) = fx.crop { parts.push(format!("crop {cw}×{ch}")); }
            if fx.rotation() != 0 { parts.push(format!("{}°", fx.rotation())); }
            if fx.flip_h { parts.push("flip H".into()); }
            if fx.flip_v { parts.push("flip V".into()); }
            if w > 0 && !parts.is_empty() {
                let (ow, oh) = fx.output_dims(w, h);
                parts.push(format!("→ {ow}×{oh}"));
            }
            tf_label.set_text(&parts.join("  •  "));
        }
    };
    let set_crop_mode = {
        let crop_mode = crop_mode.clone();
        let crop_sel = crop_sel.clone();
        let crop_area = crop_area.clone();
        let btn_crop = btn_crop.clone();
        let geometry_changed = geometry_changed.clone();
        move |on: bool| {
            crop_mode.set(on);
            crop_sel.set(None);
            btn_crop.set_label(if on { "Drag on image… [Esc]" } else { "Crop [X]" });
            geometry_changed();
            crop_area.queue_draw();
        }
    };
    {
        let state = state.clone();
        let crop_mode = crop_mode.clone();
        let crop_sel = crop_sel.clone();
        let src_dims = src_dims.clone();
        let out_dims = out_dims.clone();
        let overlays = overlays.clone();
        let overlay_cache = overlay_cache.clone();
        crop_area.set_draw_func(move |_, cr, w, h| {
            if !crop_mode.get() {
                let idx = state.lock().unwrap().current_idx;
                overlay_panel::draw(cr, &overlays.borrow(), &overlay_cache, out_dims.get(), idx, w as f64, h as f64);
                return;
            }
            let (iw, ih) = src_dims.get();
            if iw == 0 || ih == 0 { return; }
            let (iw, ih) = (iw as f64, ih as f64);
            let (ox, oy, s) = fit_rect(w as f64, h as f64, iw, ih);
            let sel = crop_sel.get().or_else(|| {
                state.lock().unwrap().fx.crop
                    .map(|[x, y, w, h]| [x as f64, y as f64, (x + w) as f64, (y + h) as f64])
            });
            let Some([x0, y0, x1, y1]) = sel else {
                // No selection yet: outline the image to show where to drag.
                cr.set_source_rgba(0.92, 0.32, 0.04, 0.9);
                cr.set_line_width(2.0);
                cr.set_dash(&[6.0, 4.0], 0.0);
                cr.rectangle(ox + 1.0, oy + 1.0, iw * s - 2.0, ih * s - 2.0);
                let _ = cr.stroke();
                return;
            };
            let (x0, x1) = (x0.min(x1), x0.max(x1));
            let (y0, y1) = (y0.min(y1), y0.max(y1));
            // Darken everything outside the selection.
            cr.set_fill_rule(gtk::cairo::FillRule::EvenOdd);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.6);
            cr.rectangle(ox, oy, iw * s, ih * s);
            cr.rectangle(ox + x0 * s, oy + y0 * s, (x1 - x0) * s, (y1 - y0) * s);
            let _ = cr.fill();
            cr.set_source_rgb(0.92, 0.32, 0.04);
            cr.set_line_width(2.0);
            cr.rectangle(ox + x0 * s, oy + y0 * s, (x1 - x0) * s, (y1 - y0) * s);
            let _ = cr.stroke();
        });
    }
    {
        // Widget coordinates → source pixel coordinates, clamped to the image.
        let to_img = {
            let crop_area = crop_area.clone();
            let src_dims = src_dims.clone();
            move |x: f64, y: f64| -> (f64, f64) {
                let (iw, ih) = src_dims.get();
                let (iw, ih) = (iw as f64, ih as f64);
                let (ox, oy, s) = fit_rect(crop_area.width() as f64, crop_area.height() as f64, iw, ih);
                if s <= 0.0 { return (0.0, 0.0); }
                (((x - ox) / s).clamp(0.0, iw), ((y - oy) / s).clamp(0.0, ih))
            }
        };
        let drag = gtk::GestureDrag::new();
        // Overlay being moved: (index, its x/y when the drag started).
        let ov_drag: Rc<Cell<Option<(usize, f64, f64)>>> = Rc::new(Cell::new(None));
        // Overlays before the move, recorded for undo only if something moved.
        let ov_before: Rc<RefCell<Option<OverlaySnap>>> = Rc::new(RefCell::new(None));
        {
            let (to_img, crop_sel, area) = (to_img.clone(), crop_sel.clone(), crop_area.clone());
            let crop_mode = crop_mode.clone();
            let (overlays, overlay_cache, out_dims) = (overlays.clone(), overlay_cache.clone(), out_dims.clone());
            let (state, ov_drag, sync) = (state.clone(), ov_drag.clone(), overlay_ui.sync.clone());
            let ov_before = ov_before.clone();
            let window = window.downgrade();
            drag.connect_drag_begin(move |_, x, y| {
                // Clicking the preview leaves any text field so shortcuts work again.
                if let Some(w) = window.upgrade() { GtkWindowExt::set_focus(&w, None::<&gtk::Widget>); }
                if !crop_mode.get() {
                    let idx = state.lock().unwrap().current_idx;
                    let hit = overlay_panel::hit_test(
                        &overlays.borrow(), &overlay_cache, out_dims.get(), idx,
                        (area.width() as f64, area.height() as f64), (x, y),
                    );
                    {
                        let mut ov = overlays.borrow_mut();
                        *ov_before.borrow_mut() = hit.map(|_| ov.snapshot());
                        ov.selected = hit;
                        ov_drag.set(hit.map(|i| (i, ov.items[i].x, ov.items[i].y)));
                    }
                    sync();
                    area.queue_draw();
                    return;
                }
                let (ix, iy) = to_img(x, y);
                crop_sel.set(Some([ix, iy, ix, iy]));
                area.queue_draw();
            });
        }
        {
            let (to_img, crop_sel, area) = (to_img.clone(), crop_sel.clone(), crop_area.clone());
            let crop_mode = crop_mode.clone();
            let (overlays, out_dims, ov_drag) = (overlays.clone(), out_dims.clone(), ov_drag.clone());
            drag.connect_drag_update(move |g, dx, dy| {
                if !crop_mode.get() {
                    let Some((i, x0, y0)) = ov_drag.get() else { return };
                    let (ow, oh) = out_dims.get();
                    let (_, _, s) = fit_rect(area.width() as f64, area.height() as f64, ow as f64, oh as f64);
                    if s <= 0.0 { return; }
                    if let Some(o) = overlays.borrow_mut().items.get_mut(i) {
                        o.x = (x0 + dx / (s * ow as f64)).clamp(0.0, 1.0);
                        o.y = (y0 + dy / (s * oh as f64)).clamp(0.0, 1.0);
                    }
                    area.queue_draw();
                    return;
                }
                if let Some((sx, sy)) = g.start_point() {
                    let (ax, ay) = to_img(sx, sy);
                    let (bx, by) = to_img(sx + dx, sy + dy);
                    crop_sel.set(Some([ax, ay, bx, by]));
                    area.queue_draw();
                }
            });
        }
        {
            let state = state.clone();
            let crop_sel = crop_sel.clone();
            let set_crop_mode = set_crop_mode.clone();
            let crop_mode = crop_mode.clone();
            let ov_drag = ov_drag.clone();
            let ov_before = ov_before.clone();
            let overlays = overlays.clone();
            drag.connect_drag_end(move |_, _, _| {
                if !crop_mode.get() {
                    let moved = ov_drag.take().is_some_and(|(i, x0, y0)| {
                        overlays.borrow().items.get(i).is_some_and(|o| o.x != x0 || o.y != y0)
                    });
                    if let (true, Some(before)) = (moved, ov_before.take()) {
                        state.lock().unwrap().history.push(Edit::Overlays(before), None);
                    }
                    return;
                }
                if let Some([x0, y0, x1, y1]) = crop_sel.get() {
                    let (x, y) = (x0.min(x1).round(), y0.min(y1).round());
                    let (w, h) = ((x0 - x1).abs().round(), (y0 - y1).abs().round());
                    if w >= 2.0 && h >= 2.0 {
                        let mut st = state.lock().unwrap();
                        let fx = FxParams { crop: Some([x as u32, y as u32, w as u32, h as u32]), ..st.fx };
                        st.set_fx(fx, None);
                    }
                }
                set_crop_mode(false);
            });
        }
        crop_area.add_controller(drag);
    }
    {
        let crop_mode = crop_mode.clone();
        let set_crop_mode = set_crop_mode.clone();
        btn_crop.connect_clicked(move |_| set_crop_mode(!crop_mode.get()));
    }
    let wire_geometry = |btn: &Button, f: fn(&mut FxParams)| {
        let state = state.clone();
        let geometry_changed = geometry_changed.clone();
        btn.connect_clicked(move |_| {
            let changed = {
                let mut st = state.lock().unwrap();
                let mut fx = st.fx;
                f(&mut fx);
                st.set_fx(fx, None)
            };
            if changed { geometry_changed(); }
        });
    };
    wire_geometry(&btn_crop_clear, |fx| fx.crop = None);
    wire_geometry(&btn_rotate, |fx| fx.rotate = (fx.rotate + 90) % 360);
    wire_geometry(&btn_flip_h, |fx| fx.flip_h = !fx.flip_h);
    wire_geometry(&btn_flip_v, |fx| fx.flip_v = !fx.flip_v);
    wire_geometry(&btn_tf_reset, |fx| {
        fx.crop = None;
        fx.rotate = 0;
        fx.flip_h = false;
        fx.flip_v = false;
    });

    // Undo / Redo — one history for frame edits, FX and overlays.
    let after_history = {
        let state = state.clone();
        let show_frame = show_frame.clone();
        let refresh_meta = refresh_meta.clone();
        let update_splits = update_splits.clone();
        let (seg_label, btn_del_seg) = (seg_label.clone(), btn_del_seg.clone());
        let sync_fx_widgets = sync_fx_widgets.clone();
        let geometry_changed = geometry_changed.clone();
        let overlay_sync = overlay_ui.sync.clone();
        let crop_area = crop_area.clone();
        move |kind: EditKind| {
            match kind {
                EditKind::Frames => {
                    update_splits();
                    refresh_seg_label(&state, &seg_label, &btn_del_seg);
                    show_frame();
                    refresh_meta();
                }
                EditKind::Fx => {
                    sync_fx_widgets();
                    geometry_changed(); // clears the FX cache, redraws, updates labels
                }
                EditKind::Overlays => overlay_sync(),
            }
            crop_area.queue_draw();
        }
    };
    for (btn, redo) in [(&btn_undo, false), (&btn_redo, true)] {
        let state = state.clone();
        let overlays = overlays.clone();
        let after_history = after_history.clone();
        btn.connect_clicked(move |_| {
            let kind = {
                let mut st = state.lock().unwrap();
                let mut ov = overlays.borrow_mut();
                if redo { st.redo(&mut ov) } else { st.undo(&mut ov) }
            };
            if let Some(kind) = kind { after_history(kind); }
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
        let btn_reverse_kh   = btn_reverse.clone();
        let btn_dup_kh       = btn_duplicate.clone();
        let btn_crop_kh      = btn_crop.clone();
        let btn_rotate_kh    = btn_rotate.clone();
        let btn_flip_h_kh    = btn_flip_h.clone();
        let btn_flip_v_kh    = btn_flip_v.clone();
        let crop_mode_kh     = crop_mode.clone();
        let set_crop_mode_kh = set_crop_mode.clone();
        let add_text_kh      = overlay_ui.btn_add_text.clone();
        let ov_delete_kh     = overlay_ui.btn_delete.clone();
        let ov_entry_kh      = overlay_ui.entry.clone();
        let window_kh        = window.downgrade();

        let key_ctrl = gtk::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            use gtk::gdk::{Key, ModifierType};
            let ctrl = mods.contains(ModifierType::CONTROL_MASK);

            // While typing in a text field (overlay text, spin buttons) keys go to
            // the field, not to shortcuts. Esc leaves the field.
            let typing_in = window_kh.upgrade()
                .filter(|w| GtkWindowExt::focus(w).is_some_and(|f| f.is::<gtk::Text>()));
            if let Some(win) = typing_in {
                if key == Key::Escape {
                    GtkWindowExt::set_focus(&win, None::<&gtk::Widget>);
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }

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
                    let cur = Lut::from_index(lut_drop_kh.selected() as usize);
                    let shift = mods.contains(ModifierType::SHIFT_MASK);
                    let lut = if shift { cur.prev() } else { cur.next() };
                    lut_drop_kh.set_selected(lut.index() as u32);
                    glib::Propagation::Stop
                }

                // ── Text & stickers ───────────────────────────────────
                Key::a | Key::A if !ctrl => {
                    // Add a caption and put the cursor in its text field to type.
                    add_text_kh.emit_clicked();
                    ov_entry_kh.grab_focus();
                    ov_entry_kh.select_region(0, -1);
                    glib::Propagation::Stop
                }
                Key::Delete | Key::KP_Delete => { ov_delete_kh.emit_clicked(); glib::Propagation::Stop }

                // ── Transform ─────────────────────────────────────────
                Key::x | Key::X if !ctrl => { btn_crop_kh.emit_clicked(); glib::Propagation::Stop }
                Key::Escape if crop_mode_kh.get() => { set_crop_mode_kh(false); glib::Propagation::Stop }
                Key::r | Key::R if !ctrl => { btn_rotate_kh.emit_clicked(); glib::Propagation::Stop }
                Key::h | Key::H if !ctrl => { btn_flip_h_kh.emit_clicked(); glib::Propagation::Stop }
                Key::u | Key::U if !ctrl => { btn_flip_v_kh.emit_clicked(); glib::Propagation::Stop }
                Key::f | Key::F if !ctrl => { fx_toggle_kh.emit_clicked(); glib::Propagation::Stop }
                Key::v | Key::V if !ctrl => { fx_reset_kh.emit_clicked();  glib::Propagation::Stop }

                // ── Frame tools ───────────────────────────────────────
                Key::_1 if !ctrl => { btn_trim_left_kh.emit_clicked();  glib::Propagation::Stop }
                Key::_2 if !ctrl => { btn_trim_right_kh.emit_clicked(); glib::Propagation::Stop }
                Key::_3 if !ctrl => { btn_delete_kh.emit_clicked();     glib::Propagation::Stop }
                Key::_4 if !ctrl => { btn_halve_kh.emit_clicked();      glib::Propagation::Stop }
                Key::_5 if !ctrl => { btn_append_kh.emit_clicked();     glib::Propagation::Stop }
                Key::_6 if !ctrl => { btn_reset_kh.emit_clicked();      glib::Propagation::Stop }
                Key::_7 if !ctrl => { btn_reverse_kh.emit_clicked();    glib::Propagation::Stop }
                Key::_8 if !ctrl => { btn_dup_kh.emit_clicked();        glib::Propagation::Stop }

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
            overlay_cache.clear();
            overlays.borrow_mut().items.clear();
            let mut st = state.lock().unwrap();
            st.current_frames.clear();
            st.loaded_frames.clear();
            st.history.clear();
            glib::Propagation::Proceed
        });
    }

    window.present();
}

// =================== EXPORT SECTIONS ===================

fn build_gif_export(
    state: &Arc<Mutex<PreviewState>>,
    overlays: &overlay_panel::Shared,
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
    let overlays = overlays.clone();
    let parent = parent.clone();
    let delay_spin_c = delay_spin.clone();
    let width_spin_c = width_spin.clone();
    let fps_cap_spin_c = fps_cap_spin.clone();
    save_btn.connect_clicked(move |btn| {
        let (frames, speed, render) = export_inputs(&state, &overlays);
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
                            crate::export::make_gif(&frames, &path, delay_ms, max_width, fps_cap, speed, render, step_enc)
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
    overlays: &overlay_panel::Shared,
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
    let overlays = overlays.clone();
    let parent = parent.clone();
    let delay_spin_c = delay_spin.clone();
    let width_spin_c = width_spin.clone();
    save_btn.connect_clicked(move |btn| {
        let (frames, speed, render) = export_inputs(&state, &overlays);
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
                            crate::export::make_webp(&frames, &path, delay_ms, max_width, speed, render, step_enc)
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

/// Frames, speed, effects and rasterised overlays to hand to an export job.
fn export_inputs(
    state: &Arc<Mutex<PreviewState>>,
    overlays: &overlay_panel::Shared,
) -> (Vec<PathBuf>, f64, crate::export::Render) {
    let (frames, speed, fx) = {
        let st = state.lock().unwrap();
        (st.current_frames.clone(), st.speed, st.effective_fx())
    };
    let out = frames.first()
        .and_then(|p| image::image_dimensions(p).ok())
        .map(|(w, h)| fx.output_dims(w, h));
    let rasters = out
        .map(|(w, h)| overlay_panel::rasters_for_export(&overlays.borrow(), w, h))
        .unwrap_or_default();
    (frames, speed, crate::export::Render { fx, overlays: rasters })
}

fn speed_text(speed: f64) -> String {
    let s = format!("{speed:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{s}×")
}

/// A row of controls that wraps onto extra lines when the window is too narrow.
pub(super) fn flow_row() -> gtk::FlowBox {
    let row = gtk::FlowBox::new();
    row.set_selection_mode(gtk::SelectionMode::None);
    row.set_homogeneous(false);
    row.set_max_children_per_line(32);
    row.set_column_spacing(4);
    row.set_row_spacing(4);
    // Note: no set_can_focus(false) here — in GTK4 that also blocks focus for
    // every descendant, so text fields and spin buttons couldn't be typed into.
    row.set_valign(gtk::Align::Start);
    row
}

/// Labelled horizontal slider for the Color FX panel.
pub(super) fn fx_slider(label: &str, min: f64, max: f64, value: f64) -> (GtkBox, Scale) {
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
    let lbl = Label::new(Some(label));
    lbl.set_width_chars(12);
    lbl.set_xalign(0.0);
    bx.append(&lbl);
    bx.append(&scale);
    (bx, scale)
}

/// Read a cached frame texture back as RGBA, run the FX pipeline, and upload the result.
fn apply_fx_texture(base: &gtk::gdk::Texture, fx: &FxParams, seed: u64) -> gtk::gdk::Texture {
    let mut dl = gtk::gdk::TextureDownloader::new(base);
    dl.set_format(gtk::gdk::MemoryFormat::R8g8b8a8);
    let (bytes, stride) = dl.download_bytes();
    let (w, h) = (base.width() as u32, base.height() as u32);
    let row = w as usize * 4;
    let pixels: Vec<u8> = if stride == row {
        bytes.to_vec()
    } else {
        bytes.chunks(stride).take(h as usize).flat_map(|r| &r[..row]).copied().collect()
    };
    let img = image::RgbaImage::from_raw(w, h, pixels).expect("texture size mismatch");
    let out = fx.compile().process(img, seed);
    let (ow, oh) = out.dimensions();
    gtk::gdk::MemoryTexture::new(
        ow as i32, oh as i32,
        gtk::gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from_owned(out.into_raw()),
        ow as usize * 4,
    ).upcast()
}

/// Where a `iw`×`ih` image lands inside a `aw`×`ah` widget with contain-fit:
/// returns (x offset, y offset, scale).
pub(super) fn fit_rect(aw: f64, ah: f64, iw: f64, ih: f64) -> (f64, f64, f64) {
    if iw <= 0.0 || ih <= 0.0 { return (0.0, 0.0, 0.0); }
    let s = (aw / iw).min(ah / ih);
    ((aw - iw * s) / 2.0, (ah - ih * s) / 2.0, s)
}

/// One Color FX slider: label, range, default, and how it writes into FxParams.
struct FxSliderSpec {
    label: &'static str,
    min: f64,
    max: f64,
    default: f64,
    get: fn(&FxParams) -> f64,
    set: fn(&mut FxParams, f64),
}

const fn spec(
    label: &'static str, min: f64, max: f64, default: f64,
    get: fn(&FxParams) -> f64, set: fn(&mut FxParams, f64),
) -> FxSliderSpec {
    FxSliderSpec { label, min, max, default, get, set }
}

/// Slider groups in the Color FX panel. The untitled group joins the LUT row.
const FX_GROUPS: &[(&str, &[FxSliderSpec])] = &[
    ("", &[
        spec("LUT %", 0.0, 100.0, 100.0, |p| p.intensity as f64, |p, v| p.intensity = v as f32),
    ]),
    ("Adjust", &[
        spec("Brightness", -100.0, 100.0, 0.0, |p| p.brightness as f64, |p, v| p.brightness = v.round() as i32),
        spec("Contrast",   -100.0, 100.0, 0.0, |p| p.contrast as f64, |p, v| p.contrast = v.round() as i32),
        spec("Saturation %",  0.0, 200.0, 100.0, |p| p.saturation as f64, |p, v| p.saturation = v.round() as i32),
        spec("Hue °",      -180.0, 180.0, 0.0, |p| p.hue as f64, |p, v| p.hue = v.round() as i32),
        spec("Temp",       -100.0, 100.0, 0.0, |p| p.temperature as f64, |p, v| p.temperature = v.round() as i32),
    ]),
    ("Channels", &[
        spec("R", -255.0, 255.0, 0.0, |p| p.r as f64, |p, v| p.r = v.round() as i32),
        spec("G", -255.0, 255.0, 0.0, |p| p.g as f64, |p, v| p.g = v.round() as i32),
        spec("B", -255.0, 255.0, 0.0, |p| p.b as f64, |p, v| p.b = v.round() as i32),
        spec("A %", 0.0, 100.0, 100.0, |p| p.alpha as f64, |p, v| p.alpha = v.round() as i32),
        spec("RGB split px", 0.0, 40.0, 0.0, |p| p.split as f64, |p, v| p.split = v.round() as u32),
    ]),
    ("Stylize", &[
        spec("Vignette", 0.0, 100.0, 0.0, |p| p.vignette as f64, |p, v| p.vignette = v.round() as i32),
        spec("Grain",    0.0, 100.0, 0.0, |p| p.grain as f64, |p, v| p.grain = v.round() as i32),
        spec("Posterize", 0.0, 16.0, 0.0, |p| p.posterize as f64, |p, v| p.posterize = v.round() as u32),
        spec("Pixelate px", 0.0, 64.0, 0.0, |p| p.pixelate as f64, |p, v| p.pixelate = v.round() as u32),
    ]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_defaults_match_fx_defaults() {
        let mut fx = FxParams::default();
        for (_, specs) in FX_GROUPS {
            for spec in specs.iter() {
                (spec.set)(&mut fx, spec.default);
            }
        }
        assert_eq!(fx, FxParams::default());
    }

    fn state(n: usize) -> PreviewState {
        PreviewState::new((0..n).map(|i| PathBuf::from(format!("{i}"))).collect())
    }

    #[test]
    fn reverse_flips_frames_splits_and_position() {
        let mut st = state(5);
        st.splits = vec![2];
        st.current_idx = 1;
        st.reverse();
        let names: Vec<_> = st.current_frames.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["4", "3", "2", "1", "0"]);
        assert_eq!(st.splits, vec![3]);
        assert_eq!(st.current_idx, 3);
        assert_eq!(st.undo(&mut Default::default()), Some(EditKind::Frames));
        assert_eq!(st.current_frames[0], PathBuf::from("0"));
    }

    #[test]
    fn undo_walks_back_through_frames_fx_and_overlays_in_order() {
        use crate::overlay::Overlay;
        let mut st = state(4);
        let mut ov = overlay_panel::Overlays::default();

        // 1. frame edit
        st.current_idx = 3;
        st.delete_current();
        // 2. FX edit
        st.set_fx(FxParams { lut: Lut::Noir, ..st.fx }, None);
        // 3. overlay edit (as the panel does it: record, then change)
        st.history.push(Edit::Overlays(ov.snapshot()), None);
        ov.items.push(Overlay::text(1, "hi"));
        ov.selected = Some(0);
        // 4. crop (stored with FX)
        st.set_fx(FxParams { crop: Some([0, 0, 2, 2]), ..st.fx }, None);

        assert_eq!(st.undo(&mut ov), Some(EditKind::Fx));
        assert_eq!(st.fx.crop, None);
        assert_eq!(st.fx.lut, Lut::Noir);
        assert_eq!(st.undo(&mut ov), Some(EditKind::Overlays));
        assert!(ov.items.is_empty() && ov.selected.is_none());
        assert_eq!(st.undo(&mut ov), Some(EditKind::Fx));
        assert_eq!(st.fx.lut, Lut::None);
        assert_eq!(st.undo(&mut ov), Some(EditKind::Frames));
        assert_eq!(st.current_frames.len(), 4);
        assert_eq!(st.undo(&mut ov), None);

        // and forward again
        assert_eq!(st.redo(&mut ov), Some(EditKind::Frames));
        assert_eq!(st.current_frames.len(), 3);
        assert_eq!(st.redo(&mut ov), Some(EditKind::Fx));
        assert_eq!(st.redo(&mut ov), Some(EditKind::Overlays));
        assert_eq!(ov.items.len(), 1);
        assert_eq!(ov.selected, Some(0));
        assert_eq!(st.redo(&mut ov), Some(EditKind::Fx));
        assert_eq!(st.fx.crop, Some([0, 0, 2, 2]));
        assert_eq!(st.redo(&mut ov), None);
    }

    #[test]
    fn slider_drag_is_one_undo_step() {
        let mut st = state(2);
        let mut ov = overlay_panel::Overlays::default();
        for v in [10, 20, 30, 40] {
            st.set_fx(FxParams { brightness: v, ..st.fx }, Some("Brightness"));
        }
        st.set_fx(FxParams { contrast: 5, ..st.fx }, Some("Contrast"));
        st.undo(&mut ov);
        assert_eq!((st.fx.brightness, st.fx.contrast), (40, 0));
        st.undo(&mut ov);
        assert_eq!(st.fx.brightness, 0);
        assert_eq!(st.undo(&mut ov), None);
    }

    #[test]
    fn unchanged_fx_records_nothing() {
        let mut st = state(2);
        assert!(!st.set_fx(st.fx, None));
        assert_eq!(st.undo(&mut Default::default()), None);
    }

    #[test]
    fn slider_getters_match_setters() {
        let mut fx = FxParams::default();
        for (_, specs) in FX_GROUPS {
            for (i, spec) in specs.iter().enumerate() {
                let v = (spec.min + (spec.max - spec.min) * (0.3 + 0.1 * i as f64)).round();
                (spec.set)(&mut fx, v);
                assert_eq!((spec.get)(&fx), v, "{}", spec.label);
            }
        }
    }

    #[test]
    fn duplicate_extends_hold() {
        let mut st = state(3);
        st.splits = vec![2];
        st.current_idx = 1;
        st.duplicate_current();
        st.duplicate_current();
        let names: Vec<_> = st.current_frames.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["0", "1", "1", "1", "2"]);
        assert_eq!(st.current_idx, 3);
        assert_eq!(st.splits, vec![4]);
    }
}
