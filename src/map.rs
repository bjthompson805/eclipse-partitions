//! A disk drawn to scale: each partition coloured by what's on it, macOS's
//! dimmed, free space as an outline, the chosen stretch ringed. The part of a
//! file system that's in use is solid, the rest of it paler. Click one to
//! choose it.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{cairo, gdk};

use eclipse_partitions::Segment;

fn set(cr: &cairo::Context, c: &gdk::RGBA, alpha: f64) {
    cr.set_source_rgba(c.red().into(), c.green().into(), c.blue().into(), f64::from(c.alpha()) * alpha);
}

fn rgb(hex: u32) -> gdk::RGBA {
    gdk::RGBA::new(((hex >> 16) & 0xff) as f32 / 255.0, ((hex >> 8) & 0xff) as f32 / 255.0, (hex & 0xff) as f32 / 255.0, 1.0)
}

/// A segment's colour and how strongly: by its file system (GNOME's
/// palette), macOS's in the text colour, faint.
pub fn colour(s: &Segment, fg: &gdk::RGBA) -> (gdk::RGBA, f64) {
    let Some(p) = &s.part else { return (fg.clone(), 0.0) };
    if !p.protected.is_empty() {
        return (fg.clone(), 0.16);
    }
    match p.fs.as_str() {
        "zfs" => (adw::StyleManager::default().accent_color_rgba(), 1.0),
        "ufs" => (rgb(0xc061cb), 1.0),
        "msdosfs" => (rgb(0x33d17a), 1.0),
        "apfs" => (fg.clone(), 0.45),
        _ if p.kind == "freebsd-swap" => (rgb(0xf6d32d), 1.0),
        _ => (fg.clone(), 0.32),
    }
}

/// The legend's entries: (sample segment kind, text).
pub const LEGEND: &[(&str, &str)] = &[("zfs", "ZFS"), ("ufs", "UFS"), ("msdosfs", "FAT"), ("other", "Other"), ("macos", "macOS's (kept)"), ("free", "Free space")];

pub fn legend_colour(kind: &str, fg: &gdk::RGBA) -> (gdk::RGBA, f64) {
    use eclipse_partitions::Part;
    let part = |fs: &str, protected: &str| Segment { start: 0, end: 0, part: Some(Part { fs: fs.into(), protected: protected.into(), ..Default::default() }) };
    match kind {
        "free" => (fg.clone(), 0.0),
        "macos" => colour(&part("", "x"), fg),
        "other" => colour(&part("", ""), fg),
        k => colour(&part(k, ""), fg),
    }
}

fn extents(segments: &[Segment], width: f64) -> Vec<(f64, f64)> {
    const MIN: f64 = 8.0;
    let total: f64 = segments.iter().map(|s| s.sectors() as f64).sum::<f64>().max(1.0);
    let raw: Vec<f64> = segments.iter().map(|s| (s.sectors() as f64 / total * width).max(MIN)).collect();
    let scale = width / raw.iter().sum::<f64>().max(1.0);
    let mut x = 0.0;
    raw.iter()
        .map(|w| {
            let e = (x, w * scale);
            x += w * scale;
            e
        })
        .collect()
}

pub fn rounded(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

pub struct DiskMap {
    pub area: gtk::DrawingArea,
    segments: Rc<RefCell<Vec<Segment>>>,
    sector_size: Rc<Cell<u64>>,
    chosen: Rc<RefCell<Option<usize>>>,
}

impl DiskMap {
    /// `pick` gets the position of the segment clicked.
    pub fn new(pick: impl Fn(usize) + 'static) -> DiskMap {
        let area = gtk::DrawingArea::builder().content_height(56).hexpand(true).has_tooltip(true).build();
        let segments: Rc<RefCell<Vec<Segment>>> = Rc::default();
        let chosen: Rc<RefCell<Option<usize>>> = Rc::default();
        let sector_size = Rc::new(Cell::new(512));
        area.set_draw_func({
            let (segments, chosen, sector_size) = (segments.clone(), chosen.clone(), sector_size.clone());
            move |area, cr, w, h| {
                let (w, h) = (f64::from(w), f64::from(h));
                let fg = area.color();
                let segs = segments.borrow();
                for (i, ((x, sw), s)) in extents(&segs, w).iter().zip(segs.iter()).enumerate() {
                    let (x, sw) = (x + 2.0, (sw - 4.0).max(2.0));
                    rounded(cr, x, 2.0, sw, h - 4.0, 8.0);
                    let (c, a) = colour(s, &fg);
                    if s.part.is_none() {
                        // Free space: an outline, dashed.
                        set(cr, &fg, 0.35);
                        cr.set_line_width(1.5);
                        cr.set_dash(&[5.0, 4.0], 0.0);
                        let _ = cr.stroke();
                        cr.set_dash(&[], 0.0);
                    } else {
                        match s.used(sector_size.get()) {
                            Some(used) => {
                                set(cr, &c, a * 0.45);
                                let _ = cr.fill_preserve();
                                let _ = cr.save();
                                cr.clip();
                                cr.rectangle(x, 2.0, sw * used, h - 4.0);
                                set(cr, &c, a);
                                let _ = cr.fill();
                                let _ = cr.restore();
                            }
                            None => {
                                set(cr, &c, a);
                                let _ = cr.fill();
                            }
                        }
                    }
                    if *chosen.borrow() == Some(i) {
                        rounded(cr, x - 1.0, 1.0, sw + 2.0, h - 2.0, 9.0);
                        set(cr, &fg, 0.95);
                        cr.set_line_width(2.5);
                        let _ = cr.stroke();
                    }
                    if let Some(p) = &s.part {
                        if sw > 26.0 {
                            let t = p.index.to_string();
                            cr.set_font_size(13.0);
                            if let Ok(e) = cr.text_extents(&t) {
                                let dark = a >= 0.9;
                                if dark {
                                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
                                } else {
                                    set(cr, &fg, 0.7);
                                }
                                cr.move_to(x + sw / 2.0 - e.width() / 2.0 - e.x_bearing(), h / 2.0 + e.height() / 2.0);
                                let _ = cr.show_text(&t);
                            }
                        }
                    }
                }
            }
        });
        let at = {
            let segments = segments.clone();
            move |width: f64, x: f64| extents(&segments.borrow(), width).iter().position(|(sx, w)| x >= *sx && x < sx + w)
        };
        let at = Rc::new(at);
        area.connect_query_tooltip({
            let (segments, at) = (segments.clone(), at.clone());
            move |area, x, _, _, tip| {
                let Some(i) = at(f64::from(area.width()), f64::from(x)) else { return false };
                let segs = segments.borrow();
                let s = &segs[i];
                tip.set_text(Some(&match &s.part {
                    Some(p) => {
                        let free = p.free.map(|b| format!(", {} free", eclipse_partitions::human(b))).unwrap_or_default();
                        format!("Partition {}: {}{free}", p.index, eclipse_partitions::kind_name(&p.kind))
                    }
                    None => "Free space".into(),
                }));
                true
            }
        });
        let click = gtk::GestureClick::new();
        {
            let a = area.downgrade();
            click.connect_released(move |_, _, x, _| {
                if let Some(area) = a.upgrade() {
                    if let Some(i) = at(f64::from(area.width()), x) {
                        pick(i);
                    }
                }
            });
        }
        area.add_controller(click);
        area.set_cursor_from_name(Some("pointer"));
        DiskMap { area, segments, sector_size, chosen }
    }

    pub fn set_segments(&self, segments: Vec<Segment>, sector_size: u64) {
        self.sector_size.set(sector_size);
        *self.segments.borrow_mut() = segments;
        *self.chosen.borrow_mut() = None;
        self.area.queue_draw();
    }

    pub fn set_chosen(&self, i: Option<usize>) {
        *self.chosen.borrow_mut() = i;
        self.area.queue_draw();
    }
}

/// A legend square.
pub fn swatch(kind: &'static str) -> gtk::DrawingArea {
    let a = gtk::DrawingArea::builder().content_width(14).content_height(14).valign(gtk::Align::Center).build();
    a.set_draw_func(move |area, cr, w, h| {
        let fg = area.color();
        rounded(cr, 1.0, 1.0, f64::from(w) - 2.0, f64::from(h) - 2.0, 4.0);
        if kind == "free" {
            set(cr, &fg, 0.4);
            cr.set_line_width(1.2);
            cr.set_dash(&[3.0, 2.0], 0.0);
            let _ = cr.stroke();
        } else {
            let (c, alpha) = legend_colour(kind, &fg);
            set(cr, &c, alpha);
            let _ = cr.fill();
        }
    });
    a
}
