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
//! Izvor naslova (`Title::source`): playlist-a sa jednim delom koji pokriva ceo fajl je sam
//! `.m2ts`; ostale (više fajlova — seamless branching, ili deo fajla — epizode u jednom
//! velikom fajlu) su putanja `.mpls` fajla, a ffmpeg ih čita kroz `concat:` / `subfile`
//! protokol (`input`): delovi idu redom, deo fajla od ulazne tačke (ključni kadar) iz
//! CLPI EP_map-a — bez libbluray-a (njegov `bluray:` protokol je za skok trošio ~66 s).
//! Jezici traka (`StnStream`), poglavlja i trajanje iz playlist-e se dodaju posle
//! ffprobe-a (`probe::probe` → `apply_disc_title`).

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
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

    pub fn clip_set(&self) -> BTreeSet<&str> {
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
            // Oznaka van vremena dela (ne pripada ovoj playlist-i) se preskače.
            if kind != 1 || ts < pi.in_time || ts >= pi.out_time {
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

/// CLPI EP_map prvog toka (video): ulazne tačke (ključni kadrovi) kao (PTS 90 kHz, SPN),
/// rastuće. Raspored kao u libbluray-u (`clpi_parse.c`); bajt u `.m2ts` = SPN × 192.
fn ep_map(d: &[u8]) -> Option<Vec<(u64, u64)>> {
    if d.get(0..4)? != b"HDMV" {
        return None;
    }
    let cpi = u32_at(d, 16)? as usize;
    if u32_at(d, cpi)? == 0 {
        return None;
    }
    let ep = cpi + 6;
    if *d.get(ep + 1)? == 0 {
        return None;
    }
    // Tok: PID(16) rezervisano(10) tip(4) br. grubih(16) br. finih(18) adresa(32).
    let e = ep + 2;
    let bits = d.get(e + 2..e + 8)?.iter().fold(0u64, |acc, &b| acc << 8 | b as u64);
    let n_coarse = ((bits >> 18) & 0xFFFF) as usize;
    let n_fine = (bits & 0x3FFFF) as usize;
    let s = ep + u32_at(d, e + 8)? as usize;
    let fine_at = s + u32_at(d, s)? as usize;
    let mut coarse = Vec::with_capacity(n_coarse);
    for k in 0..n_coarse {
        let a = u32_at(d, s + 4 + k * 8)?;
        coarse.push(((a >> 14) as usize, (a & 0x3FFF) as u64, u32_at(d, s + 8 + k * 8)? as u64));
    }
    let mut out = Vec::with_capacity(n_fine);
    let mut c = 0;
    for j in 0..n_fine {
        while c + 1 < coarse.len() && coarse[c + 1].0 <= j {
            c += 1;
        }
        let &(_, cpts, cspn) = coarse.get(c)?;
        let f = u32_at(d, fine_at + j * 4)? as u64;
        let pts = ((cpts & !1) << 19) + (((f >> 17) & 0x7FF) << 9);
        let spn = (cspn & !0x1FFFF) + (f & 0x1FFFF);
        out.push((pts, spn));
    }
    Some(out)
}

/// Deo izvora za ffmpeg: ceo `.m2ts` ili bajtovi [start, end) — od ulazne tačke pre
/// početka dela (ffmpeg ne može da dekodira od proizvoljnog bajta: „non-existing PPS“).
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub path: PathBuf,
    pub start: u64,
    pub end: Option<u64>,
}

impl Segment {
    fn whole(&self) -> bool {
        self.start == 0 && self.end.is_none()
    }

    fn url(&self) -> String {
        let path = self.path.to_string_lossy();
        if self.whole() {
            path.into_owned()
        } else {
            // `end` 0 = do kraja fajla.
            format!("subfile,,start,{},end,{},,:{path}", self.start, self.end.unwrap_or(0))
        }
    }
}

/// Deo fajla za `in_time` … `out_time` (45 kHz) po EP_map-u.
fn segment(path: PathBuf, eps: &[(u64, u64)], item: &PlayItem) -> Segment {
    let (in90, out90) = (item.in_time as u64 * 2, item.out_time as u64 * 2);
    let first = eps.iter().rposition(|&(pts, _)| pts <= in90).unwrap_or(0);
    let start = if first == 0 { 0 } else { eps[first].1 * 192 };
    let end = eps.iter().find(|&&(pts, _)| pts >= out90).map(|&(_, spn)| spn * 192);
    Segment { path, start, end }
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
    /// Ceo sadržaj je deo druge playlist-e (izbor scena, isečak) — može ručno.
    Part,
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
            TitleKind::Part => "Part",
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
    /// Za duplikat / deo: broj playlist-e koju ponavlja / koja ga sadrži.
    pub duplicate_of: Option<u32>,
    /// Redni broj epizode na disku (1…), samo kad ih ima više.
    pub episode: Option<u32>,
    /// Zašto ne može da se enkodira (više uglova, nema fajla, nečitljiv CLPI).
    pub unsupported: Option<&'static str>,
    /// Šta se dodaje u Videos: `.m2ts` kad playlist-a pušta ceo jedan fajl, inače `.mpls`.
    pub source: Option<PathBuf>,
    /// Delovi za ffmpeg (za `.mpls` izvor).
    pub segments: Vec<Segment>,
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

    /// Naslov za izvor (`.m2ts`: najbolja playlist-a koja ga celog pušta; `.mpls`: ta playlist-a).
    pub fn title_for(&self, source: &Path) -> Option<&Title> {
        self.titles
            .iter()
            .filter(|t| t.unsupported.is_none() && t.source.as_deref() == Some(source))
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

/// Folder diska za `.m2ts` iz `BDMV/STREAM` ili `.mpls` iz `BDMV/PLAYLIST` (bez pristupa
/// disku kad putanja nije takva).
pub fn disc_root_of_file(path: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    let bdmv = dir.parent()?;
    let dir_name = dir.file_name()?;
    if !(dir_name.eq_ignore_ascii_case("STREAM") || dir_name.eq_ignore_ascii_case("PLAYLIST"))
        || !bdmv.file_name()?.eq_ignore_ascii_case("BDMV")
    {
        return None;
    }
    let root = bdmv.parent()?;
    (bdmv.join("PLAYLIST").is_dir() && bdmv.join("STREAM").is_dir()).then(|| root.to_path_buf())
}

/// `.mpls` (izvor naslova od više delova).
pub fn is_playlist(path: &Path) -> bool {
    path.extension().is_some_and(|x| x.eq_ignore_ascii_case("mpls"))
}

/// CLPI jednog fajla: raspon prikaza (45 kHz) + ulazne tačke (PTS 90 kHz, SPN).
type ClipInfo = (Option<(u32, u32)>, Option<Vec<(u64, u64)>>);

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

/// Disk za `.m2ts` / `.mpls` sa diska.
pub fn disc_of_file(path: &Path) -> Option<Arc<Disc>> {
    disc(&disc_root_of_file(path)?)
}

/// Ulaz za ffmpeg / ffprobe: `.mpls` → `concat:` / `subfile` delova, ostalo sama putanja.
pub fn input(path: &Path) -> OsString {
    if is_playlist(path) {
        if let Some(url) = disc_of_file(path).and_then(|d| d.title_for(path).map(|t| segments_url(&t.segments))) {
            return url.into();
        }
    }
    path.as_os_str().to_owned()
}

fn segments_url(segments: &[Segment]) -> String {
    match segments {
        [one] => one.url(),
        many => format!("concat:{}", many.iter().map(Segment::url).collect::<Vec<_>>().join("|")),
    }
}

/// Veličina izvora (`.mpls` → delovi koje pušta, ne sam fajl playlist-e).
pub fn source_size(path: &Path) -> u64 {
    if is_playlist(path) {
        if let Some(t) = disc_of_file(path).as_deref().and_then(|d| d.title_for(path).map(|t| t.size)) {
            return t;
        }
    }
    std::fs::metadata(path).map_or(0, |m| m.len())
}

/// Fajl koji može da se pusti u plejeru (`.mpls` → prvi deo).
pub fn playable(path: &Path) -> PathBuf {
    if is_playlist(path) {
        if let Some(seg) = disc_of_file(path).and_then(|d| d.title_for(path).and_then(|t| t.segments.first().cloned())) {
            return seg.path;
        }
    }
    path.to_path_buf()
}

fn read_disc(root: &Path) -> Option<Disc> {
    let bdmv = root.join("BDMV");
    let mut playlists = Vec::new();
    let mut mpls_paths = HashMap::new();
    for e in std::fs::read_dir(bdmv.join("PLAYLIST")).ok()?.flatten() {
        let p = e.path();
        let number = p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse::<u32>().ok());
        if let (true, Some(n), Ok(d)) = (is_playlist(&p), number, std::fs::read(&p)) {
            if let Some(pl) = parse_mpls(n, &d) {
                playlists.push(pl);
                mpls_paths.insert(n, p);
            }
        }
    }
    let stream = bdmv.join("STREAM");
    let clip_path = |c: &str| {
        ["m2ts", "M2TS", "mts", "MTS"].iter().map(|x| stream.join(format!("{c}.{x}"))).find(|p| p.is_file())
    };
    // CLPI po fajlu: raspon prikaza + ulazne tačke.
    let clips: HashMap<String, ClipInfo> = playlists
        .iter()
        .flat_map(|p| p.items.iter().map(|i| i.clip.clone()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|c| {
            let d = std::fs::read(bdmv.join("CLIPINF").join(format!("{c}.clpi"))).ok()?;
            let info = (clip_span(&d), ep_map(&d));
            Some((c, info))
        })
        .collect();
    let source_of = |p: &Playlist| -> Result<(PathBuf, Vec<Segment>), &'static str> {
        if p.items.iter().any(|i| i.multi_angle) {
            return Err("multi-angle titles are not supported yet");
        }
        let mut segments = Vec::new();
        for item in &p.items {
            let path = clip_path(&item.clip).ok_or("a video file is missing")?;
            let (span, eps) = clips.get(&item.clip).map_or((None, None), |(s, e)| (*s, e.as_deref()));
            let tol = 2 * TICKS as u32;
            // Bez CLPI-a: ceo fajl (kao ranije).
            let whole = span.is_none_or(|(start, end)| item.in_time <= start + tol && item.out_time + tol >= end);
            if whole {
                segments.push(Segment { path, start: 0, end: None });
            } else {
                let eps = eps.ok_or("the clip info (CLPI) can't be read")?;
                segments.push(segment(path, eps, item));
            }
        }
        match segments.as_slice() {
            [one] if one.whole() => Ok((one.path.clone(), segments)),
            _ if segments.len() > 1 && segments.iter().any(|s| s.path.to_string_lossy().contains('|')) => {
                Err("the folder name contains “|” — rename the folder")
            }
            _ => Ok((mpls_paths.get(&p.number).cloned().ok_or("the playlist is missing")?, segments)),
        }
    };
    let size_of = |c: &str| clip_path(c).and_then(|p| std::fs::metadata(p).ok()).map_or(0, |m| m.len());
    let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Some(Disc { root: root.to_path_buf(), name, titles: classify(playlists, &source_of, &size_of) })
}

/// Izvor naslova: (putanja koja se dodaje, delovi za ffmpeg) ili razlog zašto ne može.
pub type SourceOf<'a> = dyn Fn(&Playlist) -> Result<(PathBuf, Vec<Segment>), &'static str> + 'a;

/// Razvrstavanje playlist-i (vidi opis modula).
pub fn classify(mut playlists: Vec<Playlist>, source_of: &SourceOf, size_of: &dyn Fn(&str) -> u64) -> Vec<Title> {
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
    // 3. Play All: bar dve druge playlist-e leže unutar ove (isti fajl, vreme unutar
    // njenog dela), ne preklapaju se i zajedno pokrivaju ≥ 90% nje. Radi i za epizode u
    // jednom velikom fajlu; izbor scena (svaka od poglavlja N do kraja) se preklapa → nije.
    let tol = 2 * TICKS as u32;
    let inside = |j: &Playlist, i: &Playlist| {
        j.items.iter().all(|a| {
            i.items.iter().any(|b| a.clip == b.clip && a.in_time + tol >= b.in_time && a.out_time <= b.out_time + tol)
        })
    };
    for i in 0..n {
        let whole = playlists[i].duration();
        if kind[i].is_some() || whole <= 0.0 {
            continue;
        }
        let parts: Vec<&Playlist> = (0..n)
            .filter(|&j| j != i && kind[j].is_none())
            .map(|j| &playlists[j])
            .filter(|p| p.duration() < whole * 0.95 && inside(p, &playlists[i]))
            .collect();
        if parts.len() < 2 {
            continue;
        }
        let mut spans: Vec<(&str, u32, u32)> =
            parts.iter().flat_map(|p| p.items.iter().map(|t| (t.clip.as_str(), t.in_time, t.out_time))).collect();
        spans.sort();
        let mut union = 0u64;
        let mut cur: Option<(&str, u32, u32)> = None;
        for (c, a, b) in spans {
            match cur {
                Some((cc, ca, cb)) if cc == c && a <= cb => cur = Some((cc, ca, cb.max(b))),
                _ => {
                    if let Some((_, ca, cb)) = cur {
                        union += (cb - ca) as u64;
                    }
                    cur = Some((c, a, b));
                }
            }
        }
        if let Some((_, ca, cb)) = cur {
            union += (cb - ca) as u64;
        }
        let union = union as f64 / TICKS;
        let sum: f64 = parts.iter().map(|p| p.duration()).sum();
        if union >= whole * 0.9 && sum <= union * 1.1 {
            kind[i] = Some(TitleKind::PlayAll);
        }
    }
    // 3b. Deo druge playlist-e (izbor scena: od poglavlja N do kraja) — inače bi sa filmom
    // činio „epizode“ sličnog trajanja.
    for i in 0..n {
        if kind[i].is_some() {
            continue;
        }
        let whole = playlists[i].duration();
        let container = (0..n)
            .filter(|&j| j != i && kind[j].is_none() && playlists[j].duration() > whole * 1.05)
            .filter(|&j| inside(&playlists[i], &playlists[j]))
            .max_by(|&a, &b| playlists[a].duration().total_cmp(&playlists[b].duration()));
        if let Some(j) = container {
            kind[i] = Some(TitleKind::Part);
            dup_of[i] = Some(playlists[j].number);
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
            let mut size = clips.iter().map(|c| size_of(c)).sum();
            // Petlje i Play All se ne enkoduju — ne treba im ni izvor.
            let (unsupported, source, segments) = match kind {
                TitleKind::Loop | TitleKind::PlayAll | TitleKind::Duplicate => (None, None, Vec::new()),
                _ => match source_of(&p) {
                    Ok((path, segments)) => (None, Some(path), segments),
                    Err(why) => (Some(why), None, Vec::new()),
                },
            };
            // Deo fajla: veličina tog dela, ne celog fajla.
            if segments.len() == p.items.len() && segments.iter().any(|s| !s.whole()) {
                size = segments
                    .iter()
                    .zip(&p.items)
                    .map(|(s, item)| s.end.unwrap_or_else(|| size_of(&item.clip)).saturating_sub(s.start))
                    .sum();
            }
            Title { playlist: p, kind, duplicate_of: dup_of[i], episode: episode[i], unsupported, source, segments, size }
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

/// Ime izvora za `.m2ts` / `.mpls` sa diska (umesto „00013“): ime foldera diska; epizode
/// dobijaju „Title 02“, dodaci „Extra 00061“ (ispred godine, da ih `naming::parse_name` zadrži).
pub fn source_stem(path: &Path) -> Option<String> {
    let disc = disc_of_file(path)?;
    let title = disc.title_for(path);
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
    let root = disc_root_of_file(path)?;
    Some(format!("{} › {}", root.file_name()?.to_string_lossy(), path.file_name()?.to_string_lossy()))
}

/// Folder izvora za fajl sa diska = folder diska (izlaz ide pored `BDMV`, ne u `STREAM`).
pub fn source_dir(path: &Path) -> Option<PathBuf> {
    disc_root_of_file(path)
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

    /// Kao `read_disc`: jedan deo od početka fajla = `.m2ts`, ostalo `.mpls` sa delovima.
    fn test_source(p: &Playlist) -> Result<(PathBuf, Vec<Segment>), &'static str> {
        if p.items.iter().any(|i| i.multi_angle) {
            return Err("multi-angle");
        }
        let segments: Vec<Segment> = p
            .items
            .iter()
            .map(|i| Segment {
                path: PathBuf::from(format!("/d/BDMV/STREAM/{}.m2ts", i.clip)),
                start: i.in_time as u64,
                end: None,
            })
            .collect();
        match segments.as_slice() {
            [one] if one.whole() => Ok((one.path.clone(), segments)),
            _ => Ok((PathBuf::from(format!("/d/BDMV/PLAYLIST/{:05}.mpls", p.number)), segments)),
        }
    }

    fn titles(pls: Vec<Playlist>) -> Vec<Title> {
        classify(pls, &test_source, &|_| 1)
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
        assert_eq!(t[0].source.as_deref(), Some(Path::new("/d/BDMV/STREAM/00013.m2ts")));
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
    fn several_files_and_parts_of_a_file() {
        // Film od više fajlova (seamless branching) → `.mpls` sa delovima redom.
        let t = titles(vec![pl(1, &[("00007", 0, 3000 * T), ("00008", 0, 3000 * T)]), pl(2, &[("00009", 0, 300 * T)])]);
        let main = &t[0];
        assert_eq!(main.kind, TitleKind::Main);
        assert_eq!(main.source.as_deref(), Some(Path::new("/d/BDMV/PLAYLIST/00001.mpls")));
        assert_eq!(segments_url(&main.segments), "concat:/d/BDMV/STREAM/00007.m2ts|/d/BDMV/STREAM/00008.m2ts");

        // Epizode kao delovi jednog fajla + Play All (ceo fajl) + izbor scena (od N do kraja).
        let t = titles(vec![
            pl(1, &[("00001", 0, 9000 * T)]),
            pl(2, &[("00001", 0, 3000 * T)]),
            pl(3, &[("00001", 3000 * T, 6000 * T)]),
            pl(4, &[("00001", 6000 * T, 9000 * T)]),
        ]);
        assert_eq!(kind_of(&t, 1), TitleKind::PlayAll);
        let eps: Vec<u32> = t.iter().filter(|t| t.kind == TitleKind::Episode).map(|t| t.playlist.number).collect();
        assert_eq!(eps, vec![2, 3, 4]);
        assert!(t.iter().filter(|t| t.kind == TitleKind::Episode).all(|t| t.source.is_some()));

        // Izbor scena se preklapa → film ostaje film.
        let t = titles(vec![
            pl(1, &[("00001", 0, 7000 * T)]),
            pl(2, &[("00001", 2000 * T, 7000 * T)]),
            pl(3, &[("00001", 4000 * T, 7000 * T)]),
        ]);
        assert_eq!(kind_of(&t, 1), TitleKind::Main);
        assert_eq!(kind_of(&t, 2), TitleKind::Part);
        assert_eq!(t.iter().find(|t| t.playlist.number == 3).unwrap().duplicate_of, Some(1));

        let mut multi = pl(5, &[("00005", 0, 3000 * T)]);
        multi.items[0].multi_angle = true;
        let t = titles(vec![multi]);
        assert!(t[0].unsupported.is_some() && t[0].source.is_none());
    }

    #[test]
    fn segment_from_entry_points() {
        // Ulazne tačke na 10 s (90 kHz), SPN 1000 po tački.
        let eps: Vec<(u64, u64)> = (0..10).map(|k| (k * 900_000, k * 1000)).collect();
        let item = PlayItem { clip: "00001".into(), in_time: 25 * T, out_time: 61 * T, multi_angle: false };
        let s = segment(PathBuf::from("/d/a.m2ts"), &eps, &item);
        assert_eq!(s, Segment { path: PathBuf::from("/d/a.m2ts"), start: 2000 * 192, end: Some(7000 * 192) });
        assert_eq!(s.url(), format!("subfile,,start,{},end,{},,:/d/a.m2ts", 2000 * 192, 7000 * 192));
        // Od početka do kraja → ceo fajl.
        let item = PlayItem { in_time: 0, out_time: 200 * T, ..item };
        assert!(segment(PathBuf::from("/d/a.m2ts"), &eps, &item).whole());
    }

    /// EP_map pravog fajla: rastuće ulazne tačke unutar fajla.
    #[test]
    #[ignore]
    fn real_ep_map() {
        let Some(root) = std::env::var_os("RECAST_BD") else { return };
        let bdmv = Path::new(&root).join("BDMV");
        let clip = std::env::var("RECAST_CLIP").unwrap_or("00013".into());
        let eps = ep_map(&std::fs::read(bdmv.join("CLIPINF").join(format!("{clip}.clpi"))).unwrap()).unwrap();
        let size = std::fs::metadata(bdmv.join("STREAM").join(format!("{clip}.m2ts"))).unwrap().len();
        println!("{} entry points, first {:?}, last {:?}, file {size}", eps.len(), &eps[..3], eps.last());
        assert!(eps.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1));
        assert!(eps.last().unwrap().1 * 192 < size);
    }

    /// Pravi disk (ako postoji): `cargo test bluray -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_disc() {
        let Some(root) = std::env::var_os("RECAST_BD") else { return };
        let d = disc(Path::new(&root)).unwrap();
        for t in &d.titles {
            println!(
                "{:05} {:>9} {:<10} {:?} {:?} {} {}",
                t.playlist.number,
                crate::util::format_duration(t.duration()),
                t.kind.label(),
                t.unsupported,
                t.source,
                t.playlist.chapters.len(),
                segments_url(&t.segments)
            );
        }
        println!("{}", d.summary());
    }
}
