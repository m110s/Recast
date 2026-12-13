//! Jedan posao: jedan fajl (film ili epizoda) kao GObject, da bi se vezivao za UI.
//! Epizode iste sezone pripadaju jednoj `JobGroup` (slaba referenca nazad).

use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
};

use gtk::{glib, prelude::*, subclass::prelude::*};

use super::JobGroup;
use crate::media::{
    MediaInfo,
    analysis::{Analysis, Cancel},
    frames::FrameAnalysis,
};

/// Puna analiza (CRF pretraga) u toku: stanje za Overview.
#[derive(Debug, Clone, Default)]
pub struct QualityRun {
    /// „CRF 30: test encode 2/4“.
    pub text: String,
    /// 0–1 (gruba procena).
    pub fraction: f64,
    /// Izmereno do sada: (CRF, VMAF).
    pub measured: Vec<(u8, f64)>,
    pub cancel: Cancel,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, glib::Enum)]
#[enum_type(name = "RecastItemState")]
pub enum ItemState {
    #[default]
    Pending,
    Probing,
    Ready,
    Error,
}

/// Stanje enkoda posla u redu.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, glib::Enum)]
#[enum_type(name = "RecastEncodeState")]
pub enum EncodeState {
    #[default]
    Waiting,
    /// Kadrovi + crop pre enkoda (brzi put bez analize).
    Analyzing,
    Encoding,
    Done,
    Failed,
    /// Zaustavljen — sledeći Start ga radi ispočetka.
    Stopped,
}

impl EncodeState {
    /// Posao je završio (ne pokreće se ponovo, ne vraća se u rad).
    pub fn is_finished(self) -> bool {
        self == Self::Done
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Analyzing | Self::Encoding)
    }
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
        /// Kratak opis crop rezultata (prazno dok analiza kadrova ne završi).
        #[property(get, set)]
        pub crop: RefCell<String>,
        /// Red u listi epizoda: „42:13 · 8.25 GB · crop 3840×1600“.
        #[property(get, set)]
        pub note: RefCell<String>,
        /// Odstupanje od šablon-epizode (⚠ + objašnjenje u tooltipu); prazno = nema.
        #[property(get, set)]
        pub deviation: RefCell<String>,
        pub group: glib::WeakRef<super::super::JobGroup>,
        #[property(get, set, builder(EncodeState::default()))]
        pub encode_state: Cell<EncodeState>,
        /// 0.0–1.0 dok se enkodira.
        #[property(get, set)]
        pub progress: Cell<f64>,
        /// „42% · 23.1 fps · 1.8× · 12:30 left“ / „Done · 1.24 GB (−62%) · 14:02“ / greška.
        #[property(get, set)]
        pub encode_text: RefCell<String>,
        pub output: RefCell<Option<PathBuf>>,
        pub path: RefCell<PathBuf>,
        pub info: RefCell<Option<MediaInfo>>,
        pub frames: RefCell<Option<FrameAnalysis>>,
        pub frames_busy: Cell<bool>,
        /// Analiza izvora (interlace, šum, procena, CRF pretraga) — `media::analysis`.
        pub analysis: RefCell<Option<Analysis>>,
        /// Šta brza analiza trenutno radi („Interlace and noise…“); prazno = ništa.
        pub analysis_stage: RefCell<String>,
        pub quality_run: RefCell<Option<QualityRun>>,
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
        let title = crate::media::bluray::display_name(path)
            .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let obj: Self = glib::Object::builder().property("title", title).build();
        *obj.imp().path.borrow_mut() = path.to_path_buf();
        obj
    }

    /// Nov posao za isti fajl sa svim što je o njemu poznato (ffprobe, kadrovi, analiza),
    /// bez stanja enkoda i bez grupe.
    pub fn duplicate(&self) -> Self {
        let copy = Self::new(&self.path_buf());
        copy.set_title(self.title());
        copy.set_summary(self.summary());
        copy.set_state(self.state());
        copy.set_error(self.error());
        copy.set_crop(self.crop());
        copy.set_note(self.note());
        copy.set_info(self.info());
        copy.set_frames(self.frames());
        copy.set_analysis(self.analysis());
        copy
    }

    pub fn path_buf(&self) -> PathBuf {
        self.imp().path.borrow().clone()
    }

    pub fn group(&self) -> Option<JobGroup> {
        self.imp().group.upgrade()
    }

    pub fn set_group(&self, group: Option<&JobGroup>) {
        self.imp().group.set(group);
    }

    /// „S01E02“ iz imena fajla (prazno za film).
    pub fn episode_label(&self) -> String {
        crate::media::scan::episode_tag(&self.title())
            .map(|(s, e)| format!("S{s:02}E{e:02}"))
            .unwrap_or_default()
    }

    pub fn output(&self) -> Option<PathBuf> {
        self.imp().output.borrow().clone()
    }

    pub fn set_output(&self, p: Option<PathBuf>) {
        *self.imp().output.borrow_mut() = p;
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

    pub fn analysis(&self) -> Option<Analysis> {
        self.imp().analysis.borrow().clone()
    }

    pub fn set_analysis(&self, a: Option<Analysis>) {
        *self.imp().analysis.borrow_mut() = a;
    }

    pub fn analysis_stage(&self) -> String {
        self.imp().analysis_stage.borrow().clone()
    }

    pub fn set_analysis_stage(&self, stage: &str) {
        *self.imp().analysis_stage.borrow_mut() = stage.to_string();
    }

    pub fn quality_run(&self) -> Option<QualityRun> {
        self.imp().quality_run.borrow().clone()
    }

    pub fn set_quality_run(&self, run: Option<QualityRun>) {
        *self.imp().quality_run.borrow_mut() = run;
    }
}
