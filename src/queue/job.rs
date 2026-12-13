//! Grupa poslova: film (jedan fajl) ili sezona (epizode). Svaka epizoda je svoj
//! posao (`QueueItem`) u redu, a grupa nosi zajednička podešavanja i šablon-epizodu.
//! Ista grupa je „posao u radu“ (centar + Info) ili stavka reda (Queue tab).

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
};

use gtk::{glib, prelude::*, subclass::prelude::*};

use super::{
    ItemState, QueueItem,
    grouping::GroupPlan,
    settings::{Crop, JobSettings},
};
use crate::util::format_size;

mod imp {
    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::JobGroup)]
    pub struct JobGroup {
        #[property(get, set)]
        pub title: RefCell<String>,
        /// „Season 1 · 8 episodes · 64.2 GB“ / „3840×2160 · HEVC · … “.
        #[property(get, set)]
        pub summary: RefCell<String>,
        /// Zamrznuta podešavanja („AV1 · Auto · crop …“) — red u Queue tabu.
        #[property(get, set)]
        pub settings_summary: RefCell<String>,
        /// Ime izlaza („The.Rings.Of.Power.S01E01.2160p.HDR.AV1.Opus.7.1.m110s.mkv“) —
        /// naslov reda u Queue tabu (korisnik 2026-11-29: ne ime izvora). Od početka
        /// enkoda pravi fajl; sezona i nepročitan fajl: `title`.
        #[property(get, set)]
        pub output_name: RefCell<String>,
        /// Spisak epizoda u Queue tabu je raširen.
        #[property(get, set)]
        pub expanded: Cell<bool>,
        pub season: Cell<Option<u32>>,
        pub folder: RefCell<PathBuf>,
        pub items: RefCell<Vec<QueueItem>>,
        pub template: Cell<usize>,
        /// Epizode koje se pored šablona analiziraju da se vidi da li odstupaju.
        pub checks: RefCell<Vec<usize>>,
        pub settings: RefCell<JobSettings>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for JobGroup {
        const NAME: &'static str = "RecastJobGroup";
        type Type = super::JobGroup;
    }

    #[glib::derived_properties]
    impl ObjectImpl for JobGroup {}
}

glib::wrapper! {
    pub struct JobGroup(ObjectSubclass<imp::JobGroup>);
}

impl JobGroup {
    pub fn new(plan: GroupPlan) -> Self {
        let obj: Self = glib::Object::builder().property("title", &plan.title).build();
        let imp = obj.imp();
        imp.season.set(plan.season);
        *imp.folder.borrow_mut() = plan.folder;
        let items: Vec<QueueItem> = plan.files.iter().map(|f| QueueItem::new(f)).collect();
        for it in &items {
            it.set_group(Some(&obj));
        }
        *imp.items.borrow_mut() = items;
        imp.checks.replace(pick_checks(obj.len()));
        obj.refresh_summary();
        obj
    }

    /// Kopija posla (iste datoteke, podešavanja, šablon) bez stanja enkoda — završen posao
    /// ostaje u redu kao zapis, a kopija se menja i ponovo šalje u red.
    pub fn duplicate(&self) -> Self {
        let obj: Self = glib::Object::builder().property("title", self.title()).build();
        let imp = obj.imp();
        imp.season.set(self.season());
        *imp.folder.borrow_mut() = self.folder();
        let items: Vec<QueueItem> = self.items().iter().map(QueueItem::duplicate).collect();
        for it in &items {
            it.set_group(Some(&obj));
        }
        *imp.items.borrow_mut() = items;
        imp.template.set(self.imp().template.get());
        imp.checks.replace(self.imp().checks.borrow().clone());
        imp.settings.replace(self.settings());
        obj.refresh_summary();
        obj
    }

    /// Neki fajl posla je uspešno enkodiran.
    pub fn is_done(&self) -> bool {
        self.items().iter().any(|i| i.encode_state() == super::EncodeState::Done)
    }

    pub fn is_season(&self) -> bool {
        self.imp().season.get().is_some()
    }

    pub fn season(&self) -> Option<u32> {
        self.imp().season.get()
    }

    pub fn folder(&self) -> PathBuf {
        self.imp().folder.borrow().clone()
    }

    pub fn items(&self) -> Vec<QueueItem> {
        self.imp().items.borrow().clone()
    }

    pub fn len(&self) -> usize {
        self.imp().items.borrow().len()
    }

    pub fn position_of(&self, item: &QueueItem) -> Option<usize> {
        self.imp().items.borrow().iter().position(|i| i == item)
    }

    pub fn template_index(&self) -> usize {
        self.imp().template.get().min(self.len().saturating_sub(1))
    }

    pub fn template(&self) -> Option<QueueItem> {
        self.imp().items.borrow().get(self.template_index()).cloned()
    }

    pub fn set_template(&self, index: usize) {
        self.imp().template.set(index);
        // Šablon se više ne proverava kao uzorak; prethodni šablon postaje uzorak.
        let mut checks = self.imp().checks.borrow_mut();
        checks.retain(|&c| c != index);
    }

    /// Šablon + epizode za proveru (bez ponavljanja), redom kojim se analiziraju.
    pub fn analysed(&self) -> Vec<QueueItem> {
        let items = self.imp().items.borrow();
        let mut out = vec![];
        let t = self.template_index();
        if let Some(i) = items.get(t) {
            out.push(i.clone());
        }
        for &c in self.imp().checks.borrow().iter() {
            if c != t {
                if let Some(i) = items.get(c) {
                    out.push(i.clone());
                }
            }
        }
        out
    }

    pub fn is_check(&self, item: &QueueItem) -> bool {
        self.position_of(item).is_some_and(|p| self.imp().checks.borrow().contains(&p))
    }

    /// Ukloni epizodu iz grupe (desni klik u Queue tabu). Vraća `true` ako je grupa prazna.
    pub fn remove_item(&self, item: &QueueItem) -> bool {
        let imp = self.imp();
        let Some(pos) = self.position_of(item) else { return self.len() == 0 };
        imp.items.borrow_mut().remove(pos);
        let t = imp.template.get();
        if pos < t {
            imp.template.set(t - 1);
        }
        let shifted: Vec<usize> =
            imp.checks.borrow().iter().filter(|&&c| c != pos).map(|&c| if c > pos { c - 1 } else { c }).collect();
        imp.checks.replace(shifted);
        self.refresh_summary();
        self.len() == 0
    }

    pub fn settings(&self) -> JobSettings {
        self.imp().settings.borrow().clone()
    }

    /// Podešavanja kakva bi bila da se posao sada pošalje u red (iz šablona).
    pub fn current_settings(&self) -> JobSettings {
        let template = self.template();
        let crop = template
            .as_ref()
            .and_then(|t| t.frames())
            .filter(|fa| fa.is_complete())
            .and_then(|fa| {
                let s = fa.crop_summary();
                // Promenljiv AR (IMAX): bezbedan crop koji ne seče nijedan kadar.
                let rect = if s.variable { s.safe } else { s.mode }?;
                Some(if rect.is_full(fa.source_w, fa.source_h) { Crop::Full } else { Crop::Rect(rect) })
            })
            .unwrap_or_default();
        // Analiza izvora (interlace, šum, CRF iz pune analize) → Auto vrednosti.
        let analysis = template.as_ref().and_then(|t| t.analysis()).unwrap_or_default();
        let detected = crate::queue::settings::Detected {
            interlace: analysis.interlace,
            noise: analysis.noise.as_ref().map(|n| n.level()),
            grain: analysis.noise.as_ref().map(|n| n.seen_level()),
            quality: analysis.quality.as_ref().map(|q| crate::queue::settings::FoundCrf::new(q.encoder, q.crf, q.target)),
        };
        JobSettings {
            template: self.is_season().then(|| template.map(|t| t.path_buf())).flatten(),
            crop,
            detected,
            ..self.settings()
        }
    }

    /// Ručna izmena iz kartica Video / Tracks / Output.
    pub fn update_settings(&self, f: impl FnOnce(&mut JobSettings)) {
        f(&mut self.imp().settings.borrow_mut());
        self.refresh_summary();
    }

    /// „Add to Queue“: zamrzni podešavanja.
    pub fn freeze(&self) {
        let s = self.current_settings();
        self.imp().settings.replace(s);
        self.refresh_summary();
    }

    /// Posao se (ponovo) šalje u red: stanje enkoda ispočetka.
    pub fn reset_encode(&self) {
        for i in self.items() {
            i.set_encode_state(super::EncodeState::Waiting);
            i.set_progress(0.0);
            i.set_encode_text("");
            i.set_output(None);
        }
    }

    /// Neki fajl se upravo analizira ili enkodira.
    pub fn is_encoding(&self) -> bool {
        self.items().iter().any(|i| i.encode_state().is_active())
    }

    /// Opis grupe iz onoga što je ffprobe do sada pročitao.
    pub fn refresh_summary(&self) {
        let items = self.items();
        let size: u64 = items.iter().filter_map(|i| i.info().and_then(|m| m.size)).sum();
        let summary = match self.season() {
            Some(n) => {
                // „Season 1“ se ne ponavlja ako je već u naslovu („Show · Season 1“).
                let season = format!("Season {n}");
                let mut s = if self.title().contains(&season) {
                    format!("{} episodes", items.len())
                } else {
                    format!("{season} · {} episodes", items.len())
                };
                if size > 0 {
                    s.push_str(&format!(" · {}", format_size(size)));
                }
                s
            }
            None => match items.first() {
                Some(i) if i.state() == ItemState::Error => i.error(),
                Some(i) => i.info().map(|m| m.summary()).unwrap_or_default(),
                None => String::new(),
            },
        };
        self.set_summary(summary);
        // Zamrznuta podešavanja, razrešena za izvor (CRF po rezoluciji, audio po pravilima).
        let info = self.template().and_then(|t| t.info());
        let settings = match &info {
            Some(info) => crate::encode::plan::describe(info, &self.settings()),
            None => format!("{} · Auto", crate::encode::rules::default_encoder().codec()),
        };
        self.set_settings_summary(settings);
        // Ime izlaza: posle starta enkoda pravi fajl (posle uspeha postoji na disku, pa bi
        // šablon dao sledeći slobodan broj), inače isto što i File Name u kartici Output.
        let output = match (self.season(), items.first()) {
            (None, Some(item)) => item
                .output()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .or_else(|| {
                    info.as_ref().map(|info| {
                        let s = self.settings();
                        format!("{}.{}", crate::encode::plan::output_name(info, &s), s.container.unwrap_or_default().ext())
                    })
                }),
            _ => None,
        };
        self.set_output_name(output.unwrap_or_else(|| self.title()));
    }
}

/// Dve „nasumične“ epizode za proveru (bez šablona = prve). Seme je nasumično po
/// pokretanju (`RandomState`), da se ne gledaju uvek iste epizode.
fn pick_checks(n: usize) -> Vec<usize> {
    use std::hash::{BuildHasher, Hasher};
    if n <= 3 {
        return (1..n).collect();
    }
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_usize(n);
    let r = h.finish() as usize;
    let a = 1 + r % (n - 1);
    let mut b = 1 + (r / (n - 1)) % (n - 2);
    if b >= a {
        b += 1;
    }
    let mut v = vec![a, b];
    v.sort_unstable();
    v
}

#[cfg(test)]
mod tests {
    use super::pick_checks;

    #[test]
    fn checks_are_distinct_and_skip_template() {
        assert_eq!(pick_checks(1), Vec::<usize>::new());
        assert_eq!(pick_checks(3), vec![1, 2]);
        for n in 4..30 {
            for _ in 0..20 {
                let v = pick_checks(n);
                assert_eq!(v.len(), 2);
                assert!(v[0] != v[1] && v.iter().all(|&c| c >= 1 && c < n), "{n}: {v:?}");
            }
        }
    }
}
