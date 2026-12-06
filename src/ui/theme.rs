use std::cell::{Cell, RefCell};

/// The original hand-tuned "hellfire" look, kept verbatim as theme 0.
const CURRENT_CSS: &str = r#"
* {
    color: #cc1a1a;
    font-family: monospace;
}

window, decoration {
    background: #000000;
}

box, overlay, grid, stack, flowbox, flowboxchild, paned,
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

entry {
    background: #020000;
    color: #cc1a1a;
    border: 1px solid #280000;
    border-radius: 2px;
    caret-color: #cc1a1a;
    padding: 2px 6px;
}
entry text { background: transparent; color: #cc1a1a; }
entry text placeholder { color: #4a0000; }
entry text selection { background: #500000; color: #ff3333; }
entry:focus-within { border-color: #550000; box-shadow: 0 0 4px rgba(130, 0, 0, 0.28); }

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

.task-bar {
    background: rgba(8, 0, 0, 0.92);
    border-bottom: 1px solid #330000;
    padding: 4px 8px;
}
.task-bar .task-title { font-weight: bold; }
.task-bar .task-ok { color: #44cc66; }
.task-bar .task-err { color: #ff5544; }
.task-bar progressbar trough { min-height: 10px; }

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
paned > separator { background: #280000; min-height: 6px; }
paned > separator:hover { background: #700000; }
scrollbar button { background: transparent; border: none; color: #2a0000; }
scrollbar button:hover { color: #550000; }

undershoot, overshoot {
    background: transparent;
}
"#;

/// Color palette used to generate the CSS for every theme other than "Current".
struct Palette {
    font: &'static str,
    bg: &'static str,
    panel_bg: &'static str,
    fg: &'static str,
    dim: &'static str,
    border: &'static str,
    accent: &'static str,
    accent_bright: &'static str,
    hover_bg: &'static str,
    active_bg: &'static str,
    /// "r, g, b" triple used inside rgba(...) glow shadows.
    shadow: &'static str,
}

const PALETTES: [Palette; 5] = [
    // Dark
    Palette {
        font: "monospace",
        bg: "#1e1e1e",
        panel_bg: "#252526",
        fg: "#d4d4d4",
        dim: "#808080",
        border: "#3c3c3c",
        accent: "#3794ff",
        accent_bright: "#66b2ff",
        hover_bg: "#2d2d30",
        active_bg: "#094771",
        shadow: "0, 120, 255",
    },
    // Light
    Palette {
        font: "monospace",
        bg: "#f5f5f5",
        panel_bg: "#ffffff",
        fg: "#1e1e1e",
        dim: "#6e6e6e",
        border: "#d0d0d0",
        accent: "#0066cc",
        accent_bright: "#0080ff",
        hover_bg: "#e8e8e8",
        active_bg: "#cfe8ff",
        shadow: "0, 102, 204",
    },
    // Cyberpunk
    Palette {
        font: "monospace",
        bg: "#05010d",
        panel_bg: "#0d0221",
        fg: "#00fff2",
        dim: "#ff00c8",
        border: "#3a0ca3",
        accent: "#ff00c8",
        accent_bright: "#00fff2",
        hover_bg: "#1a0533",
        active_bg: "#2d0a4e",
        shadow: "255, 0, 200",
    },
    // Forest
    Palette {
        font: "monospace",
        bg: "#10190f",
        panel_bg: "#182818",
        fg: "#cfead0",
        dim: "#6f9a6a",
        border: "#2f4a2c",
        accent: "#4caf50",
        accent_bright: "#8bc34a",
        hover_bg: "#203420",
        active_bg: "#2d472d",
        shadow: "76, 175, 80",
    },
    // Tokyo Drift
    Palette {
        font: "monospace",
        bg: "#0b0e2a",
        panel_bg: "#14183f",
        fg: "#ff5cd9",
        dim: "#7aa2f7",
        border: "#2b2f6b",
        accent: "#7aa2f7",
        accent_bright: "#ff5cd9",
        hover_bg: "#1c2154",
        active_bg: "#262c6e",
        shadow: "122, 162, 247",
    },
];

pub const THEME_NAMES: [&str; 6] =
    ["Current", "Dark", "Light", "Cyberpunk", "Forest", "Tokyo Drift"];

fn palette_css(p: &Palette) -> String {
    format!(
        r#"
* {{
    color: {fg};
    font-family: {font};
}}

window, decoration {{
    background: {bg};
}}

box, overlay, grid, stack, flowbox, flowboxchild, paned,
scrolledwindow, viewport,
picture, drawingarea {{
    background: transparent;
}}

frame {{
    background: {panel_bg};
    border: 1px solid {border};
    border-radius: 2px;
    padding: 2px;
    margin: 2px;
}}
frame > label {{
    color: {dim};
    font-weight: bold;
    font-size: 0.85em;
    letter-spacing: 1px;
    background: {panel_bg};
    padding: 0 6px;
}}

label {{ color: {fg}; }}
label.meta-info {{
    background: {panel_bg};
    padding: 2px 8px;
    border-radius: 1px;
}}

button {{
    background: {panel_bg};
    color: {fg};
    border: 1px solid {border};
    border-radius: 2px;
    padding: 4px 10px;
    box-shadow: inset 0 0 5px rgba({shadow}, 0.18);
    transition: none;
    outline: none;
}}
button:hover {{
    background: {hover_bg};
    color: {accent_bright};
    border-color: {accent};
    box-shadow: inset 0 0 8px rgba({shadow}, 0.30),
                0 0 5px rgba({shadow}, 0.20);
}}
button:active {{
    background: {active_bg};
    color: {accent_bright};
    border-color: {accent_bright};
    box-shadow: inset 0 0 10px rgba({shadow}, 0.45);
}}
button:disabled {{
    color: {dim};
    border-color: {border};
    background: {panel_bg};
    box-shadow: none;
}}
button > label {{ color: inherit; }}

scale {{ background: transparent; padding: 4px 0; }}
scale trough {{
    background: {panel_bg};
    border: 1px solid {border};
    border-radius: 1px;
    min-height: 4px;
}}
scale trough highlight {{ background: {accent}; border-radius: 1px; }}
scale slider {{
    background: {accent};
    border: 1px solid {accent_bright};
    border-radius: 2px;
    min-width: 12px;
    min-height: 12px;
    box-shadow: 0 0 5px rgba({shadow}, 0.4);
}}
scale slider:hover {{ background: {accent_bright}; border-color: {accent_bright}; }}
scale marks mark indicator {{
    background: {accent};
    min-width: 2px;
    min-height: 8px;
    border-radius: 1px;
}}

entry {{
    background: {panel_bg};
    color: {fg};
    border: 1px solid {border};
    border-radius: 2px;
    caret-color: {fg};
    padding: 2px 6px;
}}
entry text {{ background: transparent; color: {fg}; }}
entry text placeholder {{ color: {dim}; }}
entry text selection {{ background: {accent}; color: {bg}; }}
entry:focus-within {{ border-color: {accent}; box-shadow: 0 0 4px rgba({shadow}, 0.28); }}

spinbutton {{
    background: {panel_bg};
    color: {fg};
    border: 1px solid {border};
    border-radius: 2px;
    caret-color: {fg};
}}
spinbutton text {{ background: transparent; color: {fg}; }}
spinbutton:focus {{
    border-color: {accent};
    box-shadow: 0 0 4px rgba({shadow}, 0.28);
}}
spinbutton button {{
    background: transparent;
    color: {dim};
    border: none;
    border-left: 1px solid {border};
    border-radius: 0;
    padding: 0 4px;
    box-shadow: none;
    min-height: 0;
    min-width: 0;
}}
spinbutton button:hover {{ background: {hover_bg}; color: {fg}; }}
spinbutton button:active {{ background: {active_bg}; color: {accent_bright}; }}

progressbar {{ background: transparent; }}
progressbar trough {{
    background: {panel_bg};
    border: 1px solid {border};
    border-radius: 1px;
    min-height: 6px;
}}
progressbar progress {{
    background: {accent};
    border-radius: 1px;
    box-shadow: 0 0 4px rgba({shadow}, 0.45);
}}

.task-bar {{
    background: {panel_bg};
    border-bottom: 1px solid {border};
    padding: 4px 8px;
}}
.task-bar .task-title {{ font-weight: bold; }}
.task-bar .task-ok {{ color: #44cc66; }}
.task-bar .task-err {{ color: #ff5544; }}
.task-bar progressbar trough {{ min-height: 10px; }}

scrollbar {{ background: transparent; }}
scrollbar trough {{
    background: rgba({shadow}, 0.70);
    border-radius: 3px;
}}
scrollbar slider {{
    background: {border};
    border-radius: 3px;
    min-width: 5px;
    min-height: 5px;
    border: 1px solid {accent};
}}
scrollbar slider:hover {{ background: {accent}; border-color: {accent_bright}; }}
paned > separator {{ background: {border}; min-height: 6px; }}
paned > separator:hover {{ background: {accent}; }}
scrollbar button {{ background: transparent; border: none; color: {border}; }}
scrollbar button:hover {{ color: {accent}; }}

undershoot, overshoot {{ background: transparent; }}
"#,
        font = p.font,
        bg = p.bg,
        panel_bg = p.panel_bg,
        fg = p.fg,
        dim = p.dim,
        border = p.border,
        accent = p.accent,
        accent_bright = p.accent_bright,
        hover_bg = p.hover_bg,
        active_bg = p.active_bg,
        shadow = p.shadow,
    )
}

fn css_for(idx: usize) -> String {
    if idx == 0 {
        CURRENT_CSS.to_string()
    } else {
        palette_css(&PALETTES[idx - 1])
    }
}

/// Theme applied on startup: "Dark" (index 1), rather than the hell-fire "Current" theme.
const DEFAULT_INDEX: usize = 1;

/// Only this theme (index 0, "Current") shows the Doom-fire background animation.
pub const FIRE_THEME_INDEX: usize = 0;

thread_local! {
    static PROVIDER: RefCell<Option<gtk::CssProvider>> = RefCell::new(None);
    static INDEX: Cell<usize> = Cell::new(DEFAULT_INDEX);
    static LISTENERS: RefCell<Vec<Box<dyn Fn(usize)>>> = RefCell::new(Vec::new());
}

/// Registers the theme's CSS provider on `display` and applies the default theme.
/// Must be called once, before any windows are built.
pub fn init(display: &gtk::gdk::Display) {
    let provider = gtk::CssProvider::new();
    provider.load_from_data(&css_for(DEFAULT_INDEX));
    gtk::style_context_add_provider_for_display(
        display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    PROVIDER.with(|p| *p.borrow_mut() = Some(provider));
}

/// Advances to the next theme (wrapping) and returns its display name.
pub fn cycle() -> &'static str {
    let idx = INDEX.with(|i| {
        let next = (i.get() + 1) % THEME_NAMES.len();
        i.set(next);
        next
    });
    PROVIDER.with(|p| {
        if let Some(provider) = p.borrow().as_ref() {
            provider.load_from_data(&css_for(idx));
        }
    });
    LISTENERS.with(|l| {
        for f in l.borrow().iter() {
            f(idx);
        }
    });
    THEME_NAMES[idx]
}

/// The currently active theme's display name.
pub fn current_name() -> &'static str {
    THEME_NAMES[current_index()]
}

/// The currently active theme's index into `THEME_NAMES`.
pub fn current_index() -> usize {
    INDEX.with(|i| i.get())
}

/// Registers a callback invoked with the new theme index every time the theme changes.
pub fn on_change<F: Fn(usize) + 'static>(f: F) {
    LISTENERS.with(|l| l.borrow_mut().push(Box::new(f)));
}
