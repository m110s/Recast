//! Settings › Keyboard shortcuts. Spisak prati prečice u main.rs, files.rs, videos.rs,
//! queue.rs, overview.rs i tracks_page.rs.

use crate::settings_ui::{KeySection, Keys, SETTINGS_KEYS, Section, shortcut_sections};

const SECTIONS: &[KeySection] = &[
    (
        "General",
        &[
            ("Add Folders", Keys::Strokes(&["ctrl-o"])),
            ("Add Files", Keys::Strokes(&["ctrl-shift-o"])),
            ("Add to Queue", Keys::Strokes(&["ctrl-enter"])),
            ("Previous / Next Video", Keys::Strokes(&["alt-pageup", "alt-pagedown"])),
            ("Clear Queue", Keys::Strokes(&["ctrl-shift-delete"])),
            ("System Check", Keys::Strokes(&["ctrl-i"])),
            ("Settings", Keys::Strokes(&["ctrl-,"])),
            ("Keyboard Shortcuts", Keys::Strokes(&["ctrl-?"])),
        ],
    ),
    (
        "Tabs",
        &[
            ("Files", Keys::Strokes(&["alt-1"])),
            ("Videos", Keys::Strokes(&["alt-2"])),
            ("Queue", Keys::Strokes(&["alt-3"])),
            ("Overview, Video, Tracks, Output", Keys::Strokes(&["ctrl-1", "ctrl-2", "ctrl-3", "ctrl-4"])),
        ],
    ),
    (
        "Videos and Queue",
        &[
            ("Previous / Next", Keys::Label("↑ ↓")),
            ("Remove from the List", Keys::Strokes(&["delete"])),
        ],
    ),
    (
        "Overview",
        &[
            ("Previous / Next Frame", Keys::Label("← →")),
            ("Crop Overlay", Keys::Strokes(&["c"])),
            ("1:1 View", Keys::Strokes(&["1"])),
            ("Open in Player", Keys::Strokes(&["p"])),
            ("Back from the Frame Grid", Keys::Strokes(&["escape"])),
        ],
    ),
    (
        "Tracks",
        &[("Previous / Next Track", Keys::Label("↑ ↓")), ("Keep / Leave Out", Keys::Strokes(&["space"]))],
    ),
    (
        "Files",
        &[
            ("Open", Keys::Strokes(&["enter"])),
            ("Add to Videos (a folder: all its videos)", Keys::Strokes(&["ctrl-enter"])),
            ("Parent Folder", Keys::Strokes(&["backspace", "alt-up"])),
            ("Clear Selection", Keys::Strokes(&["escape"])),
            ("Select All", Keys::Strokes(&["ctrl-a"])),
            ("Cut", Keys::Strokes(&["ctrl-x"])),
            ("Copy", Keys::Strokes(&["ctrl-c"])),
            ("Paste", Keys::Strokes(&["ctrl-v"])),
            ("Rename", Keys::Strokes(&["f2"])),
            ("New Folder", Keys::Strokes(&["ctrl-shift-n"])),
            ("Copy Path", Keys::Strokes(&["ctrl-shift-c"])),
            ("Move to Recycle Bin", Keys::Strokes(&["delete"])),
            ("Delete Permanently", Keys::Strokes(&["shift-delete"])),
            ("Refresh", Keys::Strokes(&["f5", "ctrl-r"])),
        ],
    ),
    SETTINGS_KEYS,
];

pub fn sections() -> Vec<Section> {
    shortcut_sections(SECTIONS)
}
