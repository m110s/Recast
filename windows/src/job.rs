//! Jedan posao = jedan video (film ili epizoda) sa svojim podešavanjima, analizom i
//! stanjem enkoda (GTK: `queue/item.rs` + `queue/job.rs`). Isti posao može da bude i u
//! listi Videos i u redu (`Session`), zato se poslovi pozivaju po `JobId`.

use recast_core::{
    encode::{plan, rules},
    media::{
        MediaInfo, bluray,
        analysis::{Analysis, Cancel},
        frames::FrameAnalysis,
    },
    queue::settings::{Crop, Detected, FoundCrf, JobSettings},
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub type JobId = u64;

/// Puna analiza (CRF pretraga) u toku.
#[derive(Debug, Clone, Default)]
pub struct QualityRun {
    pub text: String,
    pub fraction: f64,
    pub measured: Vec<(u8, f64)>,
    pub cancel: Cancel,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ItemState {
    #[default]
    Pending,
    Probing,
    Ready,
    Error,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum EncodeState {
    #[default]
    Waiting,
    /// Kadrovi, crop i merenja pre enkoda.
    Analyzing,
    Encoding,
    Done,
    Failed,
    /// Zaustavljen — sledeći Start ga radi ispočetka.
    Stopped,
}

impl EncodeState {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Analyzing | Self::Encoding)
    }

    /// Čeka svoj red.
    pub fn is_waiting(self) -> bool {
        matches!(self, Self::Waiting | Self::Stopped)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Job {
    pub id: JobId,
    pub path: PathBuf,
    /// Ime izvora (fajl, ili ime naslova sa Blu-ray diska).
    pub name: String,
    /// Očišćeno ime za prikaz („The Show - S01E03“, „Movie (2024)“).
    pub title: String,
    pub state: ItemState,
    pub error: String,
    pub info: Option<Arc<MediaInfo>>,
    pub frames: Option<Arc<FrameAnalysis>>,
    pub frames_busy: bool,
    pub analysis: Option<Analysis>,
    /// Šta brza analiza trenutno radi; prazno = ništa.
    pub stage: String,
    pub quality_run: Option<QualityRun>,
    /// Šta Apply Settings nije moglo da prenese na ovaj video (po jedan red).
    pub deviation: String,
    pub settings: JobSettings,
    pub encode: EncodeState,
    pub progress: f64,
    pub encode_text: String,
    /// Pravi izlazni fajl, od početka enkoda.
    pub output: Option<PathBuf>,
    /// „AV1 CRF 28 · p5 · crop … · Opus 384k“ — red u Queue tabu.
    pub summary: String,
    /// Ime izlaza (naslov reda u Queue tabu); pre ffprobe-a ime izvora.
    pub output_name: String,
    /// Izlazni fajl sa sadašnjim podešavanjima (kartica Output).
    pub output_path: PathBuf,
}

impl Job {
    pub fn new(id: JobId, path: PathBuf) -> Self {
        let name = bluray::display_name(&path)
            .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let title = recast_core::encode::naming::container_title(&path).unwrap_or_else(|| name.clone());
        let mut job = Self { id, path, name, title, ..Self::default() };
        job.refresh();
        job
    }

    /// Kopija sa svim što se zna o izvoru, bez stanja enkoda i merenja u toku.
    pub fn duplicate(&self, id: JobId) -> Self {
        let mut job = Self {
            id,
            frames_busy: false,
            stage: String::new(),
            quality_run: None,
            encode: EncodeState::default(),
            progress: 0.0,
            encode_text: String::new(),
            output: None,
            ..self.clone()
        };
        job.refresh();
        job
    }

    pub fn is_done(&self) -> bool {
        self.encode == EncodeState::Done
    }

    pub fn frames_complete(&self) -> bool {
        self.frames.as_ref().is_some_and(|f| f.is_complete())
    }

    /// Nešto se meri (kadrovi, analiza, CRF pretraga).
    pub fn is_measuring(&self) -> bool {
        self.frames_busy || !self.stage.is_empty() || self.quality_run.is_some()
    }

    /// Podešavanja sa svim što je analiza do sada našla (Auto vrednosti).
    pub fn current_settings(&self) -> JobSettings {
        let crop = self
            .frames
            .as_ref()
            .filter(|f| f.is_complete())
            .and_then(|f| {
                let s = f.crop_summary();
                // Promenljiv AR (IMAX): bezbedan crop koji ne seče nijedan kadar.
                let rect = if s.variable { s.safe } else { s.mode }?;
                Some(if rect.is_full(f.source_w, f.source_h) { Crop::Full } else { Crop::Rect(rect) })
            })
            .unwrap_or_default();
        JobSettings { crop, detected: self.detected(), ..self.settings.clone() }
    }

    fn detected(&self) -> Detected {
        let Some(a) = &self.analysis else { return Detected::default() };
        Detected {
            interlace: a.interlace.clone(),
            noise: a.noise.as_ref().map(|n| n.level()),
            grain: a.noise.as_ref().map(|n| n.seen_level()),
            quality: a.quality.as_ref().map(|q| FoundCrf::new(q.encoder, q.crf, q.target)),
        }
    }

    /// Rezultati analize ulaze u podešavanja (posao u centru, i pre enkoda).
    pub fn take_detected(&mut self) {
        self.settings.detected = self.detected();
        self.refresh();
    }

    /// Add to Queue: zamrzni ono što je analiza našla.
    pub fn freeze(&mut self) {
        self.settings = self.current_settings();
        self.refresh();
    }

    pub fn reset_encode(&mut self) {
        self.encode = EncodeState::Waiting;
        self.progress = 0.0;
        self.encode_text.clear();
        self.output = None;
        self.refresh();
    }

    /// Opis i ime izlaza prema podešavanjima. Zove se posle svake izmene — ne pri
    /// crtanju, jer izbor slobodnog imena gleda na disk.
    pub fn refresh(&mut self) {
        let settings = self.current_settings();
        match &self.info {
            Some(info) => {
                self.summary = plan::describe(info, &settings);
                self.output_path = plan::output_path(info, &settings);
                self.output_name = file_name(self.output.as_deref().unwrap_or(&self.output_path));
            }
            None => {
                self.summary = format!("{} · Auto", rules::default_encoder().codec());
                self.output_name = self.name.clone();
            }
        }
    }
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}
