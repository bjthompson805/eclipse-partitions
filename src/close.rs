//! eclipse-shell's X (its app_window.rs close_button), for the header's
//! right end: a thin cross in its dim colour, in the accent on a faint
//! accent circle while hovered.

use std::cell::Cell;
use std::f64::consts::PI;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{cairo, gdk};

/// eclipse-shell's dim icon colour (its theme.rs ICON_DIM).
const ICON_DIM: (f64, f64, f64) = (0x8f as f64 / 255.0, 0x87 as f64 / 255.0, 0x70 as f64 / 255.0);

fn set(cr: &cairo::Context, c: &gdk::RGBA, alpha: f64) {
    cr.set_source_rgba(c.red().into(), c.green().into(), c.blue().into(), f64::from(c.alpha()) * alpha);
}

/// A lighter shade (eclipse-shell's accent_lit).
fn lighter(c: &gdk::RGBA) -> gdk::RGBA {
    let l = |v: f32| (v * 1.22).min(1.0);
    gdk::RGBA::new(l(c.red()), l(c.green()), l(c.blue()), c.alpha())
}

pub fn close_button(window: &adw::ApplicationWindow) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder().content_width(26).content_height(26).valign(gtk::Align::Center).build();
    area.set_tooltip_text(Some("Close"));
    let hovered = Rc::new(Cell::new(false));
    area.set_draw_func({
        let hovered = hovered.clone();
        move |_, cr, w, h| {
            let (w, h) = (f64::from(w), f64::from(h));
            let accent = adw::StyleManager::default().accent_color_rgba();
            if hovered.get() {
                cr.arc(w / 2.0, h / 2.0, w.min(h) / 2.0, 0.0, 2.0 * PI);
                set(cr, &accent, 0.22);
                let _ = cr.fill();
            }
            let arm = w.min(h) * 0.2;
            cr.set_line_width(1.6);
            cr.set_line_cap(cairo::LineCap::Round);
            if hovered.get() {
                set(cr, &lighter(&accent), 1.0);
            } else {
                cr.set_source_rgb(ICON_DIM.0, ICON_DIM.1, ICON_DIM.2);
            }
            cr.move_to(w / 2.0 - arm, h / 2.0 - arm);
            cr.line_to(w / 2.0 + arm, h / 2.0 + arm);
            cr.move_to(w / 2.0 + arm, h / 2.0 - arm);
            cr.line_to(w / 2.0 - arm, h / 2.0 + arm);
            let _ = cr.stroke();
        }
    });
    let motion = gtk::EventControllerMotion::new();
    {
        let (h, a) = (hovered.clone(), area.downgrade());
        motion.connect_enter(move |_, _, _| {
            h.set(true);
            a.upgrade().into_iter().for_each(|a| a.queue_draw());
        });
        let a = area.downgrade();
        motion.connect_leave(move |_| {
            hovered.set(false);
            a.upgrade().into_iter().for_each(|a| a.queue_draw());
        });
    }
    area.add_controller(motion);
    area.set_cursor_from_name(Some("pointer"));
    let click = gtk::GestureClick::new();
    let window = window.downgrade();
    click.connect_released(move |_, _, _, _| window.upgrade().into_iter().for_each(|w| w.close()));
    area.add_controller(click);
    area
}
