//! The Settings window: private local SQLite cache toggle for instant startup, reading, and full-mailbox `~` Recall search.

use gtk::{glib, glib::clone, prelude::*};
use omui::tr;
use std::rc::Rc;

use super::{Ui, bind_title, tool_window};

pub fn show(ui: &Rc<Ui>) {
    let (window, root, heading) = tool_window(ui, "settings", 460);
    bind_title(&window, "Settings");
    omui::i18n::bind_label(&heading, "Settings");

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.set_margin_start(14);
    row.set_margin_end(14);
    let label = gtk::Label::builder().xalign(0.0).hexpand(true).build();
    omui::i18n::bind_label(&label, "Local cache");
    let switch = gtk::Switch::builder()
        .active(ui.cache_enabled())
        .valign(gtk::Align::Center)
        .build();
    omui::i18n::bind(&switch, |s| {
        s.update_property(&[gtk::accessible::Property::Label(&tr("Local cache"))]);
    });
    row.append(&label);
    row.append(&switch);
    root.append(&row);

    let note = omui::label("", "column-sub");
    note.set_wrap(true);
    note.set_xalign(0.0);
    omui::i18n::bind_label(
        &note,
        "Keeps recent conversations and headers in a private local database for instant startup, reading, and ~ search. Turning off deletes it.",
    );
    root.append(&note);

    switch.connect_state_set(clone!(
        #[weak]
        ui,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |sw, enabled| {
            if let Err(e) = ui.set_cache_enabled(enabled) {
                ui.shell.toast(&omui::tr!("Couldn't update settings: {}", e));
                sw.set_active(!enabled);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    ));

    window.present();
}
