mod capture;
mod export;
mod fx;
mod overlay;
mod ui;

use gtk::prelude::*;
use gtk::Application;

const APP_ID: &str = "com.rustklip.app";

fn main() -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    // Enter the runtime so GTK callbacks can call tokio::task::spawn_blocking
    // without an explicit handle — the guard must stay alive for the whole process.
    let _guard = rt.enter();

    let app = Application::builder().application_id(APP_ID).build();
    app.connect_activate(|app| {
        let display = gtk::gdk::Display::default().expect("no display");

        // Apply the default theme before any windows are built.
        ui::theme::init(&display);

        register_app_icon(&display);
        ui::build_ui(app);
    });
    app.run();
    Ok(())
}

fn register_app_icon(display: &gtk::gdk::Display) {
    const ICON: &[u8] = include_bytes!("../res/assets/logo.png");

    let Ok(tmp) = tempfile::tempdir() else { return };
    let icon_dir = tmp.path().join("hicolor/256x256/apps");
    if std::fs::create_dir_all(&icon_dir).is_err() { return; }
    if std::fs::write(icon_dir.join("rustklip.png"), ICON).is_err() { return; }
    // GTK requires a minimal index.theme to treat this directory as a valid theme root.
    let _ = std::fs::write(
        tmp.path().join("hicolor/index.theme"),
        "[Icon Theme]\nName=Hicolor\nDirectories=256x256/apps\n\n[256x256/apps]\nSize=256\nType=Fixed\n",
    );
    gtk::IconTheme::for_display(display).add_search_path(tmp.path());
    gtk::Window::set_default_icon_name("rustklip");
    // Leak the TempDir — the directory must outlive the process, cleanup happens on exit.
    std::mem::forget(tmp);
}
