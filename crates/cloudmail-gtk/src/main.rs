mod cache;
mod drafts;
mod files;
mod format;
mod recall_client;
mod ui;
mod util;

use cloudmail_api as api;
use cloudmail_api::config;

use cloudmail_api::open::Link;
use gtk::{gio, glib, glib::clone, prelude::*};
use std::cell::RefCell;
use std::rc::Rc;

/// The application's name on the session bus, which keeps it to one process: a second start, or a `mailto:` link,
/// reaches the window already open. GApplication only takes a reverse-DNS name with a dot in it, so this one stays
/// what it has always been; what the desktop knows the app by is [`NAME`].
pub const APP_ID: &str = "com.ferdousbhai.Cloudmail";
/// Omarchy's one name for the app: the command, the package, the `.desktop` file, the icon and the Wayland app id.
pub const NAME: &str = "cloudmail";

fn main() -> glib::ExitCode {
    register_catalogs();
    // A launcher entry or a `mailto:` default from before 0.8 names the old `.desktop` file; the app started some
    // other way puts that right too (the CLI does it as well).
    cloudmail_api::desktop::migrate_mimeapps();

    // The main window, made at the first activate or open. The app can outlive it for a moment (a send still under
    // way holds the application), so being started again then makes a new window rather than showing a closed one.
    let main_ui: Rc<RefCell<Option<Rc<ui::Ui>>>> = Rc::default();
    let ensure = move |app: &gtk::Application| {
        let open = main_ui.borrow().clone().filter(|ui| ui.is_open());
        open.unwrap_or_else(|| {
            let ui = ui::Ui::new(app, config::load());
            main_ui.replace(Some(ui.clone()));
            ui
        })
    };

    // An activation with no window of the app's makes the main window; omui brings forward the one there is.
    let activate = {
        let ensure = ensure.clone();
        move |app: &gtk::Application| ensure(app).present()
    };

    // What `cloudmail open <argument>` hands on (`cloudmail_api::open`): a `mailto:` link to write to, or a link of
    // Cloudmail's own for the Screener, a thread or a draft. Started again, the one process gets it here and shows it
    // in the window it has, brought forward.
    let show = move |app: &gtk::Application, uri: &str| {
        let ui = ensure(app);
        ui.present();
        if uri.starts_with("mailto:") {
            ui::compose::open(&ui, util::parse_mailto(uri));
            return;
        }
        match Link::parse(uri) {
            Some(Link::Screener) => ui.show_screener(),
            Some(Link::Thread(id)) => ui.show_thread(&id),
            Some(Link::Draft(id)) => ui.show_draft(&id),
            None => {}
        }
    };

    // omui's application, handed links as well (`HANDLES_OPEN`): its look and language, scripted QA with OMUI_QA=1
    // (dev/qa.sh), and `cloudmail` (NAME, the prgname) to the compositor for every window, the compose windows and
    // dialogs too, so that the launcher, Hyprland's window rules and the icon match it by the one name; GTK alone
    // would give a window of the application the D-Bus id.
    let app = omui::application_opening(APP_ID, NAME, "Cloudmail", include_str!("style.css"), activate, {
        let show = show.clone();
        move |app, files| {
            for file in files {
                show(app, &file.uri());
            }
        }
    });
    // The same by name, `app.open-link` with the link: what scripted QA asks a running app with (dev/qa/open.jsonl),
    // where no session bus carries a second start to it.
    let open_link = gio::SimpleAction::new("open-link", Some(glib::VariantTy::STRING));
    open_link.connect_activate(clone!(
        #[weak]
        app,
        move |_, link| {
            if let Some(link) = link.and_then(|link| link.str()) {
                show(&app, link);
            }
        }
    ));
    app.add_action(&open_link);

    app.run()
}

/// Before anything is translated; omui's own strings are in its catalog. English alone for now: its counted strings
/// have their singular forms here.
fn register_catalogs() {
    omui::i18n::register_all(&[("en", include_str!("i18n/en.json"))]);
    // Scripted QA switches to a language with a few strings of its own (omui's `language` command in
    // dev/qa/language.jsonl), to see the window follow; no build that ships has it.
    #[cfg(feature = "qa")]
    omui::i18n::register("da", include_str!("../dev/qa/da.json"));
}

/// The catalogs, registered once for the tests that read translated text (the app registers them in `main`).
#[cfg(test)]
pub fn test_catalogs() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(register_catalogs);
}

/// What the window says when there is no configuration to read, in the language of the moment.
pub fn setup_hint(e: &cloudmail_api::Error) -> String {
    if e.kind != cloudmail_api::ErrorKind::Config {
        return e.to_string();
    }
    omui::tr!(
        "Cloudmail isn't configured yet.\n\n{}\n\nIf someone invited you, run `cloudmail connect <the invite link>` in a terminal. To run your own, `cloudmail setup you@yourdomain.com` deploys it to your Cloudflare account. Then restart the app.",
        e
    )
}

#[cfg(test)]
mod tests {
    /// `en.json` lists exactly the strings the window translates, counting the app's wrappers that take a literal and
    /// translate it where it is shown.
    #[test]
    fn the_catalogs_match_the_sources() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        omui::i18n::CatalogCheck::new(root.join("src"), root.join("src/i18n"))
            .function("tip_button", 1, false)
            .function("menu_item", 0, false)
            .function("bind_title", 1, false)
            .function("caption", 0, false)
            .arguments("confirm", &[1, 2, 3], false)
            .assert_ok();
    }
}
