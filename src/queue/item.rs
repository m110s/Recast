//! Jedna stavka u redu (film ili epizoda) kao GObject, da bi se vezivala za UI.

use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
};

use gtk::{glib, prelude::*, subclass::prelude::*};

use crate::media::{MediaInfo, frames::FrameAnalysis};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, glib::Enum)]
#[enum_type(name = "RecastItemState")]
pub enum ItemState {
    #[default]
    Pending,
    Probing,
    Ready,
    Error,
}

impl ItemState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Probing => "ffprobe…",
            Self::Ready => "ready",
            Self::Error => "error",
        }
    }
}

mod imp {
    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::QueueItem)]
    pub struct QueueItem {
        #[property(get, set)]
        pub title: RefCell<String>,
        #[property(get, set)]
        pub summary: RefCell<String>,
        #[property(get, set, builder(ItemState::default()))]
        pub state: Cell<ItemState>,
        #[property(get, set)]
        pub error: RefCell<String>,
        /// Statistika u sidebaru je otvorena.
        #[property(get, set)]
        pub expanded: Cell<bool>,
        /// Kratak opis crop rezultata (prazno dok analiza kadrova ne završi).
        #[property(get, set)]
        pub crop: RefCell<String>,
        pub path: RefCell<PathBuf>,
        pub info: RefCell<Option<MediaInfo>>,
        pub frames: RefCell<Option<FrameAnalysis>>,
        pub frames_busy: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for QueueItem {
        const NAME: &'static str = "RecastQueueItem";
        type Type = super::QueueItem;
    }

    #[glib::derived_properties]
    impl ObjectImpl for QueueItem {}
}

glib::wrapper! {
    pub struct QueueItem(ObjectSubclass<imp::QueueItem>);
}

impl QueueItem {
    pub fn new(path: &Path) -> Self {
        let title = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let obj: Self = glib::Object::builder().property("title", title).build();
        *obj.imp().path.borrow_mut() = path.to_path_buf();
        obj
    }

    pub fn path_buf(&self) -> PathBuf {
        self.imp().path.borrow().clone()
    }

    pub fn info(&self) -> Option<MediaInfo> {
        self.imp().info.borrow().clone()
    }

    pub fn set_info(&self, info: Option<MediaInfo>) {
        *self.imp().info.borrow_mut() = info;
    }

    pub fn frames(&self) -> Option<FrameAnalysis> {
        self.imp().frames.borrow().clone()
    }

    pub fn set_frames(&self, frames: Option<FrameAnalysis>) {
        *self.imp().frames.borrow_mut() = frames;
    }

    pub fn frames_busy(&self) -> bool {
        self.imp().frames_busy.get()
    }

    pub fn set_frames_busy(&self, busy: bool) {
        self.imp().frames_busy.set(busy);
    }
}
