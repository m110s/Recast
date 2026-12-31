mod config;
mod queue;
mod sidebar;
mod theme_picker;
mod window;
mod window_state;

use adw::prelude::*;
use gtk::{gio, glib};

// Logika bez UI-ja, zajednička sa Windows verzijom (`windows/`).
use recast_core::{catalog, encode, media, player, recent, report, settings, speed, system, util};

use window::Window;

fn main() -> glib::ExitCode {
    gio::resources_register_include!("recast.gresource").expect("GResource nije registrovan");

    player::set_system_player(player::SystemPlayer { name: system_player_name, open: open_system_player });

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
        apply_color_scheme(settings::get().color_scheme);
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

/// Ime podrazumevanog plejera za MKV („MPVg“), za „System Default (…)“.
fn system_player_name() -> Option<String> {
    gio::AppInfo::default_for_type("video/x-matroska", false).map(|a| a.display_name().to_string())
}

fn open_system_player(path: &std::path::Path) {
    let uri = gio::File::for_path(path).uri();
    let _ = gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>);
}

pub fn apply_color_scheme(scheme: settings::ColorScheme) {
    use settings::ColorScheme::*;
    adw::StyleManager::default().set_color_scheme(match scheme {
        Light => adw::ColorScheme::ForceLight,
        Auto => adw::ColorScheme::Default,
        Dark => adw::ColorScheme::ForceDark,
    });
}
