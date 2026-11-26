//! Preferences (Ctrl+,) i Keyboard Shortcuts (Ctrl+?).
//! Spisak prečica mora da prati `main.rs` (set_accels_for_action).

use adw::prelude::*;

use super::Window;
use crate::settings::{self, ColorScheme};

impl Window {
    pub(super) fn show_preferences(&self) {
        let current = settings::load();

        let page = adw::PreferencesPage::builder()
            .title("General")
            .icon_name("preferences-system-symbolic")
            .build();

        // Appearance: Light / Auto / Dark kao u Flacsmith-u (AdwToggleGroup direktno u grupi).
        let appearance = adw::PreferencesGroup::builder().title("Appearance").build();
        let theme = adw::ToggleGroup::builder().homogeneous(true).hexpand(true).build();
        theme.add_css_class("theme-toggle-group");
        for (name, label) in [("light", "Light"), ("auto", "Auto"), ("dark", "Dark")] {
            theme.add(adw::Toggle::builder().name(name).label(label).build());
        }
        theme.set_active_name(Some(current.color_scheme.name()));
        theme.connect_active_name_notify(|g| {
            let scheme = ColorScheme::from_name(g.active_name().as_deref().unwrap_or("auto"));
            scheme.apply();
            let mut s = settings::load();
            s.color_scheme = scheme;
            settings::save(&s);
        });
        appearance.add(&theme);
        page.add(&appearance);

        let dialog = adw::PreferencesDialog::new();
        dialog.add(&page);
        dialog.present(Some(self));
    }

    pub(super) fn show_shortcuts(&self) {
        let dialog = adw::ShortcutsDialog::new();
        let section = |title: &str, items: &[(&str, &str)]| {
            let s = adw::ShortcutsSection::new(Some(title));
            for (name, accel) in items {
                s.add(adw::ShortcutsItem::new(name, accel));
            }
            dialog.add(s);
        };
        section(
            "General",
            &[
                ("Add Folders", "<Control>o"),
                ("Add Files", "<Control><Shift>o"),
                ("Add Job to Queue", "<Control>Return"),
                ("Clear Queue", "<Control><Shift>Delete"),
                ("Recent", "<Control><Shift>r"),
                ("System Check", "<Control>i"),
                ("Preferences", "<Control>comma"),
                ("Keyboard Shortcuts", "<Control>question"),
                ("Close Window", "<Control>w"),
                ("Quit", "<Control>q"),
            ],
        );
        section(
            "Sidebar",
            &[
                ("Files", "<Alt>1"),
                ("Info", "<Alt>2"),
                ("Queue", "<Alt>3"),
                ("Remove Job from Queue", "Delete"),
                ("Return Job to Work", "Return"),
            ],
        );
        // Prečice explorera (src/sidebar/file_browser.rs, setup_shortcuts) — važe kad je fokus u listi.
        section(
            "Files",
            &[
                ("Open as Job", "Return"),
                ("Add to Queue", "<Control>Return"),
                ("Parent Folder", "BackSpace"),
                ("Close Search / Parent Folder", "Escape"),
                ("Select All", "<Control>a"),
                ("Copy", "<Control>c"),
                ("Cut", "<Control>x"),
                ("Paste", "<Control>v"),
                ("Rename", "F2"),
                ("New Folder", "<Control><Shift>n"),
                ("Copy Path", "<Control><Shift>c"),
                ("Move to Trash", "Delete"),
                ("Delete Permanently", "<Shift>Delete"),
                ("Refresh", "F5"),
                ("Context Menu", "Menu"),
            ],
        );
        dialog.present(Some(self));
    }
}
