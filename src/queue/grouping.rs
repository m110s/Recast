//! Kako dodati fajlovi postaju poslovi: film je posao sa jednim fajlom, sezona je
//! grupa epizoda (svaka epizoda je svoj posao u redu, podešavanja su zajednička).
//!
//! Sezona = bar dve epizode (SxxEyy) iz istog foldera sa istim brojem sezone.
//! Fajlovi bez oznake, i epizoda koja je sama, su posebni poslovi.

use std::path::{Path, PathBuf};

use crate::media::scan::episode_tag;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupPlan {
    pub title: String,
    /// Broj sezone; `None` = film (jedan fajl).
    pub season: Option<u32>,
    pub folder: PathBuf,
    pub files: Vec<PathBuf>,
}

/// Stari model sezone (jedna grupa sa zajedničkim podešavanjima) — van upotrebe od 0.25.0
/// (svaka epizoda je svoj posao, „Apply Settings“ prenosi izmene); ostaje sa testovima.
#[allow(dead_code)]
pub fn plan(files: Vec<PathBuf>) -> Vec<GroupPlan> {
    // Redosled grupa prati redosled prvog fajla (skeniranje je već prirodno sortiralo).
    enum Slot {
        Single(PathBuf),
        Season(usize),
    }
    let mut slots = Vec::new();
    // (folder, sezona, [(epizoda, fajl)])
    type Season = (PathBuf, u32, Vec<(u32, PathBuf)>);
    let mut seasons: Vec<Season> = Vec::new();
    for f in files {
        let tag = f.file_name().and_then(|n| episode_tag(&n.to_string_lossy()));
        let parent = f.parent().map(Path::to_path_buf).unwrap_or_default();
        match tag {
            Some((season, episode)) => {
                if let Some(i) = seasons.iter().position(|(p, s, _)| *p == parent && *s == season) {
                    seasons[i].2.push((episode, f));
                } else {
                    seasons.push((parent, season, vec![(episode, f)]));
                    slots.push(Slot::Season(seasons.len() - 1));
                }
            }
            None => slots.push(Slot::Single(f)),
        }
    }

    let seasons_in = |folder: &Path| seasons.iter().filter(|(p, _, eps)| p == folder && eps.len() > 1).count();
    let mut out = Vec::new();
    for slot in slots {
        match slot {
            Slot::Single(f) => out.push(single(f)),
            Slot::Season(i) => {
                let (folder, season, eps) = &seasons[i];
                if eps.len() == 1 {
                    out.push(single(eps[0].1.clone()));
                    continue;
                }
                let mut eps = eps.clone();
                eps.sort_by_key(|(e, _)| *e);
                out.push(GroupPlan {
                    title: season_title(folder, *season, seasons_in(folder) > 1),
                    season: Some(*season),
                    folder: folder.clone(),
                    files: eps.into_iter().map(|(_, f)| f).collect(),
                });
            }
        }
    }
    out
}

pub fn single(f: PathBuf) -> GroupPlan {
    GroupPlan {
        title: file_name(&f),
        season: None,
        folder: f.parent().map(Path::to_path_buf).unwrap_or_default(),
        files: vec![f],
    }
}

/// „The Rings of Power · Season 1“ kad se folder zove samo „Season 1“ / „S01“;
/// „Folder · Season 2“ kad folder ima više sezona; inače ime foldera.
#[allow(dead_code)]
fn season_title(folder: &Path, season: u32, mixed: bool) -> String {
    let name = file_name(folder);
    if mixed {
        return format!("{name} · Season {season}");
    }
    if is_generic_season_name(&name) {
        if let Some(parent) = folder.parent().map(file_name).filter(|p| !p.is_empty()) {
            return format!("{parent} · {name}");
        }
    }
    name
}

#[allow(dead_code)]
fn is_generic_season_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    let rest = ["season", "sezona", "staffel", "saison", "s"]
        .iter()
        .find_map(|p| lower.strip_prefix(p))
        .map(|r| r.trim_start_matches([' ', '.', '_', '-']));
    rest.is_some_and(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_digit())) || lower == "specials"
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn season_and_movies() {
        let plans = plan(vec![
            p("/v/Antz (1998).mkv"),
            p("/v/Show/Season 1/Show.S01E02.mkv"),
            p("/v/Show/Season 1/Show.S01E01.mkv"),
            p("/v/Show/Season 1/Show.S01E10.mkv"),
            p("/v/Glass.Onion.mkv"),
        ]);
        assert_eq!(plans.len(), 3);
        assert_eq!(plans[0].title, "Antz (1998).mkv");
        assert_eq!(plans[0].season, None);
        assert_eq!(plans[1].title, "Show · Season 1");
        assert_eq!(plans[1].season, Some(1));
        assert_eq!(
            plans[1].files,
            vec![
                p("/v/Show/Season 1/Show.S01E01.mkv"),
                p("/v/Show/Season 1/Show.S01E02.mkv"),
                p("/v/Show/Season 1/Show.S01E10.mkv"),
            ]
        );
        assert_eq!(plans[2].title, "Glass.Onion.mkv");
    }

    #[test]
    fn lone_episode_is_single_job() {
        let plans = plan(vec![p("/v/Show.S01E03.mkv")]);
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].season, None);
    }

    #[test]
    fn mixed_seasons_in_one_folder() {
        let plans = plan(vec![
            p("/v/Show/Show.S01E01.mkv"),
            p("/v/Show/Show.S01E02.mkv"),
            p("/v/Show/Show.S02E01.mkv"),
            p("/v/Show/Show.S02E02.mkv"),
        ]);
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].title, "Show · Season 1");
        assert_eq!(plans[1].title, "Show · Season 2");
    }

    #[test]
    fn named_season_folder() {
        let plans = plan(vec![
            p("/v/The.Rings.of.Power.S01.2160p/Rop.S01E01.mkv"),
            p("/v/The.Rings.of.Power.S01.2160p/Rop.S01E02.mkv"),
        ]);
        assert_eq!(plans[0].title, "The.Rings.of.Power.S01.2160p");
    }

    #[test]
    fn generic_names() {
        assert!(is_generic_season_name("Season 1"));
        assert!(is_generic_season_name("S01"));
        assert!(is_generic_season_name("sezona_2"));
        assert!(is_generic_season_name("Specials"));
        assert!(!is_generic_season_name("Show S01 2160p"));
        assert!(!is_generic_season_name("Shogun"));
    }

    #[test]
    fn tags() {
        assert_eq!(episode_tag("Show.S01E02.mkv"), Some((1, 2)));
        assert_eq!(episode_tag("show s1e10.mkv"), Some((1, 10)));
        assert_eq!(episode_tag("Show.S02.E03.mkv"), Some((2, 3)));
        assert_eq!(episode_tag("Mess01E02.mkv"), None);
        assert_eq!(episode_tag("Antz.mkv"), None);
    }
}
