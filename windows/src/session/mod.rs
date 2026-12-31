//! Stanje aplikacije bez prikaza: svi videi (lista Videos), red, posao u centru i ono
//! što radi u pozadini (GTK: `window/{mod,work,analysis,encoding}.rs`). Prikazi čitaju
//! `Session` i crtaju se iznova na `cx.notify()`; ono što traži prozor (obaveštenja,
//! dijalozi, tabovi) ide kao `SessionEvent` u `AppView`.
//!
//! - `work.rs` — posao u centru: prikaz, izmene, Add to Queue, kopija posla iz reda
//! - `analysis.rs` — kadrovi, brza analiza, probni enkod, CRF pretraga
//! - `encoding.rs` — petlja reda: Start / Pause / Stop

mod analysis;
mod encoding;
mod work;


use crate::job::{ItemState, Job, JobId};
use gpui_kit::*;
use recast_core::{
    encode::run::Running,
    media::{self, bluray, scan},
    recent,
    system::SystemInfo,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Files,
    Videos,
}

pub enum SessionEvent {
    Toast(String),
    Error(String),
    /// Blu-ray: šta je izabrano sa diska; dugme Choose Titles…
    Disc { root: PathBuf, text: String },
    ShowTab(Tab),
    /// Izmenjena kopija posla iz reda, a otvara se drugi video: pitaj (`answer_update`).
    AskUpdate { title: String },
    /// Red je stao: (naslov, tekst).
    QueueFinished(String, String),
}

impl EventEmitter<SessionEvent> for Session {}

pub struct Session {
    jobs: HashMap<JobId, Job>,
    next_id: JobId,
    /// Lista Videos, sortirana po putanji
    videos: Vec<JobId>,
    queue: Vec<JobId>,
    /// Posao u centru
    work: Option<JobId>,
    /// `work` je izmenjena kopija ovog posla iz reda
    fork_of: Option<JobId>,
    /// Video koji čeka odgovor na `AskUpdate`
    pending_show: Option<JobId>,
    /// Poslednji zahtev za prikaz (ffprobe ranijeg klika ne sme da preotme centar)
    show_generation: u64,
    pub system: Option<Arc<SystemInfo>>,
    probing: bool,
    estimate_stop: Option<(JobId, media::analysis::Cancel)>,
    // ── red ──
    encoding: bool,
    stop_requested: bool,
    running: Option<Running>,
    paused_at: Option<Instant>,
    paused_total: Duration,
    resume_generation: u32,
}

impl Session {
    pub fn new(cx: &mut Context<Self>) -> Self {
        // Provera sistema jednom, u pozadini; do tada važi podrazumevano (SVT-AV1)
        cx.spawn(async move |this, cx| {
            let info = recast_core::util::on_thread(SystemInfo::detect).await.unwrap_or_default();
            recast_core::system::remember(&info);
            this.update(cx, |this, cx| {
                this.system = Some(Arc::new(info));
                this.rules_changed(cx);
            })
            .ok();
        })
        .detach();
        Self {
            jobs: HashMap::new(),
            next_id: 1,
            videos: Vec::new(),
            queue: Vec::new(),
            work: None,
            fork_of: None,
            pending_show: None,
            show_generation: 0,
            system: None,
            probing: false,
            estimate_stop: None,
            encoding: false,
            stop_requested: false,
            running: None,
            paused_at: None,
            paused_total: Duration::ZERO,
            resume_generation: 0,
        }
    }

    // ── Čitanje ──────────────────────────────────────────────────────────────

    pub fn job(&self, id: JobId) -> Option<&Job> {
        self.jobs.get(&id)
    }

    pub fn work(&self) -> Option<&Job> {
        self.work.and_then(|id| self.job(id))
    }

    pub fn work_id(&self) -> Option<JobId> {
        self.work
    }

    pub fn videos(&self) -> impl ExactSizeIterator<Item = &Job> {
        self.videos.iter().map(|id| &self.jobs[id])
    }

    pub fn queue(&self) -> impl ExactSizeIterator<Item = &Job> {
        self.queue.iter().map(|id| &self.jobs[id])
    }

    pub fn is_queued(&self, id: JobId) -> bool {
        self.queue.contains(&id)
    }

    /// Fajlovi u listi Videos i u redu (✓ u Files tabu)
    pub fn known_paths(&self) -> HashSet<PathBuf> {
        self.videos().chain(self.queue()).map(|j| j.path.clone()).collect()
    }

    fn new_id(&mut self) -> JobId {
        self.next_id += 1;
        self.next_id
    }

    /// Posao koji više nije ni u jednoj listi ni u centru; njegova merenja se prekidaju.
    fn collect_garbage(&mut self) {
        let kept: HashSet<JobId> =
            self.videos.iter().chain(&self.queue).copied().chain(self.work).chain(self.fork_of).chain(self.pending_show).collect();
        self.jobs.retain(|id, job| {
            let keep = kept.contains(id);
            if !keep {
                if let Some(run) = &job.quality_run {
                    run.cancel.cancel();
                }
            }
            keep
        });
        if let Some((id, stop)) = &self.estimate_stop {
            if !self.jobs.contains_key(id) {
                stop.cancel();
            }
        }
    }

    fn toast(&self, text: impl Into<String>, cx: &mut Context<Self>) {
        cx.emit(SessionEvent::Toast(text.into()));
    }

    /// Settings su promenile Auto pravila: opisi i imena svih poslova iznova.
    pub fn rules_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = &self.running {
            if !r.apply_priority(recast_core::settings::get().encode_priority) {
                self.toast("The higher encoding priority applies from the next video", cx);
            }
        }
        for job in self.jobs.values_mut() {
            job.refresh();
        }
        cx.notify();
    }

    // ── Dodavanje ────────────────────────────────────────────────────────────

    /// Fajlovi i folderi (skeniraju se u pozadini) → lista Videos, prvi u centar.
    /// `record_recent = false`: fajl iz spiska foldera u Recent-u (pamti se folder).
    pub fn add_paths(&mut self, paths: Vec<PathBuf>, record_recent: bool, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let found = recast_core::util::on_thread(move || {
                let (mut files, mut discs, mut counts) = (Vec::new(), Vec::new(), Vec::new());
                for p in paths {
                    let found = scan::collect(vec![p.clone()]);
                    counts.push((p, recent_items(&found.files)));
                    files.extend(found.files);
                    discs.extend(found.discs);
                }
                if record_recent {
                    recent::record(&counts);
                }
                (files, discs)
            })
            .await;
            let Ok((files, discs)) = found else { return };
            this.update(cx, |this, cx| {
                for d in &discs {
                    let text = format!("{} (Blu-ray): {}", disc_name(&d.name), d.summary());
                    cx.emit(SessionEvent::Disc { root: d.root.clone(), text });
                }
                if !files.is_empty() {
                    this.add_files(files, cx);
                } else if discs.is_empty() {
                    this.toast("No video files found", cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Fajl koji je već u listi se samo prikaže; onaj koji je u redu ulazi u listu kao
    /// isti posao.
    pub fn add_files(&mut self, files: Vec<PathBuf>, cx: &mut Context<Self>) {
        let mut first = None;
        let mut added = 0;
        for path in files {
            let known = self
                .videos
                .iter()
                .chain(&self.queue)
                .copied()
                .find(|id| self.jobs[id].path == path);
            let id = known.unwrap_or_else(|| {
                let id = self.new_id();
                self.jobs.insert(id, Job::new(id, path));
                id
            });
            if !self.videos.contains(&id) {
                self.videos.push(id);
                added += 1;
            }
            first.get_or_insert(id);
        }
        // Prirodan redosled po putanji: epizode iste sezone su zajedno
        let jobs = &self.jobs;
        self.videos
            .sort_by(|a, b| recast_core::util::natural_cmp(&jobs[a].path.to_string_lossy(), &jobs[b].path.to_string_lossy()));
        self.ensure_probing(cx);
        if added > 1 {
            self.toast(format!("Added {added} videos"), cx);
        }
        cx.emit(SessionEvent::ShowTab(Tab::Videos));
        if let Some(id) = first {
            self.show(id, cx);
        }
        cx.notify();
    }

    // ── ffprobe ──────────────────────────────────────────────────────────────

    /// Jedna petlja čita sve nepročitane fajlove, redom: centar, lista, red.
    fn ensure_probing(&mut self, cx: &mut Context<Self>) {
        if self.probing {
            return;
        }
        self.probing = true;
        cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |this, _| {
                    let next = this
                        .work
                        .iter()
                        .chain(&this.videos)
                        .chain(&this.queue)
                        .copied()
                        .find(|id| this.jobs[id].state == ItemState::Pending);
                    this.probing = next.is_some();
                    next
                });
                let Ok(Some(id)) = next else { break };
                Self::probe(&this, id, cx).await;
            }
        })
        .detach();
    }

    async fn probe(this: &WeakEntity<Self>, id: JobId, cx: &mut AsyncApp) {
        let path = this.update(cx, |this, _| {
            let job = this.jobs.get_mut(&id)?;
            job.state = ItemState::Probing;
            Some(job.path.clone())
        });
        let Ok(Some(path)) = path else { return };
        let result = recast_core::util::on_thread(move || media::probe(&path).map_err(|e| e.to_string())).await;
        this.update(cx, |this, cx| {
            let Some(job) = this.jobs.get_mut(&id) else { return };
            match result.unwrap_or_else(|()| Err("ffprobe thread was interrupted".into())) {
                Ok(info) => {
                    job.info = Some(Arc::new(info));
                    job.state = ItemState::Ready;
                }
                Err(e) => {
                    job.error = e;
                    job.state = ItemState::Error;
                }
            }
            job.refresh();
            if this.work == Some(id) {
                this.ensure_frames(id, cx);
            }
            cx.notify();
        })
        .ok();
    }
}

/// Video fajlovi sa veličinom (spisak u Recent-u)
pub fn recent_items(files: &[PathBuf]) -> Vec<recent::RecentItem> {
    files.iter().map(|f| recent::RecentItem { path: f.clone(), size: bluray::source_size(f) }).collect()
}

/// „Movie 2004 1080p BluRay“ → „Movie (2004)“
pub fn disc_name(folder: &str) -> String {
    let (words, year, _) = recast_core::encode::naming::parse_name(folder);
    match (words.is_empty(), year) {
        (true, _) => folder.to_string(),
        (false, Some(y)) => format!("{} ({y})", words.join(" ")),
        (false, None) => words.join(" "),
    }
}
