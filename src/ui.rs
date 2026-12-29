//! The window: the disks down the left; the chosen disk's map and its
//! partitions and free space; and what can be done to the one chosen. Every
//! change goes to the helper, which checks it again; macOS's partitions are
//! shown with no actions at all.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use adw::prelude::*;
use gtk::{gio, glib};

use eclipse_partitions::{Disk, Segment, fs_name, human, kind_name};

use crate::client::{Helper, request};
use crate::map::{self, DiskMap};

type Shared = Arc<Mutex<Option<Helper>>>;

/// What a new partition holds: (shown, gpart type, file system to make).
const NEW_USES: &[(&str, &str, &str)] = &[
    ("FreeBSD UFS", "freebsd-ufs", "ufs"),
    ("FreeBSD ZFS: a new pool", "freebsd-zfs", "zfs"),
    ("FAT32: macOS reads and writes it too", "ms-basic-data", "fat32"),
    ("FreeBSD swap", "freebsd-swap", ""),
    ("Nothing yet: an empty FreeBSD UFS partition", "freebsd-ufs", ""),
];

/// The file systems Format makes: (shown, format's name).
const FORMATS: &[(&str, &str)] = &[("FreeBSD UFS", "ufs"), ("FreeBSD ZFS: a new pool", "zfs"), ("FAT32: macOS reads and writes it too", "fat32")];

struct Ui {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    stack: gtk::Stack,
    helper: Shared,
    disks: RefCell<Vec<Disk>>,
    current: Cell<usize>,
    sidebar: gtk::ListBox,
    title: gtk::Label,
    subtitle: gtk::Label,
    map: DiskMap,
    list: gtk::ListBox,
    chosen: Cell<Option<usize>>,
    note: gtk::Label,
    new_part: gtk::Button,
    format: gtk::Button,
    resize: gtk::Button,
    label: gtk::Button,
    boot: gtk::Button,
    delete: gtk::Button,
    failed: adw::StatusPage,
}

fn button(label: &str, icon: &str) -> gtk::Button {
    let content = adw::ButtonContent::builder().label(label).icon_name(icon).build();
    gtk::Button::builder().child(&content).build()
}

/// GB (powers of 1000) to sectors.
fn sectors_of(gb: f64, sector_size: u64) -> u64 {
    (gb * 1e9 / sector_size as f64).floor() as u64
}

fn gb_of(sectors: u64, sector_size: u64) -> f64 {
    sectors as f64 * sector_size as f64 / 1e9
}

impl Ui {
    fn disk(&self) -> Option<Disk> {
        self.disks.borrow().get(self.current.get()).cloned()
    }

    fn segment(&self) -> Option<Segment> {
        let i = self.chosen.get()?;
        self.disk()?.segments.get(i).cloned()
    }

    fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::builder().title(text).timeout(6).build());
    }

    /// Starts the helper (once), then lists the disks.
    fn connect(self: &Rc<Self>) {
        let ui = self.clone();
        let helper = self.helper.clone();
        glib::spawn_future_local(async move {
            let started = gio::spawn_blocking(move || {
                let mut h = helper.lock().unwrap();
                if h.is_none() {
                    *h = Some(Helper::start()?);
                }
                Ok::<(), String>(())
            })
            .await
            .unwrap_or_else(|_| Err("The helper could not start.".into()));
            match started {
                Ok(()) => ui.refresh(),
                Err(e) => {
                    ui.failed.set_description(Some(&e));
                    ui.stack.set_visible_child_name("failed");
                }
            }
        });
    }

    /// The disks afresh; the chosen disk stays chosen.
    fn refresh(self: &Rc<Self>) {
        let ui = self.clone();
        let helper = self.helper.clone();
        glib::spawn_future_local(async move {
            let got = gio::spawn_blocking(move || helper.lock().unwrap().as_mut().map(|h| h.disks()).unwrap_or_else(|| Err("no helper".into())))
                .await
                .unwrap_or_else(|_| Err("The disks could not be read.".into()));
            match got {
                Ok(disks) => {
                    *ui.disks.borrow_mut() = disks;
                    ui.fill_sidebar();
                    ui.stack.set_visible_child_name("disks");
                }
                Err(e) => ui.toast(&e),
            }
        });
    }

    fn fill_sidebar(self: &Rc<Self>) {
        self.sidebar.remove_all();
        let disks = self.disks.borrow();
        for d in disks.iter() {
            let b = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_top(6).margin_bottom(6).margin_start(6).build();
            let name = gtk::Label::builder().label(if d.descr.is_empty() { &d.name } else { &d.descr }).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
            let sub = gtk::Label::builder().label(format!("{}, {}", d.name, human(d.size()))).xalign(0.0).build();
            sub.add_css_class("caption");
            sub.add_css_class("dim-label");
            b.append(&name);
            b.append(&sub);
            let row = gtk::ListBoxRow::builder().child(&b).build();
            self.sidebar.append(&row);
        }
        let at = self.current.get().min(disks.len().saturating_sub(1));
        drop(disks);
        self.current.set(at);
        if let Some(row) = self.sidebar.row_at_index(at as i32) {
            self.sidebar.select_row(Some(&row));
        }
        self.show_disk();
    }

    /// The chosen disk: its map and its stretches, nothing chosen.
    fn show_disk(self: &Rc<Self>) {
        let Some(d) = self.disk() else { return };
        self.title.set_label(if d.descr.is_empty() { &d.name } else { &d.descr });
        self.subtitle.set_label(&if d.scheme.is_empty() {
            format!("{}, {}: no partition table, so nothing here is changed", d.name, human(d.size()))
        } else {
            format!("{}, {}, {} partition table", d.name, human(d.size()), d.scheme)
        });
        self.map.set_segments(d.segments.clone(), d.sector_size);
        self.list.remove_all();
        for s in &d.segments {
            let (title, subtitle) = match &s.part {
                Some(p) => {
                    let what = if p.fs.is_empty() { kind_name(&p.kind).to_owned() } else { fs_name(&p.fs).to_owned() };
                    let mut about = Vec::new();
                    match p.free {
                        Some(free) => about.push(format!("{} free", human(free))),
                        None if p.fs == "zfs" => about.push("free space unknown until the pool is imported".into()),
                        None => {}
                    }
                    if !p.label.is_empty() {
                        about.push(format!("label {}", p.label));
                    }
                    if !p.fs_label.is_empty() {
                        about.push(match p.fs.as_str() {
                            "zfs" => format!("pool {}", p.fs_label),
                            "apfs" => format!("volumes: {}", p.fs_label),
                            _ => format!("named {}", p.fs_label),
                        });
                    }
                    if !p.mount.is_empty() {
                        about.push(format!("in use: {}", p.mount));
                    } else if p.open {
                        about.push("in use".into());
                    }
                    if p.attrib.split(',').any(|a| a == "bootme") {
                        about.push("boots first".into());
                    }
                    if !p.protected.is_empty() {
                        about.push(p.protected.clone());
                    }
                    (format!("Partition {}: {what}, {}", p.index, human(d.bytes(s.sectors()))), about.join(" · "))
                }
                None => (format!("Free space, {}", human(d.bytes(s.sectors()))), String::new()),
            };
            let row = adw::ActionRow::builder().title(title).subtitle(subtitle).activatable(true).build();
            let sw = gtk::DrawingArea::builder().content_width(14).content_height(14).valign(gtk::Align::Center).build();
            let seg = s.clone();
            sw.set_draw_func(move |area, cr, w, h| {
                let fg = area.color();
                map::rounded(cr, 1.0, 1.0, f64::from(w) - 2.0, f64::from(h) - 2.0, 4.0);
                if seg.part.is_none() {
                    cr.set_source_rgba(fg.red().into(), fg.green().into(), fg.blue().into(), 0.4);
                    cr.set_line_width(1.2);
                    cr.set_dash(&[3.0, 2.0], 0.0);
                    let _ = cr.stroke();
                } else {
                    let (c, a) = map::colour(&seg, &fg);
                    cr.set_source_rgba(c.red().into(), c.green().into(), c.blue().into(), f64::from(c.alpha()) * a);
                    let _ = cr.fill();
                }
            });
            row.add_prefix(&sw);
            if s.part.as_ref().is_some_and(|p| !p.protected.is_empty()) {
                row.add_suffix(&gtk::Image::from_icon_name("changes-prevent-symbolic"));
            }
            self.list.append(&row);
        }
        self.choose(None);
    }

    /// Stretch `i` of the disk chosen: ringed on the map, selected in the
    /// list, and its actions offered.
    fn choose(&self, i: Option<usize>) {
        self.chosen.set(i);
        self.map.set_chosen(i);
        match i.and_then(|i| self.list.row_at_index(i as i32)) {
            Some(row) => self.list.select_row(Some(&row)),
            None => self.list.unselect_all(),
        }
        self.update_actions();
    }

    fn update_actions(&self) {
        let all = [&self.new_part, &self.format, &self.resize, &self.label, &self.boot, &self.delete];
        for b in all {
            b.set_visible(false);
            b.set_sensitive(true);
            b.set_tooltip_text(None);
        }
        let (Some(d), Some(s)) = (self.disk(), self.segment()) else {
            self.note.set_label("Choose a partition or free space, on the map or in the list.");
            return;
        };
        let Some(p) = &s.part else {
            self.note.set_label("Free space: a new partition can go here.");
            self.new_part.set_visible(true);
            return;
        };
        if !p.protected.is_empty() {
            self.note.set_label(&format!("{}: shown, never changed here.", p.protected));
            return;
        }
        for b in [&self.format, &self.resize, &self.label, &self.delete] {
            b.set_visible(true);
        }
        let in_use = if p.mount.is_empty() { "in use".to_owned() } else { format!("in use ({})", p.mount) };
        if p.open {
            for b in [&self.format, &self.delete] {
                b.set_sensitive(false);
                b.set_tooltip_text(Some(&format!("It's {in_use}: unmount it (or export its pool) first.")));
            }
            self.note.set_label(&format!("Partition {} is {in_use}: it can be grown or labelled, not erased.", p.index));
        } else {
            self.note.set_label(&format!("Partition {}.", p.index));
        }
        // FreeBSD grows UFS and ZFS, and can't resize FAT or APFS.
        let room = self.room_after(&d, &s);
        let resizable = match p.fs.as_str() {
            "ufs" | "zfs" => room > 0,
            "" => true,
            _ => false,
        };
        self.resize.set_sensitive(resizable);
        if !resizable {
            self.resize.set_tooltip_text(Some(if matches!(p.fs.as_str(), "ufs" | "zfs") {
                "There's no free space right after it to grow into."
            } else {
                "FreeBSD can't resize this file system."
            }));
        }
        if p.kind.starts_with("freebsd-") {
            self.boot.set_visible(true);
            let on = p.attrib.split(',').any(|a| a == "bootme");
            self.boot.set_child(Some(&adw::ButtonContent::builder().label(if on { "Don't boot first" } else { "Boot first" }).icon_name("go-top-symbolic").build()));
            self.boot.set_tooltip_text(Some("The boot menu puts partitions marked to boot first (GPT's bootme) at the top."));
        }
    }

    /// The free sectors right after stretch `s`.
    fn room_after(&self, d: &Disk, s: &Segment) -> u64 {
        d.segments.iter().find(|n| n.part.is_none() && n.start == s.end + 1).map(Segment::sectors).unwrap_or(0)
    }

    /// Sends requests in turn, then lists the disks again; says what failed.
    fn run(self: &Rc<Self>, requests: Vec<String>, done: &'static str) {
        let ui = self.clone();
        let helper = self.helper.clone();
        self.window.set_sensitive(false);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                let mut h = helper.lock().unwrap();
                let h = h.as_mut().ok_or("no helper")?;
                let mut out = Vec::new();
                for r in &requests {
                    // A create's new partition number goes into what follows it.
                    let r = r.replace("{created}", out.iter().find_map(|l: &String| l.strip_prefix("created\t")).unwrap_or(""));
                    out.extend(h.call(&r)?);
                }
                Ok::<_, String>(())
            })
            .await
            .unwrap_or_else(|_| Err("The helper stopped.".into()));
            ui.window.set_sensitive(true);
            match result {
                Ok(()) => ui.toast(done),
                Err(e) => {
                    let d = adw::AlertDialog::new(Some("That didn't work"), Some(&e));
                    d.add_response("ok", "OK");
                    d.present(Some(&ui.window));
                }
            }
            ui.refresh();
        });
    }

    /// A dialog with `rows` below its text; `go` gets called on `verb`.
    fn ask(self: &Rc<Self>, heading: &str, body: &str, rows: &[&gtk::Widget], verb: &str, destructive: bool, go: impl Fn() + 'static) {
        let d = adw::AlertDialog::new(Some(heading), Some(body));
        if !rows.is_empty() {
            let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
            list.add_css_class("boxed-list");
            for r in rows {
                list.append(*r);
            }
            d.set_extra_child(Some(&list));
        }
        d.add_responses(&[("cancel", "Cancel"), ("go", verb)]);
        d.set_response_appearance("go", if destructive { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
        d.set_default_response(Some(if destructive { "cancel" } else { "go" }));
        d.set_close_response("cancel");
        d.connect_response(Some("go"), move |_, _| go());
        d.present(Some(&self.window));
    }

    fn size_row(title: &str, min_gb: f64, max_gb: f64, value: f64) -> adw::SpinRow {
        let adj = gtk::Adjustment::new(value, min_gb, max_gb, 1.0, 10.0, 0.0);
        adw::SpinRow::builder().title(title).subtitle(format!("Up to {max_gb:.2} GB")).adjustment(&adj).digits(2).build()
    }

    fn new_partition(self: &Rc<Self>) {
        let (Some(d), Some(s)) = (self.disk(), self.segment()) else { return };
        let max_gb = gb_of(s.sectors(), d.sector_size);
        let uses = adw::ComboRow::builder().title("For").model(&gtk::StringList::new(&NEW_USES.iter().map(|u| u.0).collect::<Vec<_>>())).build();
        let size = Self::size_row("Size (GB)", 0.01_f64.min(max_gb), max_gb, max_gb);
        let label = adw::EntryRow::builder().title("GPT label (optional)").build();
        let name = adw::EntryRow::builder().title("Pool name").text("tank").build();
        let set_name = {
            let (uses, name) = (uses.clone(), name.clone());
            move || {
                let fs = NEW_USES.get(uses.selected() as usize).map(|u| u.2).unwrap_or("");
                name.set_visible(fs == "zfs" || fs == "fat32" || fs == "ufs");
                name.set_title(match fs {
                    "zfs" => "Pool name",
                    "fat32" => "Volume name (up to 11 letters)",
                    _ => "File system label (optional)",
                });
            }
        };
        set_name();
        uses.connect_selected_notify(move |_| set_name());
        let ui = self.clone();
        let (u2, s2, l2, n2) = (uses.clone(), size.clone(), label.clone(), name.clone());
        self.ask(
            "New partition",
            &format!("In the {} of free space on {}.", human(d.bytes(s.sectors())), d.name),
            &[uses.upcast_ref(), size.upcast_ref(), label.upcast_ref(), name.upcast_ref()],
            "Create",
            false,
            move || {
                let (_, kind, fs) = NEW_USES[u2.selected() as usize];
                // All of it when asked for all (gb rounding aside).
                let mut count = sectors_of(s2.value(), d.sector_size).min(s.sectors());
                if s2.value() >= max_gb - 0.005 {
                    count = s.sectors();
                }
                // gpart aligns the start to 4 KiB: leave it the room.
                let slack = 4096 / d.sector_size.max(1);
                if count + slack > s.sectors() && slack > 1 {
                    count = s.sectors() - slack;
                }
                let (start, count) = (s.start.to_string(), count.to_string());
                let mut reqs = vec![request(&["create", &d.name, &start, &count, kind, l2.text().trim()])];
                if !fs.is_empty() {
                    reqs.push(request(&["format", &d.name, "{created}", fs, n2.text().trim()]));
                }
                ui.run(reqs, "The partition was made.");
            },
        );
    }

    fn format_partition(self: &Rc<Self>) {
        let (Some(d), Some(s)) = (self.disk(), self.segment()) else { return };
        let Some(p) = s.part.clone() else { return };
        let fs = adw::ComboRow::builder().title("File system").model(&gtk::StringList::new(&FORMATS.iter().map(|f| f.0).collect::<Vec<_>>())).build();
        let name = adw::EntryRow::builder().title("File system label (optional)").build();
        let set_name = {
            let (fs, name) = (fs.clone(), name.clone());
            move || {
                let f = FORMATS.get(fs.selected() as usize).map(|f| f.1).unwrap_or("ufs");
                name.set_title(match f {
                    "zfs" => "Pool name",
                    "fat32" => "Volume name (up to 11 letters)",
                    _ => "File system label (optional)",
                });
                if f == "zfs" && name.text().is_empty() {
                    name.set_text("tank");
                }
            }
        };
        set_name();
        fs.connect_selected_notify(move |_| set_name());
        let ui = self.clone();
        let (f2, n2) = (fs.clone(), name.clone());
        let what = if p.fs.is_empty() { kind_name(&p.kind).to_owned() } else { fs_name(&p.fs).to_owned() };
        self.ask(
            &format!("Erase partition {}?", p.index),
            &format!("Everything on it ({what}, {}) will be lost. No other partition is changed.", human(d.bytes(s.sectors()))),
            &[fs.upcast_ref(), name.upcast_ref()],
            "Erase and Format",
            true,
            move || {
                let f = FORMATS[f2.selected() as usize].1;
                ui.run(vec![request(&["format", &d.name, &p.index.to_string(), f, n2.text().trim()])], "The partition was formatted.");
            },
        );
    }

    fn resize_partition(self: &Rc<Self>) {
        let (Some(d), Some(s)) = (self.disk(), self.segment()) else { return };
        let Some(p) = s.part.clone() else { return };
        let now = gb_of(s.sectors(), d.sector_size);
        let max = gb_of(s.sectors() + self.room_after(&d, &s), d.sector_size);
        // Only grown, when it holds UFS or ZFS.
        let min = if p.fs.is_empty() { 0.01_f64.min(now) } else { now };
        let size = Self::size_row("Size (GB)", min, max, max);
        let ui = self.clone();
        let s2 = size.clone();
        let body = if p.fs.is_empty() {
            "It holds no file system yet, so it can grow or shrink.".to_owned()
        } else {
            format!("Its {} grows with it (it can't be made smaller).", fs_name(&p.fs))
        };
        self.ask(&format!("Resize partition {}", p.index), &body, &[size.upcast_ref()], "Resize", false, move || {
            let mut count = sectors_of(s2.value(), d.sector_size);
            if s2.value() >= max - 0.005 {
                count = s.sectors() + ui.room_after(&d, &s);
            }
            if p.fs.is_empty() || count >= s.sectors() {
                ui.run(vec![request(&["resize", &d.name, &p.index.to_string(), &count.to_string()])], "The partition was resized.");
            }
        });
    }

    fn label_partition(self: &Rc<Self>) {
        let (Some(d), Some(s)) = (self.disk(), self.segment()) else { return };
        let Some(p) = s.part.clone() else { return };
        let label = adw::EntryRow::builder().title("GPT label").text(&p.label).build();
        let ui = self.clone();
        let l2 = label.clone();
        self.ask(&format!("Label partition {}", p.index), "Its name in the partition table (/dev/gpt/<label>).", &[label.upcast_ref()], "Label", false, move || {
            ui.run(vec![request(&["label", &d.name, &p.index.to_string(), l2.text().trim()])], "The label was set.");
        });
    }

    fn toggle_boot(self: &Rc<Self>) {
        let (Some(d), Some(s)) = (self.disk(), self.segment()) else { return };
        let Some(p) = s.part else { return };
        let on = p.attrib.split(',').any(|a| a == "bootme");
        self.run(vec![request(&["bootme", &d.name, &p.index.to_string(), if on { "off" } else { "on" }])], if on { "It no longer boots first." } else { "It boots first now." });
    }

    fn delete_partition(self: &Rc<Self>) {
        let (Some(d), Some(s)) = (self.disk(), self.segment()) else { return };
        let Some(p) = s.part.clone() else { return };
        let what = if p.fs.is_empty() { kind_name(&p.kind).to_owned() } else { fs_name(&p.fs).to_owned() };
        let ui = self.clone();
        self.ask(
            &format!("Delete partition {}?", p.index),
            &format!("It ({what}, {}) and everything on it will be gone; its space becomes free space.", human(d.bytes(s.sectors()))),
            &[],
            "Delete",
            true,
            move || ui.run(vec![request(&["delete", &d.name, &p.index.to_string()])], "The partition was deleted."),
        );
    }
}

pub fn build(app: &adw::Application) {
    // The map's clicks choose, through the Ui it is part of (set below).
    let owner: Rc<RefCell<std::rc::Weak<Ui>>> = Rc::default();
    let map = {
        let owner = owner.clone();
        DiskMap::new(move |i| {
            if let Some(u) = owner.borrow().upgrade() {
                u.choose(Some(i));
            }
        })
    };
    let ui = Rc::new(Ui {
        window: adw::ApplicationWindow::builder().application(app).title("Partitions").default_width(980).default_height(700).build(),
        toasts: adw::ToastOverlay::new(),
        stack: gtk::Stack::new(),
        helper: Arc::new(Mutex::new(None)),
        disks: RefCell::new(Vec::new()),
        current: Cell::new(0),
        sidebar: gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Single).width_request(230).build(),
        title: gtk::Label::builder().xalign(0.0).css_classes(["title-2"]).build(),
        subtitle: gtk::Label::builder().xalign(0.0).css_classes(["dim-label"]).wrap(true).build(),
        map,
        list: gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Single).css_classes(["boxed-list"]).build(),
        chosen: Cell::new(None),
        note: gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["dim-label"]).build(),
        new_part: button("New partition", "list-add-symbolic"),
        format: button("Format", "edit-clear-all-symbolic"),
        resize: button("Resize", "zoom-fit-best-symbolic"),
        label: button("Label", "tag-symbolic"),
        boot: button("Boot first", "go-top-symbolic"),
        delete: button("Delete", "user-trash-symbolic"),
        failed: adw::StatusPage::builder().icon_name("dialog-error-symbolic").title("The disks can't be read").build(),
    });
    *owner.borrow_mut() = Rc::downgrade(&ui);
    ui.sidebar.add_css_class("navigation-sidebar");
    ui.delete.add_css_class("destructive-action");
    ui.new_part.add_css_class("suggested-action");

    let header = adw::HeaderBar::builder().show_start_title_buttons(false).show_end_title_buttons(false).build();
    let refresh = gtk::Button::from_icon_name("view-refresh-symbolic");
    refresh.set_tooltip_text(Some("Read the disks again"));
    header.pack_start(&refresh);
    header.pack_end(&crate::close::close_button(&ui.window));

    // The disk's page.
    let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_top(24).margin_bottom(24).margin_start(24).margin_end(24).build();
    page.append(&ui.title);
    page.append(&ui.subtitle);
    page.append(&ui.map.area);
    let legend = gtk::Box::builder().spacing(16).build();
    for (kind, text) in map::LEGEND {
        let item = gtk::Box::builder().spacing(6).build();
        item.append(&map::swatch(kind));
        let l = gtk::Label::new(Some(text));
        l.add_css_class("caption");
        item.append(&l);
        legend.append(&item);
    }
    page.append(&legend);
    page.append(&ui.list);
    page.append(&ui.note);
    let actions = gtk::Box::builder().spacing(8).build();
    for b in [&ui.new_part, &ui.format, &ui.resize, &ui.label, &ui.boot] {
        actions.append(b);
    }
    let spacer = gtk::Box::builder().hexpand(true).build();
    actions.append(&spacer);
    actions.append(&ui.delete);
    page.append(&actions);
    let scroll = gtk::ScrolledWindow::builder().child(&page).hscrollbar_policy(gtk::PolicyType::Never).hexpand(true).build();

    let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let side = gtk::ScrolledWindow::builder().child(&ui.sidebar).hscrollbar_policy(gtk::PolicyType::Never).build();
    body.append(&side);
    body.append(&gtk::Separator::new(gtk::Orientation::Vertical));
    body.append(&scroll);

    let waiting = adw::StatusPage::builder().title("Reading the disks").description("The changes are root's: an administrator's password may be asked for.").build();
    waiting.set_child(Some(&adw::Spinner::builder().width_request(32).height_request(32).build()));
    let retry = gtk::Button::builder().label("Try again").halign(gtk::Align::Center).css_classes(["pill", "suggested-action"]).build();
    ui.failed.set_child(Some(&retry));
    ui.stack.add_named(&waiting, Some("waiting"));
    ui.stack.add_named(&body, Some("disks"));
    ui.stack.add_named(&ui.failed, Some("failed"));
    ui.toasts.set_child(Some(&ui.stack));
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&ui.toasts));
    ui.window.set_content(Some(&view));

    {
        let u = ui.clone();
        refresh.connect_clicked(move |_| u.refresh());
        let u = ui.clone();
        retry.connect_clicked(move |_| {
            u.stack.set_visible_child_name("waiting");
            u.connect();
        });
        let u = ui.clone();
        ui.sidebar.connect_row_selected(move |_, row| {
            if let Some(r) = row {
                if r.index() as usize != u.current.get() {
                    u.current.set(r.index() as usize);
                    u.show_disk();
                }
            }
        });
        let u = ui.clone();
        ui.list.connect_row_activated(move |_, row| u.choose(Some(row.index() as usize)));
        let u = ui.clone();
        ui.new_part.connect_clicked(move |_| u.new_partition());
        let u = ui.clone();
        ui.format.connect_clicked(move |_| u.format_partition());
        let u = ui.clone();
        ui.resize.connect_clicked(move |_| u.resize_partition());
        let u = ui.clone();
        ui.label.connect_clicked(move |_| u.label_partition());
        let u = ui.clone();
        ui.boot.connect_clicked(move |_| u.toggle_boot());
        let u = ui.clone();
        ui.delete.connect_clicked(move |_| u.delete_partition());
    }
    ui.window.present();
    ui.connect();
}
