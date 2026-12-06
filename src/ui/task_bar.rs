//! Progress strip pinned to the top of the preview window.
//!
//! Long jobs (exports) add a row here so their progress is visible without
//! scrolling down to the panel that started them. Several jobs can run at once;
//! each gets its own row. While a job runs its ✕ cancels it; finished and
//! cancelled rows clear after a few seconds, failed ones stay until dismissed.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{glib, Box as GtkBox, Button, Label, Orientation, ProgressBar};

use crate::export::StepFn;

const POLL: Duration = Duration::from_millis(100);
const LINGER: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct TaskBar {
    container: GtkBox,
}

/// How a job ended.
pub enum Outcome {
    Done(String),
    Failed(String),
    Cancelled,
}

pub struct Task {
    bar: TaskBar,
    close: Button,
    row: GtkBox,
    progress: ProgressBar,
    status: Label,
    done: Rc<Cell<bool>>,
}

impl TaskBar {
    pub fn new() -> Self {
        let container = GtkBox::new(Orientation::Vertical, 2);
        container.add_css_class("task-bar");
        container.set_visible(false);
        Self { container }
    }

    pub fn widget(&self) -> &GtkBox {
        &self.container
    }

    /// Add a row titled `title` that follows `step` until [`Task::finish`].
    pub fn start(&self, title: &str, step: StepFn) -> Task {
        let row = GtkBox::new(Orientation::Horizontal, 8);
        let title_lbl = Label::new(Some(title));
        title_lbl.add_css_class("task-title");
        title_lbl.set_xalign(0.0);
        title_lbl.set_width_chars(12);
        let progress = ProgressBar::new();
        progress.set_hexpand(true);
        progress.set_valign(gtk::Align::Center);
        progress.set_pulse_step(0.08);
        let status = Label::new(Some("Starting…"));
        status.set_xalign(0.0);
        // Fixed width so the bar doesn't jump as the text changes.
        status.set_width_chars(30);
        status.set_max_width_chars(30);
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let close = Button::with_label("✕");
        close.set_can_focus(false);
        close.set_tooltip_text(Some("Cancel"));
        row.append(&title_lbl);
        row.append(&progress);
        row.append(&status);
        row.append(&close);

        self.container.append(&row);
        self.container.set_visible(true);

        let done = Rc::new(Cell::new(false));
        {
            let (progress, status, done) = (progress.clone(), status.clone(), done.clone());
            let step = step.clone();
            glib::timeout_add_local(POLL, move || {
                if done.get() {
                    return glib::ControlFlow::Break;
                }
                let p = step.lock().unwrap().clone();
                if p.cancel {
                    progress.pulse();
                    status.set_text("Cancelling…");
                    return glib::ControlFlow::Continue;
                }
                match p.fraction {
                    Some(f) => {
                        progress.set_fraction(f.clamp(0.0, 1.0));
                        status.set_text(&format!("{}  {:>3.0}%", p.text, f * 100.0));
                    }
                    None => {
                        progress.pulse();
                        status.set_text(&p.text);
                    }
                }
                glib::ControlFlow::Continue
            });
        }
        {
            let (bar, row, done) = (self.clone(), row.clone(), done.clone());
            close.connect_clicked(move |_| {
                if done.get() {
                    bar.remove(&row);
                } else {
                    step.lock().unwrap().cancel = true;
                }
            });
        }

        Task { bar: self.clone(), close, row, progress, status, done }
    }

    fn remove(&self, row: &GtkBox) {
        if row.parent().as_ref() == Some(self.container.upcast_ref()) {
            self.container.remove(row);
        }
        self.container.set_visible(self.container.first_child().is_some());
    }
}

impl Task {
    /// Stop polling and show the outcome. Failures stay until dismissed.
    pub fn finish(self, outcome: Outcome) {
        self.done.set(true);
        self.close.set_tooltip_text(Some("Hide"));
        let (text, class, fraction, linger) = match outcome {
            Outcome::Done(msg) => (msg, Some("task-ok"), 1.0, true),
            Outcome::Failed(msg) => (msg, Some("task-err"), 0.0, false),
            Outcome::Cancelled => ("Cancelled".to_string(), None, 0.0, true),
        };
        self.progress.set_fraction(fraction);
        self.status.set_text(&text);
        self.status.set_tooltip_text(Some(&text));
        if let Some(class) = class {
            self.status.add_css_class(class);
        }
        if linger {
            let (bar, row) = (self.bar, self.row);
            glib::timeout_add_local_once(LINGER, move || bar.remove(&row));
        }
    }
}
