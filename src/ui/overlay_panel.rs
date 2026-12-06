//! "Text & Stickers" panel, plus drawing and hit-testing overlays on the preview.

use crate::overlay::{self, Overlay, OverlayKind, Raster};
use gtk::prelude::*;
use gtk::{cairo, gdk, pango, Box as GtkBox, Button, DropDown, Frame, Label, Orientation, Scale};
use image::RgbaImage;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use super::preview_window::{fit_rect, flow_row, fx_slider};

/// One-click emoji stickers.
const EMOJIS: [&str; 16] = [
    "😂", "🔥", "💯", "❤️", "👍", "😎", "✨", "💀",
    "🎉", "👀", "😭", "🤯", "🙏", "⭐", "💥", "➡️",
];

#[derive(Default)]
pub struct Overlays {
    pub items: Vec<Overlay>,
    pub selected: Option<usize>,
    next_id: u64,
}

impl Overlays {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn add(&mut self, o: Overlay) {
        self.items.push(o);
        self.selected = Some(self.items.len() - 1);
    }

    /// Everything undo needs to restore (sticker images are shared, so this is cheap).
    pub fn snapshot(&self) -> OverlaySnap {
        (self.items.clone(), self.selected)
    }

    /// Restore a snapshot, returning the state it replaced.
    pub fn restore(&mut self, snap: OverlaySnap) -> OverlaySnap {
        let before = self.snapshot();
        (self.items, self.selected) = snap;
        self.selected = self.selected.filter(|&i| i < self.items.len());
        before
    }

    pub fn selected_mut(&mut self) -> Option<&mut Overlay> {
        self.selected.and_then(|i| self.items.get_mut(i))
    }

    fn selected(&self) -> Option<&Overlay> {
        self.selected.and_then(|i| self.items.get(i))
    }
}

pub type Shared = Rc<RefCell<Overlays>>;
pub type OverlaySnap = (Vec<Overlay>, Option<usize>);

/// Called with an optional coalescing key just *before* an overlay edit, so
/// the caller can record the current overlays for undo.
pub type RecordFn = Rc<dyn Fn(Option<String>)>;

/// Rasterised overlays for the preview, keyed by overlay id. Moving an overlay
/// doesn't touch its raster, so dragging stays cheap.
#[derive(Default)]
pub struct RasterCache(RefCell<HashMap<u64, Cached>>);

struct Cached {
    rev: u64,
    out: (u32, u32),
    sizes: Vec<(u32, u32)>,
    surfaces: Vec<cairo::ImageSurface>,
}

impl RasterCache {
    /// Surface and size of overlay `o` on timeline frame `idx`, rendering if stale.
    fn get(&self, o: &Overlay, out: (u32, u32), idx: usize) -> Option<(cairo::ImageSurface, (u32, u32))> {
        let mut map = self.0.borrow_mut();
        let fresh = map.get(&o.id).is_some_and(|c| c.rev == o.rev && c.out == out);
        if !fresh {
            let frames: Vec<RgbaImage> = o.rasterize(out.1);
            map.insert(o.id, Cached {
                rev: o.rev,
                out,
                sizes: frames.iter().map(|f| f.dimensions()).collect(),
                surfaces: frames.iter().filter_map(overlay::rgba_to_surface).collect(),
            });
        }
        let c = map.get(&o.id)?;
        let i = overlay::sticker_frame(o.start, c.surfaces.len(), idx);
        Some((c.surfaces.get(i)?.clone(), *c.sizes.get(i)?))
    }

    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }
}

/// Bounding box of overlay `o` in output pixels.
fn bbox(o: &Overlay, size: (u32, u32), out: (u32, u32)) -> (f64, f64, f64, f64) {
    let (x, y) = o.place(size.0, size.1, out.0, out.1);
    (x as f64, y as f64, size.0 as f64, size.1 as f64)
}

/// Draw every overlay visible on frame `idx` into a widget of `aw`×`ah`
/// that shows an `out`-sized frame with contain-fit.
pub fn draw(cr: &cairo::Context, ov: &Overlays, cache: &RasterCache, out: (u32, u32), idx: usize, aw: f64, ah: f64) {
    if out.0 == 0 || out.1 == 0 { return; }
    let (ox, oy, s) = fit_rect(aw, ah, out.0 as f64, out.1 as f64);
    for (i, o) in ov.items.iter().enumerate() {
        let selected = ov.selected == Some(i);
        let visible = o.visible_at(idx);
        if !visible && !selected { continue; }
        let Some((surface, size)) = cache.get(o, out, idx) else { continue };
        let (x, y, w, h) = bbox(o, size, out);
        if visible {
            cr.save().ok();
            cr.translate(ox + x * s, oy + y * s);
            cr.scale(s, s);
            let _ = cr.set_source_surface(&surface, 0.0, 0.0);
            cr.source().set_filter(cairo::Filter::Good);
            let _ = cr.paint();
            cr.restore().ok();
        }
        if selected {
            // Dashed box; fainter when the overlay is hidden on this frame.
            cr.set_source_rgba(0.92, 0.32, 0.04, if visible { 0.95 } else { 0.4 });
            cr.set_line_width(1.5);
            cr.set_dash(&[5.0, 3.0], 0.0);
            cr.rectangle(ox + x * s - 2.0, oy + y * s - 2.0, w * s + 4.0, h * s + 4.0);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        }
    }
}

/// Topmost overlay visible on frame `idx` under `point`, in a widget of size `area`.
pub fn hit_test(ov: &Overlays, cache: &RasterCache, out: (u32, u32), idx: usize,
                area: (f64, f64), point: (f64, f64)) -> Option<usize> {
    let ((aw, ah), (px, py)) = (area, point);
    if out.0 == 0 || out.1 == 0 { return None; }
    let (ox, oy, s) = fit_rect(aw, ah, out.0 as f64, out.1 as f64);
    if s <= 0.0 { return None; }
    let (ix, iy) = ((px - ox) / s, (py - oy) / s);
    ov.items.iter().enumerate().rev()
        .filter(|(_, o)| o.visible_at(idx))
        .find(|(_, o)| {
            cache.get(o, out, idx).is_some_and(|(_, size)| {
                let (x, y, w, h) = bbox(o, size, out);
                ix >= x && ix <= x + w && iy >= y && iy <= y + h
            })
        })
        .map(|(i, _)| i)
}

/// Rasterise all overlays for an `out_w`×`out_h` export.
pub fn rasters_for_export(ov: &Overlays, out_w: u32, out_h: u32) -> Vec<Raster> {
    ov.items.iter().map(|o| o.to_raster(out_w, out_h)).collect()
}

pub struct Panel {
    pub frame: Frame,
    pub entry: gtk::Entry,
    pub btn_add_text: Button,
    pub btn_delete: Button,
    /// Refresh the panel's widgets from the current selection.
    pub sync: Rc<dyn Fn()>,
}

fn rgba_of(c: [f64; 4]) -> gdk::RGBA {
    gdk::RGBA::new(c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32)
}

fn arr_of(c: &gdk::RGBA) -> [f64; 4] {
    [c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64]
}

/// Build the panel. `on_change` redraws the preview; `current_idx` is the
/// frame on screen (for the "from/until this frame" buttons).
pub fn build(
    overlays: Shared,
    parent: &gtk::Window,
    on_change: Rc<dyn Fn()>,
    current_idx: Rc<dyn Fn() -> usize>,
    record: RecordFn,
) -> Panel {
    let frame = Frame::builder().label("Text & Stickers").build();
    let vbox = GtkBox::new(Orientation::Vertical, 4);
    vbox.set_margin_top(4); vbox.set_margin_bottom(6);
    vbox.set_margin_start(8); vbox.set_margin_end(8);

    // ── Add ───────────────────────────────────────────
    let add_row = flow_row();
    let entry = gtk::Entry::builder()
        .placeholder_text("Type text… (Enter to add)")
        .width_chars(28)
        .build();
    let btn_add_text = Button::with_label("Add text [A]");
    let btn_image = Button::with_label("Image / GIF sticker…");
    btn_image.set_tooltip_text(Some("PNG, JPEG, WebP or GIF — animated GIFs keep animating"));
    for b in [&btn_add_text, &btn_image] { b.set_can_focus(false); }
    add_row.append(&entry);
    add_row.append(&btn_add_text);
    add_row.append(&btn_image);
    vbox.append(&add_row);

    let emoji_row = flow_row();
    let mut emoji_btns = Vec::new();
    for e in EMOJIS {
        let b = Button::with_label(e);
        b.set_can_focus(false);
        b.set_tooltip_text(Some("Add emoji sticker"));
        emoji_row.append(&b);
        emoji_btns.push((b, e));
    }
    vbox.append(&emoji_row);

    // ── Selected overlay ──────────────────────────────
    let sel_row = flow_row();
    let list_model = gtk::StringList::new(&[]);
    let list = DropDown::new(Some(list_model.clone()), gtk::Expression::NONE);
    list.set_can_focus(false);
    list.set_tooltip_text(Some("Selected overlay (or click it on the preview)"));
    let btn_delete = Button::with_label("Delete [Del]");
    let btn_front = Button::with_label("Bring to front");
    let font_btn = gtk::FontDialogButton::new(Some(gtk::FontDialog::new()));
    font_btn.set_level(gtk::FontLevel::Face);
    font_btn.set_tooltip_text(Some("Font"));
    let color_dialog = gtk::ColorDialog::new();
    color_dialog.set_with_alpha(true);
    let fill_btn = gtk::ColorDialogButton::new(Some(color_dialog.clone()));
    fill_btn.set_tooltip_text(Some("Text colour"));
    let outline_btn = gtk::ColorDialogButton::new(Some(color_dialog));
    outline_btn.set_tooltip_text(Some("Outline colour"));
    for b in [&btn_delete, &btn_front] { b.set_can_focus(false); }
    sel_row.append(&Label::new(Some("Selected")));
    sel_row.append(&list);
    sel_row.append(&btn_delete);
    sel_row.append(&btn_front);
    sel_row.append(&Label::new(Some("Font")));
    sel_row.append(&font_btn);
    sel_row.append(&Label::new(Some("Fill")));
    sel_row.append(&fill_btn);
    sel_row.append(&Label::new(Some("Outline")));
    sel_row.append(&outline_btn);
    vbox.append(&sel_row);

    let slider_row = flow_row();
    slider_row.set_homogeneous(true);
    slider_row.set_max_children_per_line(3);
    let (size_box, size_scale) = fx_slider("Size %", 2.0, 100.0, 12.0);
    let (opacity_box, opacity_scale) = fx_slider("Opacity %", 0.0, 100.0, 100.0);
    let (outline_box, outline_scale) = fx_slider("Outline", 0.0, 30.0, 8.0);
    slider_row.append(&size_box);
    slider_row.append(&opacity_box);
    slider_row.append(&outline_box);
    vbox.append(&slider_row);

    let range_row = flow_row();
    let btn_from = Button::with_label("Show from this frame");
    let btn_until = Button::with_label("…until this frame");
    let btn_all = Button::with_label("All frames");
    let range_label = Label::new(None);
    for b in [&btn_from, &btn_until, &btn_all] {
        b.set_can_focus(false);
        range_row.append(b);
    }
    range_row.append(&range_label);
    vbox.append(&range_row);

    let hint = Label::new(Some("Drag overlays on the preview to move them. Overlays sit above Color FX."));
    hint.add_css_class("dim-label");
    hint.set_xalign(0.0);
    vbox.append(&hint);
    frame.set_child(Some(&vbox));

    // Widgets that only make sense with a selection / for text.
    let needs_sel: Vec<gtk::Widget> = vec![
        btn_delete.clone().upcast(), btn_front.clone().upcast(), size_scale.clone().upcast(),
        opacity_scale.clone().upcast(), btn_from.clone().upcast(), btn_until.clone().upcast(),
        btn_all.clone().upcast(), list.clone().upcast(),
    ];
    let needs_text: Vec<gtk::Widget> = vec![
        font_btn.clone().upcast(), fill_btn.clone().upcast(),
        outline_btn.clone().upcast(), outline_scale.clone().upcast(),
    ];

    let syncing = Rc::new(Cell::new(false));
    let sync: Rc<dyn Fn()> = {
        let overlays = overlays.clone();
        let syncing = syncing.clone();
        let (list, list_model, entry) = (list.clone(), list_model.clone(), entry.clone());
        let (font_btn, fill_btn, outline_btn) = (font_btn.clone(), fill_btn.clone(), outline_btn.clone());
        let (size_scale, opacity_scale, outline_scale) =
            (size_scale.clone(), opacity_scale.clone(), outline_scale.clone());
        let range_label = range_label.clone();
        Rc::new(move || {
            // Setting widgets fires their change handlers; `syncing` makes those
            // no-ops, and a nested sync is skipped rather than clearing the flag early.
            if syncing.replace(true) { return; }
            // Copy what we need and release the borrow before touching widgets.
            let (labels, selected, sel) = {
                let ov = overlays.borrow();
                let labels: Vec<String> = ov.items.iter().enumerate()
                    .map(|(i, o)| format!("{}. {}", i + 1, o.label()))
                    .collect();
                (labels, ov.selected, ov.selected().cloned())
            };
            let sel = sel.as_ref();
            let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            list_model.splice(0, list_model.n_items(), &refs);
            list.set_selected(selected.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32));
            for w in &needs_sel { w.set_sensitive(sel.is_some()); }
            let is_text = sel.is_some_and(|o| o.is_text());
            for w in &needs_text { w.set_sensitive(is_text); }
            if let Some(o) = sel {
                if let OverlayKind::Text(t) = &o.kind {
                    if entry.text() != *t { entry.set_text(t); }
                    font_btn.set_font_desc(&pango::FontDescription::from_string(&o.style.font));
                    fill_btn.set_rgba(&rgba_of(o.style.fill));
                    outline_btn.set_rgba(&rgba_of(o.style.outline));
                    outline_scale.set_value(o.style.outline_width * 100.0);
                }
                size_scale.set_value(o.size * 100.0);
                opacity_scale.set_value(o.opacity * 100.0);
                let end = o.end.map_or("end".to_string(), |e| (e + 1).to_string());
                range_label.set_text(&format!("Shown on frames {}–{end}", o.start + 1));
            } else {
                range_label.set_text("");
            }
            syncing.set(false);
        })
    };

    // Apply `f` to the selected overlay; `restyle` re-rasterises it. Edits with
    // the same `key` in quick succession (slider drags, typing) are one undo step.
    let mutate = {
        let overlays = overlays.clone();
        let syncing = syncing.clone();
        let on_change = on_change.clone();
        let record = record.clone();
        move |key: Option<&str>, restyle: bool, f: &dyn Fn(&mut Overlay)| {
            if syncing.get() { return; }
            let Some(id) = overlays.borrow().selected().map(|o| o.id) else { return };
            record(key.map(|k| format!("{k}:{id}")));
            if let Some(o) = overlays.borrow_mut().selected_mut() {
                f(o);
                if restyle { o.rev = overlay::next_rev(); }
            }
            on_change();
        }
    };

    let add = {
        let overlays = overlays.clone();
        let sync = sync.clone();
        let on_change = on_change.clone();
        let record = record.clone();
        // New overlays show on every frame; narrow with the range buttons.
        move |make: &dyn Fn(u64) -> Overlay| {
            record(None);
            {
                let mut ov = overlays.borrow_mut();
                let id = ov.next_id();
                ov.add(make(id));
            }
            sync();
            on_change();
        }
    };

    {
        let add = add.clone();
        let entry_c = entry.clone();
        btn_add_text.connect_clicked(move |_| {
            let text = entry_c.text();
            let text = if text.trim().is_empty() { "Your text".to_string() } else { text.to_string() };
            add(&|id| Overlay::text(id, &text));
        });
    }
    {
        // Enter: add the typed text if no text overlay is selected, then leave the entry.
        let overlays = overlays.clone();
        let btn_add = btn_add_text.clone();
        let parent = parent.downgrade();
        entry.connect_activate(move |_| {
            let editing_text = overlays.borrow().selected().is_some_and(|o| o.is_text());
            if !editing_text { btn_add.emit_clicked(); }
            if let Some(w) = parent.upgrade() { gtk::prelude::GtkWindowExt::set_focus(&w, None::<&gtk::Widget>); }
        });
    }
    {
        let mutate = mutate.clone();
        let sync = sync.clone();
        let syncing = syncing.clone();
        entry.connect_changed(move |e| {
            if syncing.get() { return; }
            let text = e.text().to_string();
            mutate(Some("text"), true, &|o| if let OverlayKind::Text(t) = &mut o.kind { *t = text.clone(); });
            sync();
        });
    }
    for (b, e) in emoji_btns {
        let add = add.clone();
        b.connect_clicked(move |_| add(&|id| Overlay::emoji(id, e)));
    }
    {
        let add = add.clone();
        let parent = parent.clone();
        btn_image.connect_clicked(move |_| {
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("Images"));
            for m in ["image/png", "image/jpeg", "image/webp", "image/gif"] { filter.add_mime_type(m); }
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            let dialog = gtk::FileDialog::builder().title("Choose a sticker").filters(&filters).build();
            let add = add.clone();
            dialog.open(Some(&parent), gio::Cancellable::NONE, move |res| {
                let Some(path) = res.ok().and_then(|f| f.path()) else { return };
                let add = add.clone();
                glib::spawn_future_local(async move {
                    let p2 = path.clone();
                    match tokio::task::spawn_blocking(move || overlay::load_sticker(&p2)).await {
                        Ok(Ok(frames)) => add(&|id| Overlay::image(id, path.clone(), frames.clone())),
                        Ok(Err(e)) => eprintln!("sticker load failed: {e:?}"),
                        Err(e) => eprintln!("sticker load panicked: {e:?}"),
                    }
                });
            });
        });
    }
    {
        let overlays = overlays.clone();
        let syncing = syncing.clone();
        let sync = sync.clone();
        let on_change = on_change.clone();
        list.connect_selected_notify(move |l| {
            if syncing.get() { return; }
            let i = l.selected();
            overlays.borrow_mut().selected = (i != gtk::INVALID_LIST_POSITION).then_some(i as usize);
            sync();
            on_change();
        });
    }
    {
        let overlays = overlays.clone();
        let sync = sync.clone();
        let on_change = on_change.clone();
        let record = record.clone();
        btn_delete.connect_clicked(move |_| {
            if overlays.borrow().selected().is_none() { return; }
            record(None);
            {
                let mut ov = overlays.borrow_mut();
                if let Some(i) = ov.selected.take().filter(|&i| i < ov.items.len()) {
                    ov.items.remove(i);
                }
            }
            sync();
            on_change();
        });
    }
    {
        let overlays = overlays.clone();
        let sync = sync.clone();
        let on_change = on_change.clone();
        let record = record.clone();
        btn_front.connect_clicked(move |_| {
            if overlays.borrow().selected().is_none() { return; }
            record(None);
            {
                let mut ov = overlays.borrow_mut();
                if let Some(i) = ov.selected {
                    let o = ov.items.remove(i);
                    ov.add(o);
                }
            }
            sync();
            on_change();
        });
    }
    {
        let mutate = mutate.clone();
        font_btn.connect_font_desc_notify(move |b| {
            if let Some(desc) = b.font_desc() {
                let mut desc = desc.clone();
                desc.unset_fields(pango::FontMask::SIZE);
                let font = desc.to_string();
                mutate(None, true, &|o| o.style.font = font.clone());
            }
        });
    }
    {
        let mutate = mutate.clone();
        fill_btn.connect_rgba_notify(move |b| {
            let c = arr_of(&b.rgba());
            mutate(Some("fill"), true, &|o| o.style.fill = c);
        });
    }
    {
        let mutate = mutate.clone();
        outline_btn.connect_rgba_notify(move |b| {
            let c = arr_of(&b.rgba());
            mutate(Some("outline-colour"), true, &|o| o.style.outline = c);
        });
    }
    let wire_scale = |scale: &Scale, key: &'static str, f: fn(&mut Overlay, f64)| {
        let mutate = mutate.clone();
        scale.connect_value_changed(move |s| {
            let v = s.value();
            mutate(Some(key), true, &|o| f(o, v));
        });
    };
    wire_scale(&size_scale, "size", |o, v| o.size = v / 100.0);
    wire_scale(&opacity_scale, "opacity", |o, v| o.opacity = v / 100.0);
    wire_scale(&outline_scale, "outline", |o, v| o.style.outline_width = v / 100.0);

    let wire_range = |btn: &Button, f: fn(&mut Overlay, usize)| {
        let mutate = mutate.clone();
        let sync = sync.clone();
        let current_idx = current_idx.clone();
        btn.connect_clicked(move |_| {
            let idx = current_idx();
            mutate(None, false, &|o| f(o, idx));
            sync();
        });
    };
    wire_range(&btn_from, |o, i| {
        o.start = i;
        if o.end.is_some_and(|e| e < i) { o.end = None; }
    });
    wire_range(&btn_until, |o, i| {
        o.end = Some(i);
        if o.start > i { o.start = 0; }
    });
    wire_range(&btn_all, |o, _| { o.start = 0; o.end = None; });

    sync();
    Panel { frame, entry, btn_add_text, btn_delete, sync }
}
