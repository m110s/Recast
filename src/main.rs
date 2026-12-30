// Katalog jezika iz mkv-processor-a (doslovna kopija; encoding deo se ne koristi).
#[allow(dead_code)]
mod catalog;
mod catalog_iso639_3;
mod config;
mod encode;
mod media;
mod player;
mod queue;
mod recent;
mod settings;
mod sidebar;
mod speed;
mod system;
mod theme_picker;
mod util;
mod window;
mod window_state;

use adw::prelude::*;
use gtk::{gio, glib};

use window::Window;

fn main() -> glib::ExitCode {
    gio::resources_register_include!("recast.gresource").expect("GResource nije registrovan");

    let app = adw::Application::builder()
        .application_id(config::APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();

    app.connect_startup(|app| {
        // Ikonica prozora (X11, About); na Wayland-u ikonicu daje .desktop fajl sa istim App ID-jem.
        gtk::Window::set_default_icon_name(config::APP_ID);
        let quit = gio::ActionEntry::builder("quit")
            .activate(|app: &adw::Application, _, _| app.quit())
            .build();
        app.add_action_entries([quit]);
        app.set_accels_for_action("app.quit", &["<Control>q"]);
        app.set_accels_for_action("window.close", &["<Control>w"]);
        // Kao u Flacsmith-u: Ctrl+O = folderi, Ctrl+Shift+O = fajlovi.
        app.set_accels_for_action("win.add-folder", &["<Control>o"]);
        app.set_accels_for_action("win.add-files", &["<Control><Shift>o"]);
        app.set_accels_for_action("win.clear-queue", &["<Control><Shift>Delete"]);
        app.set_accels_for_action("win.system-check", &["<Control>i"]);
        app.set_accels_for_action("win.recent", &["<Control><Shift>r"]);
        app.set_accels_for_action("win.preferences", &["<Control>comma"]);
        app.set_accels_for_action("win.shortcuts", &["<Control>question"]);
        app.set_accels_for_action("win.sidebar-tab::files", &["<Alt>1"]);
        app.set_accels_for_action("win.sidebar-tab::videos", &["<Alt>2"]);
        app.set_accels_for_action("win.prev-video", &["<Alt>Page_Up"]);
        app.set_accels_for_action("win.next-video", &["<Alt>Page_Down"]);
        app.set_accels_for_action("win.sidebar-tab::queue", &["<Alt>3"]);
        // Spisak u Keyboard Shortcuts: src/window/dialogs.rs.
        settings::get().color_scheme.apply();
    });

    app.connect_activate(|app| main_window(app).present());

    // `recast film.mkv folder/` — fajlovi sa komandne linije idu direktno u red.
    app.connect_open(|app, files, _| {
        let win = main_window(app);
        win.add_paths(files.iter().filter_map(|f| f.path()).collect());
        win.present();
    });

    app.run()
}

fn main_window(app: &adw::Application) -> Window {
    app.active_window()
        .and_downcast::<Window>()
        .unwrap_or_else(|| Window::new(app))
}
