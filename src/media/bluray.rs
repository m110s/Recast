//! Blu-ray struktura (`BDMV/PLAYLIST/*.mpls` + `BDMV/STREAM/*.m2ts`): koji `.m2ts` je film
//! ili epizoda, a koji meni, petlja, duplikat ili dodatak.
//!
//! `.m2ts` je samo sirov deo diska — šta je naslov, jezici traka i poglavlja piše u
//! playlist-i. Korisnik 2026-12-13 (Sideways BD, 35 m2ts fajlova): „treba izdvojiti prave
//! videe od šuma“. Pravila (`classify`):
//! 1. **petlja** — isti fajl ponovljen u playlist-i (meni, zaštita: Sideways 00012.mpls je
//!    3:56 h od 2 fajla u 302 dela — „najduža playlist-a“ bi bila pogrešna);
//! 2. **duplikat** — isti niz fajlova kao bolja playlist-a (više traka, manji broj);
//! 3. **Play All** — zbir fajlova drugih playlist-i;
//! 4. **kratko** — ispod `MIN_TITLE_SECS` (meni, logo, kratki dodaci);
//! 5. od ostalih: jedna jasno najduža = film; više sličnog trajanja (≥ 60% najduže) =
//!    epizode (disk serije); ostalo = dodaci.
//!
//! Enkod radi direktno sa `.m2ts` (playlist-a sa jednim delom koji pokriva ceo fajl);
//! jezici traka (`StnStream`) i poglavlja iz playlist-e se dodaju posle ffprobe-a
//! (`probe::probe` → `apply_title`). Playlist-e od više delova (seamless branching) i
//! epizode kao delovi jednog fajla još nisu podržane (`Title::unsupported`).

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

/// Kraće od ovoga nije naslov (korisnik 2026-12-13: 10 min).
pub const MIN_TITLE_SECS: f64 = 600.0;
/// Epizoda je bar ovoliki deo najduže playlist-e.
const EPISODE_SHARE: f64 = 0.6;
/// Takt vremena u MPLS / CLPI (45 kHz).
const TICKS: f64 = 45_000.0;

// ---------------------------------------------------------------- MPLS

#[derive(Debug, Clone, PartialEq)]
pub struct PlayItem {
    /// „00013“ (→ `STREAM/00013.m2ts`).
    pub clip: String,
    pub in_time: u32,
    pub out_time: u32,
    pub multi_angle: bool,
}

impl PlayItem {
    fn secs(&self) -> f64 {
        self.out_time.saturating_sub(self.in_time) as f64 / TICKS
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Video,
    Audio,
    Subtitle,
}

/// Traka iz STN tabele prvog dela: PID u `.m2ts` + jezik (ISO 639-2).
#[derive(Debug, Clone, PartialEq)]
pub struct StnStream {
    pub kind: StreamKind,
    pub pid: u16,
    pub language: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Playlist {
    /// 13 za `00013.mpls`.
    pub number: u32,
    pub items: Vec<PlayItem>,
    /// Počeci poglavlja u sekundama od početka playlist-e.
    pub chapters: Vec<f64>,
    pub streams: Vec<StnStream>,
}

impl Playlist {
    pub fn duration(&self) -> f64 {
        self.items.iter().map(PlayItem::secs).sum()
    }

    fn clip_seq(&self) -> Vec<(&str, u32, u32)> {
        self.items.iter().map(|i| (i.clip.as_str(), i.in_time, i.out_time)).collect()
    }

    fn clip_set(&self) -> BTreeSet<&str> {
        self.items.iter().map(|i| i.clip.as_str()).collect()
    }
}

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(o..o + 2)?.try_into().ok()?))
}

fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(o..o + 4)?.try_into().ok()?))
}

fn lang(b: Option<&[u8]>) -> Option<String> {
    let s = std::str::from_utf8(b?).ok()?.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (s.len() == 3 && s.bytes().all(|c| c.is_ascii_alphabetic())).then(|| s.to_ascii_lowercase())
}

/// MPLS (Blu-ray playlist) → delovi, poglavlja, trake. `None` za nešto što nije MPLS.
pub fn parse_mpls(number: u32, d: &[u8]) -> Option<Playlist> {
    if d.get(0..4)? != b"MPLS" {
        return None;
    }
    let pl = u32_at(d, 8)? as usize;
    let marks_at = u32_at(d, 12)? as usize;
    let n_items = u16_at(d, pl + 6)? as usize;
    let mut off = pl + 10;
    let mut items = Vec::with_capacity(n_items);
    let mut streams = Vec::new();
    for k in 0..n_items {
        let len = u16_at(d, off)? as usize;
        let it = d.get(off + 2..off + 2 + len)?;
        let clip = std::str::from_utf8(it.get(0..5)?).ok()?.to_string();
        let multi_angle = it.get(10)? & 0x10 != 0;
        let in_time = u32_at(it, 12)?;
        let out_time = u32_at(it, 16)?;
        if k == 0 {
            let mut stn = 32;
            if multi_angle {
                let angles = *it.get(32)? as usize;
                stn = 34 + angles.saturating_sub(1) * 10;
            }
            streams = parse_stn(it.get(stn..)?).unwrap_or_default();
        }
        items.push(PlayItem { clip, in_time, out_time, multi_angle });
        off += 2 + len;
    }

    // Oznake: tip 1 = početak poglavlja; vreme je u vremenu dela na koji pokazuje.
    let mut chapters = Vec::new();
    if let Some(n) = u16_at(d, marks_at + 4) {
        let starts: Vec<f64> = items
            .iter()
            .scan(0.0, |acc, i| {
                let s = *acc;
                *acc += i.secs();
                Some(s)
            })
            .collect();
        for m in 0..n as usize {
            let o = marks_at + 6 + m * 14;
            let (Some(&kind), Some(item), Some(ts)) = (d.get(o + 1), u16_at(d, o + 2), u32_at(d, o + 4)) else { break };
            let Some(pi) = items.get(item as usize) else { continue };
            if kind != 1 {
                continue;
            }
            let t = starts[item as usize] + ts.saturating_sub(pi.in_time) as f64 / TICKS;
            if chapters.last().is_none_or(|&last: &f64| t > last + 0.5) {
                chapters.push(t);
            }
        }
    }
    Some(Playlist { number, items, chapters, streams })
}

/// STN tabela: primarni video, audio i PG titlovi (samo trake iz glavnog `.m2ts`).
fn parse_stn(s: &[u8]) -> Option<Vec<StnStream>> {
    let counts = [
        (StreamKind::Video, *s.get(4)?),
        (StreamKind::Audio, *s.get(5)?),
        (StreamKind::Subtitle, *s.get(6)?),
    ];
    let mut q = 16;
    let mut out = Vec::new();
    for (kind, n) in counts {
        for _ in 0..n {
            let el = *s.get(q)? as usize;
            let e = s.get(q + 1..q + 1 + el)?;
            q += 1 + el;
            let al = *s.get(q)? as usize;
            let a = s.get(q + 1..q + 1 + al)?;
            q += 1 + al;
            // Tip 1 = traka u glavnom klipu; ostali tipovi su u pod-putanjama (drugi fajl).
            if e.first() != Some(&1) {
                continue;
            }
            let pid = u16_at(e, 1)?;
            let coding = *a.first()?;
            let language = match (kind, coding) {
                (StreamKind::Video, _) => None,
                (StreamKind::Subtitle, 0x90 | 0x91) => lang(a.get(1..4)),
                _ => lang(a.get(2..5)),
            };
            out.push(StnStream { kind, pid, language });
        }
    }
    Some(out)
}

/// CLPI: početak / kraj prikaza prvog STC niza (da li playlist-a pokriva ceo fajl).
fn clip_span(d: &[u8]) -> Option<(u32, u32)> {
    if d.get(0..4)? != b"HDMV" {
        return None;
    }
    let seq = u32_at(d, 8)? as usize;
    // dužina(4) rezervisano(1) br. ATC(1) SPN_ATC(4) br. STC(1) offset(1) PCR_PID(2) SPN_STC(4)
    let n_atc = *d.get(seq + 5)?;
    if n_atc == 0 || *d.get(seq + 10)? == 0 {
        return None;
    }
    let o = seq + 12 + 2 + 4;
    Some((u32_at(d, o)?, u32_at(d, o + 4)?))
}

// ---------------------------------------------------------------- disk

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TitleKind {
    /// Film (jedna jasno najduža playlist-a).
    Main,
    /// Jedna od više playlist-i sličnog trajanja (disk serije).
    Episode,
    /// Dodatak ≥ 10 min.
    Extra,
    /// Kraće od 10 min (meni, logo, kratak dodatak).
    Short,
    /// Isti sadržaj kao druga playlist-a.
    Duplicate,
    /// Zbir drugih playlist-i.
    PlayAll,
    /// Isti fajl ponovljen (meni / zaštita).
    Loop,
}

impl TitleKind {
    pub fn label(self) -> &'static str {
        match self {
            TitleKind::Main => "Main title",
            TitleKind::Episode => "Episode",
            TitleKind::Extra => "Extra",
            TitleKind::Short => "Short",
            TitleKind::Duplicate => "Duplicate",
            TitleKind::PlayAll => "Play All",
            TitleKind::Loop => "Loop",
        }
    }

    /// Šta se dodaje samo od sebe.
    pub fn is_main(self) -> bool {
        matches!(self, TitleKind::Main | TitleKind::Episode)
    }
}

#[derive(Debug, Clone)]
pub struct Title {
    pub playlist: Playlist,
    pub kind: TitleKind,
    /// Za duplikat: broj playlist-e koju ponavlja.
    pub duplicate_of: Option<u32>,
    /// Redni broj epizode na disku (1…), samo kad ih ima više.
    pub episode: Option<u32>,
    /// Zašto ne može da se enkodira (više delova, deo fajla, nema fajla).
    pub unsupported: Option<&'static str>,
    /// `.m2ts` koji se enkodira (playlist-a sa jednim delom).
    pub clip_path: Option<PathBuf>,
    /// Veličina svih različitih fajlova playlist-e.
    pub size: u64,
}

impl Title {
    pub fn duration(&self) -> f64 {
        self.playlist.duration()
    }
}

#[derive(Debug, Clone)]
pub struct Disc {
    pub root: PathBuf,
    /// Ime foldera diska.
    pub name: String,
    /// Sve playlist-e, redom: film / epizode, dodaci, pa ostalo (po trajanju).
    pub titles: Vec<Title>,
}

impl Disc {
    pub fn main_titles(&self) -> impl Iterator<Item = &Title> {
        self.titles.iter().filter(|t| t.kind.is_main())
    }

    /// Naslov za `.m2ts` (najbolja playlist-a koja ga cela pušta).
    pub fn title_for_clip(&self, clip: &Path) -> Option<&Title> {
        self.titles
            .iter()
            .filter(|t| t.unsupported.is_none() && t.clip_path.as_deref() == Some(clip))
            .min_by_key(|t| t.kind)
    }

    /// Kratak opis za toast: „main title 2:03:55 · 37 other playlists skipped“.
    pub fn summary(&self) -> String {
        let main: Vec<&Title> = self.main_titles().collect();
        let ok = main.iter().filter(|t| t.unsupported.is_none()).count();
        let skipped = self.titles.len() - main.len();
        let mut s = match main.as_slice() {
            [] => format!("no title longer than {} min", MIN_TITLE_SECS as u32 / 60),
            [t] => format!("main title {}", crate::util::format_duration(t.duration())),
            many => format!("{} episodes", many.len()),
        };
        if ok < main.len() {
            s.push_str(&format!(" ({} not supported yet)", main.len() - ok));
        }
        if skipped > 0 {
            s.push_str(&format!(" · {skipped} other playlist{} skipped", if skipped == 1 { "" } else { "s" }));
        }
        s
    }
}

/// Folder diska: ima `BDMV/PLAYLIST` i `BDMV/STREAM`. Prima i sam `BDMV` folder.
pub fn disc_root_of_dir(dir: &Path) -> Option<PathBuf> {
    let has = |d: &Path| d.join("BDMV").join("PLAYLIST").is_dir() && d.join("BDMV").join("STREAM").is_dir();
    if has(dir) {
        return Some(dir.to_path_buf());
    }
    let name = dir.file_name()?.to_string_lossy();
    let parent = if name.eq_ignore_ascii_case("BDMV") {
        dir.parent()?
    } else if name.eq_ignore_ascii_case("STREAM") || name.eq_ignore_ascii_case("PLAYLIST") {
        dir.parent()?.parent()?
    } else {
        return None;
    };
    has(parent).then(|| parent.to_path_buf())
}

/// Folder diska za `.m2ts` iz `BDMV/STREAM` (bez pristupa disku kad putanja nije takva).
pub fn disc_root_of_clip(path: &Path) -> Option<PathBuf> {
    let stream = path.parent()?;
    let bdmv = stream.parent()?;
    if !stream.file_name()?.eq_ignore_ascii_case("STREAM") || !bdmv.file_name()?.eq_ignore_ascii_case("BDMV") {
        return None;
    }
    let root = bdmv.parent()?;
    bdmv.join("PLAYLIST").is_dir().then(|| root.to_path_buf())
}

type DiscCache = Mutex<HashMap<PathBuf, (Option<SystemTime>, Arc<Disc>)>>;

/// Disk (čitanje playlist-i je jeftino, ali ime izvora se traži često — keš po folderu i
/// vremenu izmene foldera PLAYLIST).
pub fn disc(root: &Path) -> Option<Arc<Disc>> {
    static CACHE: OnceLock<DiscCache> = OnceLock::new();
    let playlist_dir = root.join("BDMV").join("PLAYLIST");
    let mtime = std::fs::metadata(&playlist_dir).and_then(|m| m.modified()).ok();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((t, d)) = cache.lock().ok()?.get(root) {
        if *t == mtime {
            return Some(d.clone());
        }
    }
    let d = Arc::new(read_disc(root)?);
    cache.lock().ok()?.insert(root.to_path_buf(), (mtime, d.clone()));
    Some(d)
}

/// Disk za `.m2ts` (ako je iz `BDMV/STREAM`).
pub fn disc_of_clip(path: &Path) -> Option<Arc<Disc>> {
    disc(&disc_root_of_clip(path)?)
}

fn read_disc(root: &Path) -> Option<Disc> {
    let bdmv = root.join("BDMV");
    let mut playlists = Vec::new();
    for e in std::fs::read_dir(bdmv.join("PLAYLIST")).ok()?.flatten() {
        let p = e.path();
        let is_mpls = p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mpls"));
        let number = p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse::<u32>().ok());
        if let (true, Some(n), Ok(d)) = (is_mpls, number, std::fs::read(&p)) {
            if let Some(pl) = parse_mpls(n, &d) {
                playlists.push(pl);
            }
        }
    }
    let stream = bdmv.join("STREAM");
    let clip_path = |c: &str| {
        ["m2ts", "M2TS", "mts", "MTS"].iter().map(|x| stream.join(format!("{c}.{x}"))).find(|p| p.is_file())
    };
    let spans: HashMap<String, (u32, u32)> = playlists
        .iter()
        .flat_map(|p| p.items.iter().map(|i| i.clip.clone()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|c| {
            let d = std::fs::read(bdmv.join("CLIPINF").join(format!("{c}.clpi"))).ok()?;
            Some((c, clip_span(&d)?))
        })
        .collect();
    let size_of = |c: &str| clip_path(c).and_then(|p| std::fs::metadata(p).ok()).map_or(0, |m| m.len());
    let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Some(Disc { root: root.to_path_buf(), name, titles: classify(playlists, &spans, &clip_path, &size_of) })
}

/// Razvrstavanje playlist-i (vidi opis modula). `spans` = početak / kraj fajla iz CLPI.
pub fn classify(
    mut playlists: Vec<Playlist>,
    spans: &HashMap<String, (u32, u32)>,
    clip_path: &dyn Fn(&str) -> Option<PathBuf>,
    size_of: &dyn Fn(&str) -> u64,
) -> Vec<Title> {
    playlists.sort_by_key(|p| p.number);
    let n = playlists.len();
    let mut kind: Vec<Option<TitleKind>> = vec![None; n];
    let mut dup_of = vec![None; n];

    // 1. Petlje.
    for (i, p) in playlists.iter().enumerate() {
        let unique = p.clip_set().len();
        if p.items.len() >= 3 && unique * 2 < p.items.len() || p.items.len() >= 2 && unique == 1 {
            kind[i] = Some(TitleKind::Loop);
        }
    }
    // 2. Duplikati: isti niz delova; ostaje playlist-a sa najviše traka (pa manji broj).
    for i in 0..n {
        if kind[i].is_some() {
            continue;
        }
        let best = (0..n)
            .filter(|&j| kind[j].is_none() && playlists[j].clip_seq() == playlists[i].clip_seq())
            .max_by_key(|&j| (playlists[j].streams.len(), std::cmp::Reverse(playlists[j].number)))
            .unwrap_or(i);
        if best != i {
            kind[i] = Some(TitleKind::Duplicate);
            dup_of[i] = Some(playlists[best].number);
        }
    }
    // 3. Play All: svaki deo pokrivaju bar dve druge playlist-e čiji su delovi podskup ove.
    for i in 0..n {
        let set = playlists[i].clip_set();
        if kind[i].is_some() || set.len() < 2 {
            continue;
        }
        let parts: Vec<BTreeSet<&str>> = (0..n)
            .filter(|&j| j != i && kind[j].is_none())
            .map(|j| playlists[j].clip_set())
            .filter(|s| s.is_subset(&set) && s.len() < set.len())
            .collect();
        let covered: BTreeSet<&str> = parts.iter().flatten().copied().collect();
        if parts.len() >= 2 && covered == set {
            kind[i] = Some(TitleKind::PlayAll);
        }
    }
    // 4. Kratko.
    for i in 0..n {
        if kind[i].is_none() && playlists[i].duration() < MIN_TITLE_SECS {
            kind[i] = Some(TitleKind::Short);
        }
    }
    // 5. Film ili epizode.
    let longest = (0..n).filter(|&i| kind[i].is_none()).map(|i| playlists[i].duration()).fold(0.0, f64::max);
    let group: Vec<usize> =
        (0..n).filter(|&i| kind[i].is_none() && playlists[i].duration() >= longest * EPISODE_SHARE).collect();
    let mut episode = vec![None; n];
    for (k, &i) in group.iter().enumerate() {
        if group.len() == 1 {
            kind[i] = Some(TitleKind::Main);
        } else {
            kind[i] = Some(TitleKind::Episode);
            episode[i] = Some(k as u32 + 1);
        }
    }

    let mut titles: Vec<Title> = playlists
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            let kind = kind[i].unwrap_or(TitleKind::Extra);
            let clips: BTreeSet<&str> = p.clip_set();
            let size = clips.iter().map(|c| size_of(c)).sum();
            let (unsupported, clip_path) = match p.items.as_slice() {
                [item] => {
                    let path = clip_path(&item.clip);
                    let partial = spans.get(&item.clip).is_some_and(|&(start, end)| {
                        let tol = 2 * TICKS as u32;
                        item.in_time > start.saturating_add(tol) || item.out_time.saturating_add(tol) < end
                    });
                    if path.is_none() {
                        (Some("the video file is missing"), None)
                    } else if item.multi_angle {
                        (Some("multi-angle titles are not supported yet"), None)
                    } else if partial {
                        (Some("only part of a video file — not supported yet"), None)
                    } else {
                        (None, path)
                    }
                }
                _ => (Some("made of several video files — not supported yet"), None),
            };
            Title { playlist: p, kind, duplicate_of: dup_of[i], episode: episode[i], unsupported, clip_path, size }
        })
        .collect();
    titles.sort_by(|a, b| {
        a.kind.cmp(&b.kind).then_with(|| match a.kind {
            TitleKind::Episode => a.playlist.number.cmp(&b.playlist.number),
            _ => b.duration().total_cmp(&a.duration()),
        })
    });
    titles
}

// ---------------------------------------------------------------- izvor

/// Ime izvora za `.m2ts` sa diska (umesto „00013“): ime foldera diska; epizode dobijaju
/// „Title 02“, dodaci „Extra 00061“ (ispred godine, da ih `naming::parse_name` zadrži).
pub fn source_stem(path: &Path) -> Option<String> {
    let disc = disc_of_clip(path)?;
    let title = disc.title_for_clip(path);
    let suffix = match title {
        Some(t) if t.kind == TitleKind::Main => None,
        Some(t) if t.episode.is_some() => Some(format!("Title {:02}", t.episode.unwrap_or(0))),
        Some(t) => Some(format!("Extra {:05}", t.playlist.number)),
        None => Some(format!("Clip {}", path.file_stem()?.to_string_lossy())),
    };
    let Some(suffix) = suffix else { return Some(disc.name.clone()) };
    let (words, year, _) = crate::encode::naming::parse_name(&disc.name);
    let base = if words.is_empty() { disc.name.clone() } else { words.join(" ") };
    Some(match year {
        Some(y) => format!("{base} {suffix} ({y})"),
        None => format!("{base} {suffix}"),
    })
}

/// Ime za prikaz (toast, naslov prozora): „Sideways 2004 … .BluRay › 00013.m2ts“.
pub fn display_name(path: &Path) -> Option<String> {
    let root = disc_root_of_clip(path)?;
    Some(format!("{} › {}", root.file_name()?.to_string_lossy(), path.file_name()?.to_string_lossy()))
}

/// Folder izvora za `.m2ts` sa diska = folder diska (izlaz ide pored `BDMV`, ne u `STREAM`).
pub fn source_dir(path: &Path) -> Option<PathBuf> {
    disc_root_of_clip(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimalan MPLS: delovi (klip, in, out) + oznake (deo, vreme) + jezici prvog dela.
    fn mpls(items: &[(&str, u32, u32)], marks: &[(u16, u32)], audio: &[&str], subs: &[&str]) -> Vec<u8> {
        let mut stn = vec![0u8; 16];
        stn[4] = 1;
        stn[5] = audio.len() as u8;
        stn[6] = subs.len() as u8;
        let mut entry = |pid: u16, attr: Vec<u8>| {
            let pid = pid.to_be_bytes();
            stn.extend([9, 1, pid[0], pid[1], 0, 0, 0, 0, 0, 0]);
            stn.push(attr.len() as u8);
            stn.extend(attr);
        };
        entry(0x1011, vec![0x1b, 0x61, 0, 0, 0, 0]);
        for (k, l) in audio.iter().enumerate() {
            let mut a = vec![0x83, 0x61];
            a.extend(l.bytes());
            entry(0x1100 + k as u16, a);
        }
        for (k, l) in subs.iter().enumerate() {
            let mut a = vec![0x90];
            a.extend(l.bytes());
            a.push(0);
            entry(0x1200 + k as u16, a);
        }
        let stn_len = (stn.len() - 2) as u16;
        stn[0..2].copy_from_slice(&stn_len.to_be_bytes());

        let mut pl = vec![0u8; 10];
        pl[6..8].copy_from_slice(&(items.len() as u16).to_be_bytes());
        for (k, (clip, a, b)) in items.iter().enumerate() {
            let mut it = Vec::new();
            it.extend(clip.bytes());
            it.extend(b"M2TS");
            it.extend([0, 1, 0]);
            it.extend(a.to_be_bytes());
            it.extend(b.to_be_bytes());
            it.extend([0u8; 12]);
            if k == 0 {
                it.extend(&stn);
            } else {
                it.extend([0u8; 16]);
            }
            pl.extend((it.len() as u16).to_be_bytes());
            pl.extend(it);
        }
        let mut mk = vec![0u8; 6];
        mk[4..6].copy_from_slice(&(marks.len() as u16).to_be_bytes());
        for (item, t) in marks {
            mk.extend([0, 1]);
            mk.extend(item.to_be_bytes());
            mk.extend(t.to_be_bytes());
            mk.extend([0xff, 0xff, 0, 0, 0, 0]);
        }
        let mut d = b"MPLS0200".to_vec();
        let pl_at = 40u32;
        let mk_at = pl_at + pl.len() as u32;
        d.extend(pl_at.to_be_bytes());
        d.extend(mk_at.to_be_bytes());
        d.resize(40, 0);
        d.extend(pl);
        d.extend(mk);
        d
    }

    const T: u32 = 45_000;

    fn pl(number: u32, items: &[(&str, u32, u32)]) -> Playlist {
        parse_mpls(number, &mpls(items, &[], &[], &[])).unwrap()
    }

    fn titles(pls: Vec<Playlist>) -> Vec<Title> {
        classify(pls, &HashMap::new(), &|c| Some(PathBuf::from(format!("/d/BDMV/STREAM/{c}.m2ts"))), &|_| 1)
    }

    fn kind_of(t: &[Title], n: u32) -> TitleKind {
        t.iter().find(|t| t.playlist.number == n).unwrap().kind
    }

    #[test]
    fn parses_items_streams_chapters() {
        let start = 600 * T;
        let p = parse_mpls(
            13,
            &mpls(&[("00013", start, start + 7435 * T)], &[(0, start), (0, start + 300 * T)], &["eng", "spa"], &["eng", "fra"]),
        )
        .unwrap();
        assert_eq!(p.items.len(), 1);
        assert_eq!(p.items[0].clip, "00013");
        assert!((p.duration() - 7435.0).abs() < 0.01);
        assert_eq!(p.chapters, vec![0.0, 300.0]);
        let langs: Vec<_> = p.streams.iter().map(|s| (s.kind, s.pid, s.language.clone())).collect();
        assert_eq!(langs[0], (StreamKind::Video, 0x1011, None));
        assert_eq!(langs[1], (StreamKind::Audio, 0x1100, Some("eng".into())));
        assert_eq!(langs[2], (StreamKind::Audio, 0x1101, Some("spa".into())));
        assert_eq!(langs[4], (StreamKind::Subtitle, 0x1201, Some("fra".into())));
        assert!(parse_mpls(1, b"HDMV0200").is_none());
    }

    #[test]
    fn movie_disc_like_sideways() {
        let mut loop_items = vec![("00012", 0, 30 * T)];
        loop_items.extend(std::iter::repeat_n(("00053", 0, 47 * T), 301));
        let t = titles(vec![
            pl(12, &loop_items),
            pl(13, &[("00013", 0, 7435 * T)]),
            pl(113, &[("00013", 0, 7435 * T)]),
            pl(888, &[("00045", 0, 28 * T); 101]),
            pl(50, &[("00059", 0, 130 * T), ("00061", 0, 103 * T), ("00062", 0, 198 * T)]),
            pl(51, &[("00059", 0, 130 * T)]),
            pl(52, &[("00061", 0, 103 * T)]),
            pl(53, &[("00062", 0, 198 * T)]),
            pl(61, &[("00054", 0, 982 * T)]),
            pl(2, &[("00001", 0, T / 10)]),
        ]);
        assert_eq!(kind_of(&t, 12), TitleKind::Loop);
        assert_eq!(kind_of(&t, 888), TitleKind::Loop);
        assert_eq!(kind_of(&t, 13), TitleKind::Main);
        assert_eq!(kind_of(&t, 113), TitleKind::Duplicate);
        assert_eq!(kind_of(&t, 50), TitleKind::PlayAll);
        assert_eq!(kind_of(&t, 61), TitleKind::Extra);
        assert_eq!(kind_of(&t, 51), TitleKind::Short);
        assert_eq!(kind_of(&t, 2), TitleKind::Short);
        assert_eq!(t[0].playlist.number, 13);
        assert_eq!(t[0].clip_path.as_deref(), Some(Path::new("/d/BDMV/STREAM/00013.m2ts")));
    }

    #[test]
    fn episode_disc() {
        let t = titles(vec![
            pl(1, &[("00001", 0, 3000 * T), ("00002", 0, 3100 * T), ("00003", 0, 2950 * T)]),
            pl(2, &[("00001", 0, 3000 * T)]),
            pl(3, &[("00002", 0, 3100 * T)]),
            pl(4, &[("00003", 0, 2950 * T)]),
            pl(5, &[("00004", 0, 1200 * T)]),
        ]);
        assert_eq!(kind_of(&t, 1), TitleKind::PlayAll);
        let eps: Vec<(u32, Option<u32>)> =
            t.iter().filter(|t| t.kind == TitleKind::Episode).map(|t| (t.playlist.number, t.episode)).collect();
        assert_eq!(eps, vec![(2, Some(1)), (3, Some(2)), (4, Some(3))]);
        assert_eq!(kind_of(&t, 5), TitleKind::Extra);
    }

    #[test]
    fn unsupported_titles() {
        // Film od više fajlova (seamless branching) i epizoda kao deo jednog fajla.
        let mut spans = HashMap::new();
        spans.insert("00009".to_string(), (0, 6000 * T));
        let t = classify(
            vec![pl(1, &[("00007", 0, 3000 * T), ("00008", 0, 3000 * T)]), pl(2, &[("00009", 0, 3000 * T)])],
            &spans,
            &|c| Some(PathBuf::from(format!("/d/{c}.m2ts"))),
            &|_| 1,
        );
        assert!(t.iter().all(|t| t.unsupported.is_some() && t.clip_path.is_none()));
    }

    /// Pravi disk (ako postoji): `cargo test bluray -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_disc() {
        let Some(root) = std::env::var_os("RECAST_BD") else { return };
        let d = disc(Path::new(&root)).unwrap();
        for t in &d.titles {
            println!(
                "{:05} {:>9} {:<10} {:?} {:?} {}",
                t.playlist.number,
                crate::util::format_duration(t.duration()),
                t.kind.label(),
                t.unsupported,
                t.clip_path,
                t.playlist.chapters.len()
            );
        }
        println!("{}", d.summary());
    }
}
