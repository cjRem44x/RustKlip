use gtk::prelude::*;
use gtk::{
    Adjustment, Box as GtkBox, Button, FileDialog, Frame, Label, Orientation,
    Picture, ProgressBar, Scale, ScrolledWindow, SpinButton, Window,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;

/// A snapshot of undoable state (frames, splits, cursor).
type Snapshot = (Vec<PathBuf>, Vec<usize>, usize);

struct PreviewState {
    loaded_frames: Vec<PathBuf>,
    current_frames: Vec<PathBuf>,
    current_idx: usize,
    playing: bool,
    /// Sorted frame indices where a new segment begins (never contains 0 or n).
    splits: Vec<usize>,
    history: Vec<Snapshot>,
    future: Vec<Snapshot>,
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
        }
    }

    // --- Undo / redo ---

    fn snapshot(&self) -> Snapshot {
        (self.current_frames.clone(), self.splits.clone(), self.current_idx)
    }

    /// Call before any mutation so the change is undoable.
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

    // --- Frame operations (all push history before mutating) ---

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

    /// Append a reversed copy of `current_frames` to itself — makes a seamless ping-pong loop.
    fn append_reverse(&mut self) {
        if self.current_frames.is_empty() { return; }
        self.push_history();
        let rev: Vec<PathBuf> = self.current_frames.iter().rev().cloned().collect();
        self.current_frames.extend(rev);
        // splits are in the first half and remain valid; nothing to adjust
    }

    fn step(&mut self, delta: isize) {
        let n = self.current_frames.len() as isize;
        if n == 0 { return; }
        self.current_idx = ((self.current_idx as isize + delta).rem_euclid(n)) as usize;
    }

    // --- Split / segment operations ---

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

    /// Jump to the start of the next segment (wraps to segment 0 if already in the last).
    fn next_segment(&mut self) {
        let next = self.splits.iter().find(|&&s| s > self.current_idx).copied();
        self.current_idx = next.unwrap_or(0);
    }

    /// (start_inclusive, end_exclusive) of the segment that contains current_idx.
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

    /// Returns (start, end_exclusive) for every segment, in order.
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

/// Open a preview window for `dir`.
/// `recording_fps` is used to set the default GIF delay (1000/fps ms).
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
    let texture_cache: Rc<RefCell<HashMap<PathBuf, gtk::gdk::Texture>>> =
        Rc::new(RefCell::new(HashMap::new()));

    let window = Window::builder()
        .title("Preview")
        .default_width(640)
        .default_height(760)
        .build();

    let root = GtkBox::new(Orientation::Vertical, 0);

    // --- Widgets that show_frame needs (created before the closure) ---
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

    // Segment colour strip — a thin DrawingArea just below the scrubber.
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

    let frame_label = Label::new(Some(&format!("1 / {total}")));
    let scrubber_updating = Rc::new(Cell::new(false));

    // --- show_frame: defined early so the splicer can also use it ---
    let show_frame = {
        let state = state.clone();
        let picture = picture.clone();
        let scrubber_adj = scrubber_adj.clone();
        let frame_label = frame_label.clone();
        let scrubber_updating = scrubber_updating.clone();
        let texture_cache = texture_cache.clone();
        let seg_strip = seg_strip.clone();
        move || {
            let (n, idx, path) = {
                let st = state.lock().unwrap();
                let n = st.current_frames.len();
                let idx = st.current_idx;
                let path = st.current_frames.get(idx).cloned();
                (n, idx, path)
            };
            scrubber_updating.set(true);
            scrubber_adj.set_upper(n as f64 + 1.0);
            scrubber_adj.set_value(idx as f64 + 1.0);
            scrubber_updating.set(false);
            frame_label.set_text(&format!("{} / {n}", idx + 1));
            if let Some(ref path) = path {
                let cache = texture_cache.borrow();
                if let Some(tex) = cache.get(path) {
                    picture.set_paintable(Some(tex.upcast_ref::<gtk::gdk::Paintable>()));
                } else {
                    picture.set_filename(Some(path));
                }
            }
            seg_strip.queue_draw(); // update highlighted segment
        }
    };

    let refresh_meta = {
        let state = state.clone();
        let meta_label = meta_label.clone();
        move || {
            let frames: Vec<PathBuf> = state.lock().unwrap().current_frames.clone();
            let n = frames.len();
            let meta_label = meta_label.clone();
            glib::spawn_future_local(async move {
                let size: u64 = tokio::task::spawn_blocking(move || {
                    frames.iter()
                        .filter_map(|p| std::fs::metadata(p).ok())
                        .map(|m| m.len())
                        .sum::<u64>()
                }).await.unwrap_or(0);
                let dur = n as f64 / 30.0;
                meta_label.set_text(&format!("{n} frames  •  {dur:.1}s  •  {}", human_size(size)));
            });
        }
    };

    // --- Segment strip draw function ---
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
                    cr.set_source_rgb(0.25, 0.55, 1.0); // active — bright blue
                } else {
                    cr.set_source_rgb(0.35, 0.35, 0.35); // inactive — dim grey
                }
                cr.rectangle(x, 0.0, sw, h);
                let _ = cr.fill();
                // White divider at left edge of every non-first segment
                if start > 0 {
                    cr.set_source_rgb(1.0, 1.0, 1.0);
                    cr.rectangle(x, 0.0, 2.0, h);
                    let _ = cr.fill();
                }
            }
        });
    }

    // update_splits: refreshes scrubber tick marks + redraws the strip.
    // Call after any change to state.splits.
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

    // --- Playback controls ---
    let playback_box = GtkBox::new(Orientation::Horizontal, 4);
    playback_box.set_margin_top(4);
    playback_box.set_margin_bottom(4);
    playback_box.set_margin_start(8);
    playback_box.set_margin_end(8);
    playback_box.set_halign(gtk::Align::Center);

    let btn_prev  = Button::with_label("◀");
    let btn_play  = Button::with_label("▶ Play");
    let btn_next  = Button::with_label("▶");

    playback_box.append(&btn_prev);
    playback_box.append(&btn_play);
    playback_box.append(&btn_next);
    playback_box.append(&frame_label);

    // --- Frame tools ---
    let tools_frame = Frame::new(None);
    let tools_vbox = GtkBox::new(Orientation::Vertical, 2);
    tools_vbox.set_margin_top(4); tools_vbox.set_margin_bottom(4);
    tools_vbox.set_margin_start(8); tools_vbox.set_margin_end(8);

    let tools_row1 = GtkBox::new(Orientation::Horizontal, 4);
    let btn_trim_left     = Button::with_label("Trim left of");
    let btn_trim_right    = Button::with_label("Trim right of");
    let btn_delete        = Button::with_label("Delete frame");
    let btn_halve         = Button::with_label("Halve frames");
    let btn_append_rev    = Button::with_label("Append Reverse");
    let btn_reset         = Button::with_label("Reset cuts");
    for b in [&btn_trim_left, &btn_trim_right, &btn_delete, &btn_halve, &btn_append_rev, &btn_reset] {
        tools_row1.append(b);
    }

    let tools_row2 = GtkBox::new(Orientation::Horizontal, 4);
    let btn_undo = Button::with_label("Undo (Ctrl+Z)");
    let btn_redo = Button::with_label("Redo (Ctrl+Y)");
    tools_row2.append(&btn_undo);
    tools_row2.append(&btn_redo);

    tools_vbox.append(&tools_row1);
    tools_vbox.append(&tools_row2);
    tools_frame.set_child(Some(&tools_vbox));

    // --- Splicer section ---
    let splicer_frame = Frame::builder().label("Splicer").build();
    let splice_hbox = GtkBox::new(Orientation::Horizontal, 4);
    splice_hbox.set_margin_top(6); splice_hbox.set_margin_bottom(6);
    splice_hbox.set_margin_start(8); splice_hbox.set_margin_end(8);

    let btn_split        = Button::with_label("Split here");
    let btn_next_seg     = Button::with_label("Next segment [Tab]");
    let btn_del_seg      = Button::with_label("Delete segment");
    btn_del_seg.set_sensitive(false); // enabled only when ≥2 segments exist
    let btn_clear_splits = Button::with_label("Clear splits");
    let seg_label        = Label::new(Some("No splits"));
    seg_label.set_hexpand(true);
    seg_label.set_halign(gtk::Align::Center);

    splice_hbox.append(&btn_split);
    splice_hbox.append(&btn_next_seg);
    splice_hbox.append(&btn_del_seg);
    splice_hbox.append(&btn_clear_splits);
    splice_hbox.append(&seg_label);
    splicer_frame.set_child(Some(&splice_hbox));

    // --- Export sections ---
    let gif_section  = build_gif_export(&state, &window, recording_fps);
    let mp4_section  = build_mp4_export(&state, &window);
    let webp_section = build_webp_export(&state, &window);

    // --- Assemble layout ---
    root.append(&scroll);
    root.append(&scrubber);
    root.append(&seg_strip);
    root.append(&meta_label);
    root.append(&playback_box);
    root.append(&tools_frame);
    root.append(&splicer_frame);
    root.append(&gif_section);
    root.append(&mp4_section);
    root.append(&webp_section);

    let overlay = gtk::Overlay::new();
    crate::ui::fire::attach(&overlay);
    overlay.add_overlay(&root);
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

    // ◀ / ▶ step buttons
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

    // Play / Pause
    {
        let state = state.clone();
        let show_frame = show_frame.clone();
        let btn_play = btn_play.clone();
        btn_play.connect_clicked(move |btn| {
            let already_playing = {
                let mut st = state.lock().unwrap();
                if st.playing { st.playing = false; true }
                else          { st.playing = true;  false }
            };
            if already_playing { btn.set_label("▶ Play"); return; }
            btn.set_label("⏸ Pause");

            let state = state.clone();
            let show_frame = show_frame.clone();
            let btn = btn.clone();
            glib::timeout_add_local(Duration::from_millis(33), move || {
                let action = {
                    let mut st = state.lock().unwrap();
                    if !st.playing { return glib::ControlFlow::Break; }
                    let n = st.current_frames.len();
                    if n == 0 { st.playing = false; return glib::ControlFlow::Break; }
                    let next = st.current_idx + 1;
                    if next >= n { st.playing = false; "stop" }
                    else         { st.current_idx = next; "continue" }
                };
                show_frame();
                if action == "stop" { btn.set_label("▶ Play"); glib::ControlFlow::Break }
                else                { glib::ControlFlow::Continue }
            });
        });
    }

    // Frame tools — also refresh splits in case trim adjusted them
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

    // Splicer buttons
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
        let u = update_splits.clone();
        let l = seg_label.clone();
        let d = btn_del_seg.clone();
        btn_split.connect_clicked(move |_| {
            state.lock().unwrap().add_split();
            u();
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
        let u = update_splits.clone();
        let l = seg_label.clone();
        let d = btn_del_seg.clone();
        btn_clear_splits.connect_clicked(move |_| {
            state.lock().unwrap().clear_splits();
            u();
            refresh_seg_label(&state, &l, &d);
        });
    }

    // Keyboard shortcuts
    {
        let state = state.clone();
        let show_frame = show_frame.clone();
        let btn_play = btn_play.clone();
        let key_ctrl = gtk::EventControllerKey::new();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            use gtk::gdk::{Key, ModifierType};
            let ctrl = mods.contains(ModifierType::CONTROL_MASK);
            match key {
                Key::z if ctrl => { btn_undo.emit_clicked(); glib::Propagation::Stop }
                Key::y if ctrl => { btn_redo.emit_clicked(); glib::Propagation::Stop }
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
                Key::space => {
                    btn_play.emit_clicked();
                    glib::Propagation::Stop
                }
                Key::Tab => {
                    btn_next_seg.emit_clicked();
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

    // Preload all frames as GPU textures in the background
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

    // Proper temp-dir cleanup: GTK4 hides windows on close rather than
    // destroying them, so connect_destroy doesn't fire during normal use.
    let keep_cell = Rc::new(RefCell::new(Some(_keep_alive)));
    window.connect_close_request(move |_win| {
        keep_cell.borrow_mut().take();
        glib::Propagation::Proceed
    });

    window.present();
}

// =================== EXPORT SECTIONS ===================

fn build_gif_export(
    state: &Arc<Mutex<PreviewState>>,
    parent: &Window,
    recording_fps: u32,
) -> Frame {
    let export_frame = Frame::builder().label("Encode GIF").build();
    let vbox = GtkBox::new(Orientation::Vertical, 4);
    vbox.set_margin_top(8); vbox.set_margin_bottom(8);
    vbox.set_margin_start(8); vbox.set_margin_end(8);

    let hbox = GtkBox::new(Orientation::Horizontal, 4);
    let save_btn = Button::with_label("Save GIF…");

    let delay_vbox = GtkBox::new(Orientation::Vertical, 2);
    let default_ms = (1000 / recording_fps.max(1)) as f64;
    let delay_adj = Adjustment::new(default_ms, 16.0, 5000.0, 1.0, 10.0, 0.0);
    let delay_spin = SpinButton::new(Some(&delay_adj), 1.0, 0);
    delay_vbox.append(&delay_spin);
    delay_vbox.append(&Label::new(Some("Delay (ms)")));

    hbox.append(&save_btn);
    hbox.append(&delay_vbox);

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
    save_btn.connect_clicked(move |btn| {
        let frames = current_frames(&state);
        let delay_ms = delay_spin.value() as u32;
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
                            crate::export::make_gif(&frames, &path, delay_ms, step_enc)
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
    export_frame
}

fn build_mp4_export(state: &Arc<Mutex<PreviewState>>, parent: &Window) -> Frame {
    let export_frame = Frame::builder().label("Encode video").build();
    let vbox = GtkBox::new(Orientation::Vertical, 4);
    vbox.set_margin_top(8); vbox.set_margin_bottom(8);
    vbox.set_margin_start(8); vbox.set_margin_end(8);

    let hbox = GtkBox::new(Orientation::Horizontal, 4);
    let save_btn = Button::with_label("Save MP4…");

    let fps_vbox = GtkBox::new(Orientation::Vertical, 2);
    let fps_adj = Adjustment::new(30.0, 1.0, 120.0, 1.0, 1.0, 0.0);
    let fps_spin = SpinButton::new(Some(&fps_adj), 1.0, 0);
    fps_vbox.append(&fps_spin);
    fps_vbox.append(&Label::new(Some("Framerate")));

    let loop_vbox = GtkBox::new(Orientation::Vertical, 2);
    let loop_adj = Adjustment::new(1.0, 1.0, 100.0, 1.0, 1.0, 0.0);
    let loop_spin = SpinButton::new(Some(&loop_adj), 1.0, 0);
    loop_vbox.append(&loop_spin);
    loop_vbox.append(&Label::new(Some("Loop")));

    hbox.append(&save_btn);
    hbox.append(&fps_vbox);
    hbox.append(&loop_vbox);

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
    save_btn.connect_clicked(move |btn| {
        let frames = current_frames(&state);
        let framerate = fps_spin.value() as u32;
        let loop_count = loop_spin.value() as u32;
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
                            crate::export::make_mp4(&frames, &path, framerate, loop_count, step_enc)
                        }).await;
                        done.set(true);
                        match res {
                            Ok(Ok(())) => sl2.set_text("Done"),
                            Ok(Err(e)) => { eprintln!("MP4 export failed: {e:?}"); sl2.set_text(&format!("Error: {e}")); }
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
    export_frame
}

fn build_webp_export(state: &Arc<Mutex<PreviewState>>, parent: &Window) -> Frame {
    let export_frame = Frame::builder().label("Encode WebP").build();
    let vbox = GtkBox::new(Orientation::Vertical, 4);
    vbox.set_margin_top(8); vbox.set_margin_bottom(8);
    vbox.set_margin_start(8); vbox.set_margin_end(8);

    let hbox = GtkBox::new(Orientation::Horizontal, 4);
    let save_btn = Button::with_label("Save WebP…");

    let fps_vbox = GtkBox::new(Orientation::Vertical, 2);
    let fps_adj = Adjustment::new(30.0, 1.0, 120.0, 1.0, 1.0, 0.0);
    let fps_spin = SpinButton::new(Some(&fps_adj), 1.0, 0);
    fps_vbox.append(&fps_spin);
    fps_vbox.append(&Label::new(Some("Framerate")));

    hbox.append(&save_btn);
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
    save_btn.connect_clicked(move |btn| {
        let frames = current_frames(&state);
        let framerate = fps_spin.value() as u32;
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
                            crate::export::make_webp(&frames, &path, framerate, step_enc)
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
    export_frame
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

fn current_frames(state: &Arc<Mutex<PreviewState>>) -> Vec<PathBuf> {
    state.lock().unwrap().current_frames.clone()
}
