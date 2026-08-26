use gtk::prelude::*;
use gtk::{
    Application, ApplicationWindow, Box as GtkBox, Button, FileDialog, Frame, Label,
    Orientation, SpinButton, Adjustment,
};
use std::sync::{Arc, Mutex};
use crate::capture::RecordHandle;

pub fn build_ui(app: &Application) {
    let window = ApplicationWindow::builder()
        .application(app)
        .title("Record or load frames")
        .default_width(300)
        .default_height(128)
        .build();

    let vbox = GtkBox::new(Orientation::Vertical, 8);
    vbox.set_margin_top(8);
    vbox.set_margin_bottom(8);
    vbox.set_margin_start(8);
    vbox.set_margin_end(8);

    // --- Record section ---
    let record_frame = Frame::new(None);
    let record_hbox = GtkBox::new(Orientation::Horizontal, 4);
    record_hbox.set_margin_top(8);
    record_hbox.set_margin_bottom(8);
    record_hbox.set_margin_start(8);
    record_hbox.set_margin_end(8);

    let record_btn = Button::with_label("Record rectangle");

    let framerate_vbox = GtkBox::new(Orientation::Vertical, 2);
    let framerate_adj = Adjustment::new(30.0, 1.0, 80.0, 1.0, 1.0, 0.0);
    let framerate_spin = SpinButton::new(Some(&framerate_adj), 1.0, 0);
    framerate_spin.set_hexpand(true);
    let framerate_label = Label::new(Some("Framerate"));
    framerate_vbox.append(&framerate_spin);
    framerate_vbox.append(&framerate_label);

    record_hbox.append(&record_btn);
    record_hbox.append(&framerate_vbox);
    record_frame.set_child(Some(&record_hbox));

    // --- Load section ---
    let load_frame = Frame::new(None);
    let load_vbox = GtkBox::new(Orientation::Vertical, 4);
    load_vbox.set_margin_top(8);
    load_vbox.set_margin_bottom(8);
    load_vbox.set_margin_start(8);
    load_vbox.set_margin_end(8);

    let load_label = Label::new(Some("Load directory of frames"));
    let load_btn = Button::with_label("Choose folder…");

    load_vbox.append(&load_label);
    load_vbox.append(&load_btn);
    load_frame.set_child(Some(&load_vbox));

    // --- Theme section ---
    let theme_frame = Frame::new(None);
    let theme_hbox = GtkBox::new(Orientation::Horizontal, 4);
    theme_hbox.set_margin_top(8);
    theme_hbox.set_margin_bottom(8);
    theme_hbox.set_margin_start(8);
    theme_hbox.set_margin_end(8);

    let theme_btn = Button::with_label(&format!("Theme: {} [M]", crate::ui::theme::current_name()));
    theme_hbox.append(&theme_btn);
    theme_frame.set_child(Some(&theme_hbox));

    vbox.append(&record_frame);
    vbox.append(&load_frame);
    vbox.append(&theme_frame);

    let overlay = gtk::Overlay::new();
    crate::ui::fire::attach(&overlay);
    overlay.add_overlay(&vbox);
    window.set_child(Some(&overlay));

    let record_handle: Arc<Mutex<Option<RecordHandle>>> = Arc::new(Mutex::new(None));

    let handle_clone = record_handle.clone();
    let btn_clone = record_btn.clone();

    record_btn.connect_clicked(move |_| {
        let mut handle = handle_clone.lock().unwrap();

        if let Some(h) = handle.take() {
            // --- Stop: kill encoder, then extract frames async ---
            let stopped = h.stop();
            btn_clone.set_label("Extracting…");
            btn_clone.set_sensitive(false);

            let btn_inner = btn_clone.clone();
            glib::spawn_future_local(async move {
                match stopped.extract_frames().await {
                    Ok((dir, keep_alive, fps)) => {
                        crate::ui::preview_window::open(dir, keep_alive, fps);
                    }
                    Err(e) => eprintln!("Frame extraction failed: {e}"),
                }
                btn_inner.set_label("Record rectangle");
                btn_inner.set_sensitive(true);
            });
        } else {
            // --- Start: portal picker runs async ---
            btn_clone.set_label("Opening…");
            btn_clone.set_sensitive(false);

            let handle_inner = handle_clone.clone();
            let btn_inner = btn_clone.clone();
            let framerate = framerate_spin.value() as u32;

            glib::spawn_future_local(async move {
                match crate::capture::start_recording(framerate).await {
                    Ok(h) => {
                        *handle_inner.lock().unwrap() = Some(h);
                        btn_inner.set_label("Stop recording");
                        btn_inner.set_sensitive(true);
                    }
                    Err(e) => {
                        eprintln!("Recording failed: {e}");
                        btn_inner.set_label("Record rectangle");
                        btn_inner.set_sensitive(true);
                    }
                }
            });
        }
    });

    // --- Load button ---
    let window_for_load = window.clone();
    load_btn.connect_clicked(move |_| {
        let dialog = FileDialog::new();
        let win = window_for_load.clone();
        dialog.select_folder(
            Some(&win),
            gio::Cancellable::NONE,
            move |result: Result<gio::File, glib::Error>| {
                if let Ok(file) = result {
                    if let Some(path) = file.path() {
                        let dummy = Arc::new(tempfile::TempDir::new().unwrap());
                        crate::ui::preview_window::open(path, dummy, 30);
                    }
                }
            },
        );
    });

    // --- Theme button + keybinding ---
    let theme_btn_clone = theme_btn.clone();
    theme_btn.connect_clicked(move |_| {
        let name = crate::ui::theme::cycle();
        theme_btn_clone.set_label(&format!("Theme: {name} [M]"));
    });

    {
        let theme_btn_kh = theme_btn.clone();
        let key_ctrl = gtk::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            use gtk::gdk::{Key, ModifierType};
            if !mods.contains(ModifierType::CONTROL_MASK) && matches!(key, Key::m | Key::M) {
                theme_btn_kh.emit_clicked();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        window.add_controller(key_ctrl);
    }

    window.present();
}
