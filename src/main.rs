mod capture;
mod export;
mod ui;

use gtk::prelude::*;
use gtk::Application;

const APP_ID: &str = "com.rustklip.app";

const THEME_CSS: &str = r#"
* {
    color: #cc1a1a;
    font-family: monospace;
}

window, decoration {
    background: #000000;
}

box, overlay, grid, stack,
scrolledwindow, viewport,
picture, drawingarea {
    background: transparent;
}

frame {
    background: #000000;
    border: 1px solid #280000;
    border-radius: 2px;
    padding: 2px;
    margin: 2px;
}
frame > label {
    color: #7a0000;
    font-weight: bold;
    font-size: 0.85em;
    letter-spacing: 1px;
    background: #000000;
    padding: 0 6px;
}

label {
    color: #cc1a1a;
}

label.meta-info {
    background: #000000;
    padding: 2px 8px;
    border-radius: 1px;
}

button {
    background: #040000;
    color: #cc1a1a;
    border: 1px solid #300000;
    border-radius: 2px;
    padding: 4px 10px;
    box-shadow: inset 0 0 5px rgba(100, 0, 0, 0.18);
    transition: none;
    outline: none;
}
button:hover {
    background: #140000;
    color: #ee2222;
    border-color: #5a0000;
    box-shadow: inset 0 0 8px rgba(160, 0, 0, 0.30),
                0 0 5px rgba(160, 0, 0, 0.20);
}
button:active {
    background: #2a0000;
    color: #ff3333;
    border-color: #800000;
    box-shadow: inset 0 0 10px rgba(200, 0, 0, 0.45);
}
button:disabled {
    color: #200000;
    border-color: #180000;
    background: #020000;
    box-shadow: none;
}
button > label { color: inherit; }

scale {
    background: transparent;
    padding: 4px 0;
}
scale trough {
    background: #030000;
    border: 1px solid #220000;
    border-radius: 1px;
    min-height: 4px;
}
scale trough highlight {
    background: #5a0000;
    border-radius: 1px;
}
scale slider {
    background: #880000;
    border: 1px solid #bb1111;
    border-radius: 2px;
    min-width: 12px;
    min-height: 12px;
    box-shadow: 0 0 5px rgba(180, 0, 0, 0.4);
}
scale slider:hover {
    background: #aa0000;
    border-color: #ee2222;
}
scale marks mark indicator {
    background: #bb0000;
    min-width: 2px;
    min-height: 8px;
    border-radius: 1px;
}

spinbutton {
    background: #020000;
    color: #cc1a1a;
    border: 1px solid #280000;
    border-radius: 2px;
    caret-color: #cc1a1a;
}
spinbutton text {
    background: transparent;
    color: #cc1a1a;
}
spinbutton:focus {
    border-color: #550000;
    box-shadow: 0 0 4px rgba(130, 0, 0, 0.28);
}
spinbutton button {
    background: transparent;
    color: #550000;
    border: none;
    border-left: 1px solid #220000;
    border-radius: 0;
    padding: 0 4px;
    box-shadow: none;
    min-height: 0;
    min-width: 0;
}
spinbutton button:hover {
    background: rgba(20, 0, 0, 0.7);
    color: #cc1a1a;
}
spinbutton button:active {
    background: rgba(45, 0, 0, 0.9);
    color: #ee2222;
}

progressbar {
    background: transparent;
}
progressbar trough {
    background: #040000;
    border: 1px solid #1e0000;
    border-radius: 1px;
    min-height: 6px;
}
progressbar progress {
    background: #770000;
    border-radius: 1px;
    box-shadow: 0 0 4px rgba(180, 0, 0, 0.45);
}

scrollbar {
    background: transparent;
}
scrollbar trough {
    background: rgba(3, 0, 0, 0.70);
    border-radius: 3px;
}
scrollbar slider {
    background: #2a0000;
    border-radius: 3px;
    min-width: 5px;
    min-height: 5px;
    border: 1px solid #420000;
}
scrollbar slider:hover {
    background: #4e0000;
    border-color: #700000;
}
scrollbar button { background: transparent; border: none; color: #2a0000; }
scrollbar button:hover { color: #550000; }

undershoot, overshoot {
    background: transparent;
}
"#;

fn main() -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    // Enter the runtime so GTK callbacks can call tokio::task::spawn_blocking
    // without an explicit handle — the guard must stay alive for the whole process.
    let _guard = rt.enter();

    let app = Application::builder().application_id(APP_ID).build();
    app.connect_activate(|app| {
        let display = gtk::gdk::Display::default().expect("no display");

        // Apply the hellish theme before any windows are built.
        let css = gtk::CssProvider::new();
        css.load_from_data(THEME_CSS);
        gtk::style_context_add_provider_for_display(
            &display,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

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
