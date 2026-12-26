//! eclipse-partitions: a partition manager for FreeBSD. It shows each disk
//! to scale and creates, deletes, formats, grows and labels partitions,
//! through a root helper (eclipse-partitions-helper) that does each change
//! with gpart, newfs, newfs_msdos and zpool, and never touches macOS's own
//! partitions.

mod client;
mod close;
mod map;
mod ui;

use adw::prelude::*;

const APP_ID: &str = "io.github.bjthompson805.EclipsePartitions";

fn main() -> gtk::glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(ui::build);
    app.run()
}
