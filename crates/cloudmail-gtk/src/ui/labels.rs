//! Labels, as Gmail has them beside HEY's boxes: the picker that puts them on a conversation and takes them off (l),
//! with a new one made there, and the dialog that renames, recolours and deletes them (the pencil by "Labels" in the
//! sidebar). A label's name is the user's own and is never translated; its colour is one of the worker's palette.

use gtk::{glib, glib::clone, prelude::*};
use omui::tr;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use super::{Ui, rows};
use crate::api::Label;
use crate::util;

/// The worker's palette (`LABEL_COLORS` in worker/src/labels.ts), in its order.
pub const PALETTE: [&str; 8] = [
    "#d93f0b", "#0e8a16", "#1d76db", "#b60205", "#5319e7", "#fbca04", "#006b75", "#e99695",
];

/// A row of the palette's colours, one of them chosen: the row, and the colour chosen as it changes. `chosen` is
/// called with each new choice.
fn palette(selected: &str, chosen: impl Fn(&str) + 'static) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    row.add_css_class("palette");
    let chosen = Rc::new(chosen);
    let mut first: Option<gtk::ToggleButton> = None;
    for color in PALETTE {
        let swatch = gtk::ToggleButton::builder()
            .child(&rows::color_dot(color))
            .css_classes(["swatch", "flat"])
            .tooltip_text(color)
            .active(color.eq_ignore_ascii_case(selected))
            .build();
        swatch.set_group(first.as_ref());
        if first.is_none() {
            first = Some(swatch.clone());
        }
        let chosen = chosen.clone();
        swatch.connect_toggled(move |swatch| {
            if swatch.is_active() {
                chosen(color);
            }
        });
        row.append(&swatch);
    }
    row
}

/// A check box for one label in the picker: its colour and name, on or off.
fn check(label: &Label, on: bool) -> gtk::CheckButton {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    content.append(&rows::color_dot(&label.color));
    content.append(&gtk::Label::new(Some(&label.name)));
    let check = gtk::CheckButton::builder().active(on).build();
    check.set_child(Some(&content));
    check.update_property(&[gtk::accessible::Property::Label(&label.name)]);
    check
}

/// The labels of the conversation selected or on show, to check and uncheck, and a new one to make with a colour.
pub fn pick(ui: &Rc<Ui>) {
    let Some(client) = ui.client.clone() else { return };
    let Some(thread) = ui.target_thread() else { return };
    util::run(
        move || client.labels(),
        clone!(
            #[weak]
            ui,
            move |result: Result<Vec<Label>, String>| match result {
                Ok(labels) => show_picker(&ui, thread.id.clone(), &thread.labels, labels),
                Err(e) => ui.shell.toast(&e),
            }
        ),
    );
}

struct Picker {
    /// Each label's check box, by the label's ID.
    checks: RefCell<Vec<(String, gtk::CheckButton)>>,
    /// The IDs of the labels the conversation had as the picker opened.
    had: HashSet<String>,
    color: RefCell<String>,
}

fn show_picker(ui: &Rc<Ui>, thread_id: String, on: &[Label], labels: Vec<Label>) {
    let Some(client) = ui.client.clone() else { return };
    let dialog = omui::Dialog::new(Some(""), None);
    dialog.add_response("cancel", "");
    dialog.add_response("apply", "");
    dialog.bind(|dialog| {
        dialog.set_heading(&tr("Labels"));
        dialog.set_response_label("cancel", &omui::i18n::translate("_Cancel"));
        dialog.set_response_label("apply", &tr("Apply"));
    });
    dialog.set_response_appearance("apply", omui::Appearance::Suggested);
    dialog.set_default_response("apply");
    dialog.set_close_response("cancel");

    let state = Rc::new(Picker {
        checks: RefCell::new(Vec::new()),
        had: on.iter().map(|l| l.id.clone()).collect(),
        color: RefCell::new(PALETTE[labels.len() % PALETTE.len()].to_string()),
    });
    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let none = omui::label("", "dim-label");
    omui::i18n::bind_label(&none, "No labels yet: make one below.");
    none.set_xalign(0.0);
    none.set_visible(labels.is_empty());
    list.append(&none);
    for l in &labels {
        let c = check(l, state.had.contains(&l.id));
        list.append(&c);
        state.checks.borrow_mut().push((l.id.clone(), c));
    }
    content.append(&list);
    content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

    // A new label, put on the conversation as it is made.
    let new_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let entry = gtk::Entry::builder().hexpand(true).build();
    omui::i18n::bind(&entry, |entry| {
        entry.set_placeholder_text(Some(&tr("New label")));
        entry.update_property(&[gtk::accessible::Property::Label(&tr("New label"))]);
    });
    new_row.append(&entry);
    let add = gtk::Button::new();
    omui::i18n::bind(&add, |add| add.set_label(&tr("Add")));
    new_row.append(&add);
    content.append(&new_row);
    let colors = palette(&state.color.borrow(), {
        let state = state.clone();
        move |color| *state.color.borrow_mut() = color.to_string()
    });
    content.append(&colors);
    let error = gtk::Label::builder().xalign(0.0).wrap(true).visible(false).build();
    error.add_css_class("trouble");
    content.append(&error);
    dialog.set_extra_child(Some(content.upcast_ref()));
    dialog.set_content_size(360, -1);

    let make = Rc::new(clone!(
        #[weak]
        ui,
        #[weak]
        entry,
        #[weak]
        list,
        #[weak]
        none,
        #[weak]
        error,
        #[strong]
        state,
        #[strong]
        client,
        move || {
            let name = entry.text().trim().to_string();
            if name.is_empty() {
                return;
            }
            let color = state.color.borrow().clone();
            let client = client.clone();
            let state = state.clone();
            util::write(
                move || client.create_label(&name, Some(&color)),
                clone!(
                    #[weak]
                    ui,
                    move |result: Result<Label, String>| match result {
                        Ok(label) => {
                            entry.set_text("");
                            error.set_visible(false);
                            none.set_visible(false);
                            let c = check(&label, true);
                            list.append(&c);
                            state.checks.borrow_mut().push((label.id.clone(), c));
                            ui.load_labels();
                        }
                        Err(e) => {
                            error.set_label(&e);
                            error.set_visible(true);
                        }
                    }
                ),
            );
        }
    ));
    add.connect_clicked({
        let make = make.clone();
        move |_| make()
    });
    entry.connect_activate(move |_| make());

    dialog.connect_response(clone!(
        #[weak]
        ui,
        move |_, id| {
            if id != "apply" {
                return;
            }
            let checks = state.checks.borrow();
            let add: Vec<String> = checks
                .iter()
                .filter(|(id, c)| c.is_active() && !state.had.contains(id))
                .map(|(id, _)| id.clone())
                .collect();
            let remove: Vec<String> = checks
                .iter()
                .filter(|(id, c)| !c.is_active() && state.had.contains(id))
                .map(|(id, _)| id.clone())
                .collect();
            if add.is_empty() && remove.is_empty() {
                return;
            }
            let client = client.clone();
            let thread_id = thread_id.clone();
            util::write(
                move || {
                    client
                        .label_thread(&thread_id, &add, &remove)
                        .map(|labels| (thread_id, labels))
                },
                clone!(
                    #[weak]
                    ui,
                    move |result: Result<(String, Vec<Label>), String>| match result {
                        Ok((id, labels)) => {
                            ui.update_thread(&id, |t| t.labels = labels.clone());
                            ui.load_labels();
                            ui.shell.toast(&tr("Labels changed"));
                        }
                        Err(e) => ui.shell.toast(&omui::tr!("Couldn't update: {}", e)),
                    }
                ),
            );
        }
    ));
    dialog.present(&ui.window);
    entry.set_activates_default(false);
    if labels.is_empty() {
        glib::idle_add_local_once(move || {
            entry.grab_focus();
        });
    }
}

/// One label's line in the manage dialog: what it was, and what its name and colour are now.
struct Line {
    label: Label,
    entry: gtk::Entry,
    color: RefCell<String>,
    row: gtk::Box,
}

/// Renames, recolours and deletes the labels: a line each, with its name to edit, its colour to pick and a button
/// that deletes it (after asking). Save sends the names and colours changed.
pub fn manage(ui: &Rc<Ui>) {
    let Some(client) = ui.client.clone() else { return };
    util::run(
        move || client.labels(),
        clone!(
            #[weak]
            ui,
            move |result: Result<Vec<Label>, String>| match result {
                Ok(labels) => show_manage(&ui, labels),
                Err(e) => ui.shell.toast(&e),
            }
        ),
    );
}

fn show_manage(ui: &Rc<Ui>, labels: Vec<Label>) {
    let Some(client) = ui.client.clone() else { return };
    let dialog = omui::Dialog::new(Some(""), None);
    dialog.add_response("cancel", "");
    dialog.add_response("save", "");
    dialog.bind(|dialog| {
        dialog.set_heading(&tr("Manage labels"));
        dialog.set_response_label("cancel", &omui::i18n::translate("_Cancel"));
        dialog.set_response_label("save", &tr("Save"));
    });
    dialog.set_response_appearance("save", omui::Appearance::Suggested);
    dialog.set_default_response("save");
    dialog.set_close_response("cancel");

    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let none = omui::label("", "dim-label");
    omui::i18n::bind_label(&none, "No labels yet. Press l on a conversation to make one.");
    none.set_xalign(0.0);
    none.set_visible(labels.is_empty());
    content.append(&none);
    let lines: Rc<RefCell<Vec<Rc<Line>>>> = Rc::new(RefCell::new(Vec::new()));
    for l in labels {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let dot = rows::color_dot(&l.color);
        let popover = gtk::Popover::new();
        let colour = gtk::MenuButton::builder()
            .child(&dot)
            .popover(&popover)
            .css_classes(["flat", "swatch"])
            .build();
        let name = l.name.clone();
        omui::i18n::bind(&colour, move |b| {
            b.set_tooltip_text(Some(&omui::tr!("Colour of {}", name)))
        });
        row.append(&colour);
        let entry = gtk::Entry::builder().text(&l.name).hexpand(true).build();
        let name = l.name.clone();
        omui::i18n::bind(&entry, move |entry| {
            entry.update_property(&[gtk::accessible::Property::Label(&omui::tr!("Name of {}", name))]);
        });
        row.append(&entry);
        let delete = omui::icon_button(omui::icons::name::DELETE, "");
        let name = l.name.clone();
        omui::i18n::bind(&delete, move |b| {
            let text = omui::tr!("Delete {}", name);
            b.set_tooltip_text(Some(&text));
            b.update_property(&[gtk::accessible::Property::Label(&text)]);
        });
        row.append(&delete);
        content.append(&row);
        let line = Rc::new(Line {
            color: RefCell::new(l.color.clone()),
            label: l,
            entry,
            row,
        });
        popover.set_child(Some(&palette(&line.color.borrow(), {
            let line = Rc::downgrade(&line);
            let popover = popover.downgrade();
            move |color| {
                let Some(line) = line.upgrade() else { return };
                *line.color.borrow_mut() = color.to_string();
                dot.set_markup(&format!("<span foreground=\"{color}\">⬤</span>"));
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            }
        })));
        delete.connect_clicked(clone!(
            #[weak]
            ui,
            #[strong]
            client,
            #[strong]
            lines,
            #[weak]
            line,
            #[weak]
            content,
            move |button| {
                let name = line.label.name.clone();
                let client = client.clone();
                let lines = lines.clone();
                let id = line.label.id.clone();
                super::ask_destructive(
                    button,
                    move || {
                        (
                            omui::tr!("Delete the label {}?", name),
                            tr("Its conversations stay where they are."),
                            tr("Delete"),
                        )
                    },
                    move || {
                        util::write(
                            move || client.delete_label(&id).map(|()| id),
                            clone!(
                                #[weak]
                                ui,
                                #[weak]
                                content,
                                move |result: Result<String, String>| match result {
                                    Ok(id) => {
                                        lines.borrow_mut().retain(|l| {
                                            if l.label.id == id {
                                                content.remove(&l.row);
                                            }
                                            l.label.id != id
                                        });
                                        ui.labels_changed();
                                        ui.shell.toast(&tr("Label deleted"));
                                    }
                                    Err(e) => ui.shell.toast(&omui::tr!("Couldn't delete the label: {}", e)),
                                }
                            ),
                        );
                    },
                );
            }
        ));
        lines.borrow_mut().push(line);
    }
    dialog.set_extra_child(Some(content.upcast_ref()));
    dialog.set_content_size(380, -1);

    dialog.connect_response(clone!(
        #[weak]
        ui,
        move |_, id| {
            if id != "save" {
                return;
            }
            // Each label whose name or colour changed, as (its ID, the new name, the new colour).
            let changes: Vec<(String, Option<String>, Option<String>)> = lines
                .borrow()
                .iter()
                .filter_map(|l| {
                    let name = l.entry.text().trim().to_string();
                    let name = (!name.is_empty() && name != l.label.name).then_some(name);
                    let color = l.color.borrow().clone();
                    let color = (!color.eq_ignore_ascii_case(&l.label.color)).then_some(color);
                    (name.is_some() || color.is_some()).then(|| (l.label.id.clone(), name, color))
                })
                .collect();
            if changes.is_empty() {
                return;
            }
            let client = client.clone();
            util::write(
                move || -> Result<(), String> {
                    for (id, name, color) in &changes {
                        client
                            .update_label(id, name.as_deref(), color.as_deref())
                            .map_err(|e| e.to_string())?;
                    }
                    Ok(())
                },
                clone!(
                    #[weak]
                    ui,
                    move |result: Result<(), String>| {
                        match result {
                            Ok(()) => ui.shell.toast(&tr("Labels saved")),
                            Err(e) => ui.shell.toast(&omui::tr!("Couldn't save the labels: {}", e)),
                        }
                        ui.labels_changed();
                    }
                ),
            );
        }
    ));
    dialog.present(&ui.window);
}
