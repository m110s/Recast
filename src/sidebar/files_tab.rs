// sidebar/files_tab.rs
//! Files tab: explorer (gore) + Bookmarks (dole). Raspored po pravilima Recast
//! sidebara (Torrenter): kartice su `Frame` „view card sidebar-card“, naslov
//! sekcije je IZNAD kartice, sekcije deli blaga linija. Zaglavlje explorera
//! (putanja ↔ pretraga) je deo samog explorera, pa ostaje u kartici.

use gtk::prelude::*;
use gtk::{Box as GtkBox, Button, Frame, Label, Orientation};
use std::path::PathBuf;
use std::rc::Rc;

use super::bookmarks::{BookmarkManager, BookmarksView};
use super::file_browser::FileBrowser;

pub struct FilesTab {
    pub widget: GtkBox,
    pub browser: Rc<FileBrowser>,
    /// Drži BookmarksView živim (signali imaju samo slabe reference)
    pub bookmarks: Rc<BookmarksView>,
}

impl std::fmt::Debug for FilesTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FilesTab").field("browser", &self.browser).finish_non_exhaustive()
    }
}

pub fn create_files_tab(
    window: &impl IsA<gtk::Window>,
    toast_overlay: &adw::ToastOverlay,
    start: Option<PathBuf>,
) -> FilesTab {
    let main_container = GtkBox::new(Orientation::Vertical, 18);
    main_container.set_margin_bottom(12);
    main_container.set_margin_start(12);
    main_container.set_margin_end(12);

    // 1. EXPLORER
    let browser_frame = card();
    browser_frame.set_vexpand(true);

    let header = create_browser_header();
    let browser = FileBrowser::new(window, toast_overlay, &header, start);

    let browser_box = GtkBox::new(Orientation::Vertical, 0);
    browser_box.append(&header.stack);
    browser_box.append(&gtk::Separator::new(Orientation::Horizontal));
    browser_box.append(&browser.widget);
    browser_frame.set_child(Some(&browser_box));

    // 2. BOOKMARKS — naslov iznad kartice, desno „+“ (pravougaono, ne krug)
    let (bookmarks_header, add_bookmark_btn) = create_bookmarks_header_with_button();
    let bookmarks_frame = card();

    let manager = Rc::new(BookmarkManager::new());
    let bookmarks = BookmarksView::new(manager.clone(), &browser);
    bookmarks.sidebar.set_height_request(200);
    bookmarks.sidebar.set_vexpand(false);
    bookmarks_frame.set_child(Some(&bookmarks.sidebar));

    {
        let browser = Rc::downgrade(&browser);
        let manager = manager.clone();
        let bookmarks = Rc::downgrade(&bookmarks);
        let toast_overlay = toast_overlay.clone();
        add_bookmark_btn.connect_clicked(move |_| {
            let (Some(browser), Some(bookmarks)) = (browser.upgrade(), bookmarks.upgrade()) else { return };
            let current = browser.current_path();
            let path = current.to_string_lossy().to_string();
            let name = current
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| path.clone());

            if manager.add_bookmark(name.clone(), path) {
                bookmarks.rebuild();
            } else {
                let toast = adw::Toast::builder()
                    .title(gtk::glib::markup_escape_text(&format!("“{}” is already bookmarked", name)))
                    .timeout(2)
                    .build();
                toast_overlay.add_toast(toast);
            }
        });
    }

    let bookmarks_section = GtkBox::new(Orientation::Vertical, 8);
    bookmarks_section.append(&bookmarks_header);
    bookmarks_section.append(&bookmarks_frame);

    let separator = gtk::Separator::new(Orientation::Horizontal);
    separator.add_css_class("sidebar-separator");

    main_container.append(&browser_frame);
    main_container.append(&separator);
    main_container.append(&bookmarks_section);

    FilesTab { widget: main_container, browser, bookmarks }
}

/// Kartica sidebara: 1 px ivica + senka, zaobljeni uglovi seku sadržaj.
fn card() -> Frame {
    let frame = Frame::new(None);
    frame.set_overflow(gtk::Overflow::Hidden);
    for c in ["view", "card", "sidebar-card"] {
        frame.add_css_class(c);
    }
    frame
}

/// Zaglavlje explorera: "path" (ikonica + putanja) ↔ "search" (polje za pretragu +
/// broj rezultata) — kao Nautilus, kucanje u exploreru zameni putanju poljem.
pub struct BrowserHeader {
    pub stack: gtk::Stack,
    pub breadcrumb: Label,
    pub search_entry: gtk::SearchEntry,
    pub search_status: Label,
}

/// Zaglavlje: ikonica + putanja. Osvežavanje je automatsko (file monitor), F5 i dalje radi.
fn create_browser_header() -> BrowserHeader {
    let header_box = GtkBox::new(Orientation::Horizontal, 8);
    header_box.set_margin_top(6);
    header_box.set_margin_bottom(6);
    header_box.set_margin_start(10);
    header_box.set_margin_end(8);
    header_box.set_height_request(34);

    let folder_icon = gtk::Image::from_icon_name("folder-symbolic");
    folder_icon.add_css_class("accent");

    let breadcrumb_label = Label::new(Some("Home"));
    breadcrumb_label.set_halign(gtk::Align::Start);
    breadcrumb_label.set_hexpand(true);
    breadcrumb_label.add_css_class("heading");
    breadcrumb_label.set_ellipsize(gtk::pango::EllipsizeMode::Start);

    header_box.append(&folder_icon);
    header_box.append(&breadcrumb_label);

    // Pretraga: isto mesto, ista visina.
    let search_box = GtkBox::new(Orientation::Horizontal, 8);
    search_box.set_margin_top(6);
    search_box.set_margin_bottom(6);
    search_box.set_margin_start(8);
    search_box.set_margin_end(8);
    search_box.set_height_request(34);
    let search_entry = gtk::SearchEntry::new();
    search_entry.set_hexpand(true);
    search_entry.set_valign(gtk::Align::Center);
    let search_status = Label::new(None);
    search_status.add_css_class("dim-label");
    search_status.add_css_class("caption");
    search_status.add_css_class("numeric");
    search_box.append(&search_entry);
    search_box.append(&search_status);

    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_transition_duration(120);
    stack.add_named(&header_box, Some("path"));
    stack.add_named(&search_box, Some("search"));
    stack.set_visible_child_name("path");

    BrowserHeader { stack, breadcrumb: breadcrumb_label, search_entry, search_status }
}

/// Naslov sekcije iznad kartice (`.sidebar-heading`, kao Recent/Queue).
fn create_bookmarks_header_with_button() -> (GtkBox, Button) {
    let header_box = GtkBox::new(Orientation::Horizontal, 8);
    header_box.add_css_class("sidebar-heading");

    let title_label = Label::new(Some("Bookmarks"));
    title_label.set_halign(gtk::Align::Start);
    title_label.set_hexpand(true);
    title_label.add_css_class("heading");

    let add_btn = Button::from_icon_name("list-add-symbolic");
    add_btn.set_tooltip_text(Some("Bookmark the current folder"));
    add_btn.set_valign(gtk::Align::Center);
    add_btn.add_css_class("flat");
    add_btn.add_css_class("heading-button");

    header_box.append(&title_label);
    header_box.append(&add_btn);

    (header_box, add_btn)
}
