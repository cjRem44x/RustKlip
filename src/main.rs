mod capture;
mod export;
mod ui;

use gtk::prelude::*;
use gtk::Application;

const APP_ID: &str = "com.rustklip.app";

const THEME_CSS: &str = r#"
/* ── base: every widget defaults to dark red text ────────────────── */
* {
    color: #cc1a1a;
    font-family: monospace;
}

/* ── window / root ───────────────────────────────────────────────── */
window, decoration {
    background: #000000;
}

/* ── containers — fully transparent so fire bleeds through ──────── */
box, overlay, grid, stack,
scrolledwindow, viewport,
picture, drawingarea {
    background: transparent;
}

/* ── panels (Frame widgets) ──────────────────────────────────────── */
frame {
    background: rgba(3, 0, 0, 0.86);
    border: 1px solid #3a0000;
    border-radius: 2px;
    padding: 2px;
    margin: 2px;
}
/* frame title label sits in the border */
frame > label {
    color: #880000;
    font-weight: bold;
    font-size: 0.85em;
    letter-spacing: 1px;
    background: rgba(3, 0, 0, 0.86);
    padding: 0 6px;
}

/* ── plain labels ────────────────────────────────────────────────── */
label {
    color: #cc1a1a;
}

/* ── buttons ─────────────────────────────────────────────────────── */
button {
    background: rgba(8, 0, 0, 0.92);
    color: #cc1a1a;
    border: 1px solid #3a0000;
    border-radius: 2px;
    padding: 4px 10px;
    box-shadow: inset 0 0 6px rgba(120, 0, 0, 0.25);
    transition: none;
    outline: none;
}
button:hover {
    background: rgba(30, 0, 0, 0.95);
    color: #ee2222;
    border-color: #660000;
    box-shadow: inset 0 0 8px rgba(160, 0, 0, 0.35),
                0 0 6px rgba(180, 0, 0, 0.25);
}
button:active {
    background: rgba(55, 0, 0, 0.98);
    color: #ff3333;
    border-color: #880000;
    box-shadow: inset 0 0 10px rgba(200, 0, 0, 0.5);
}
button:disabled {
    color: #2a0000;
    border-color: #1a0000;
    background: rgba(4, 0, 0, 0.90);
    box-shadow: none;
}
/* label inside button */
button > label { color: inherit; }

/* ── scrubber / scale ────────────────────────────────────────────── */
scale {
    background: transparent;
    padding: 4px 0;
}
scale trough {
    background: rgba(15, 0, 0, 0.85);
    border: 1px solid #2a0000;
    border-radius: 1px;
    min-height: 4px;
}
scale trough highlight {
    background: #660000;
    border-radius: 1px;
}
scale slider {
    background: #990000;
    border: 1px solid #cc1a1a;
    border-radius: 2px;
    min-width: 12px;
    min-height: 12px;
    box-shadow: 0 0 5px rgba(200, 0, 0, 0.4);
}
scale slider:hover {
    background: #bb0000;
    border-color: #ff2222;
}
/* split-point tick marks */
scale marks mark indicator {
    background: #cc0000;
    min-width: 2px;
    min-height: 8px;
    border-radius: 1px;
}

/* ── spinbutton ──────────────────────────────────────────────────── */
spinbutton {
    background: rgba(6, 0, 0, 0.92);
    color: #cc1a1a;
    border: 1px solid #3a0000;
    border-radius: 2px;
    caret-color: #cc1a1a;
}
spinbutton text {
    background: transparent;
    color: #cc1a1a;
}
spinbutton:focus {
    border-color: #660000;
    box-shadow: 0 0 4px rgba(150, 0, 0, 0.3);
}
spinbutton button {
    background: transparent;
    color: #660000;
    border: none;
    border-left: 1px solid #2a0000;
    border-radius: 0;
    padding: 0 4px;
    box-shadow: none;
    min-height: 0;
    min-width: 0;
}
spinbutton button:hover {
    background: rgba(30, 0, 0, 0.6);
    color: #cc1a1a;
}
spinbutton button:active {
    background: rgba(55, 0, 0, 0.8);
    color: #ee2222;
}

/* ── progress bar ────────────────────────────────────────────────── */
progressbar {
    background: transparent;
}
progressbar trough {
    background: rgba(8, 0, 0, 0.85);
    border: 1px solid #2a0000;
    border-radius: 1px;
    min-height: 6px;
}
progressbar progress {
    background: #880000;
    border-radius: 1px;
    box-shadow: 0 0 4px rgba(200, 0, 0, 0.5);
}

/* ── scrollbar ───────────────────────────────────────────────────── */
scrollbar {
    background: transparent;
}
scrollbar trough {
    background: rgba(6, 0, 0, 0.60);
    border-radius: 3px;
}
scrollbar slider {
    background: #3a0000;
    border-radius: 3px;
    min-width: 5px;
    min-height: 5px;
    border: 1px solid #550000;
}
scrollbar slider:hover {
    background: #660000;
    border-color: #880000;
}
scrollbar button { background: transparent; border: none; color: #3a0000; }
scrollbar button:hover { color: #660000; }

/* ── scrolled-window undershoot/overshoot indicators ────────────── */
undershoot, overshoot {
    background: transparent;
}
"#;

fn main() -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    let _guard = rt.enter();

    let app = Application::builder().application_id(APP_ID).build();
    app.connect_activate(|app| {
        // Apply the hellish theme before any windows are built.
        let css = gtk::CssProvider::new();
        css.load_from_data(THEME_CSS);
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().expect("no display"),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        ui::build_ui(app);
    });
    app.run();
    Ok(())
}
