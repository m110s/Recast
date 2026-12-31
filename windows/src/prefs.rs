//! Liste jezika u Settings (kao GTK verzija, window/prefs_lists.rs): redosled,
//! dodavanje, uklanjanje, pretraga, proizvoljan BCP 47 tag. Svaka izmena se odmah
//! snima u settings.toml.

use recast_core::{catalog, settings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogKind {
    /// Jedna lista za titlove i audio
    Language,
    /// Auto-selekcija pri učitavanju (Preferences › Streams) — bez redosleda
    AutoSelectAudio,
    AutoSelectSubtitle,
}

impl CatalogKind {
    /// Aktivna lista iz Preferences
    pub fn configured_ids(self) -> Vec<String> {
        let s = settings::get();
        match self {
            CatalogKind::Language => s.languages,
            CatalogKind::AutoSelectAudio => s.auto_select_audio_languages,
            CatalogKind::AutoSelectSubtitle => s.auto_select_subtitle_languages,
        }
    }

    pub fn save_ids(self, ids: &[String]) {
        let ids = ids.to_vec();
        settings::update(|s| match self {
            CatalogKind::Language => s.languages = ids,
            CatalogKind::AutoSelectAudio => s.auto_select_audio_languages = ids,
            CatalogKind::AutoSelectSubtitle => s.auto_select_subtitle_languages = ids,
        });
    }

    /// Svi ID-jevi iz kataloga
    pub fn all_ids(self) -> Vec<String> {
        catalog::LANGUAGES.iter().map(|l| l.tag.to_string()).collect()
    }

    /// Redosled je bitan (meni + prva stavka = podrazumevana)
    pub fn ordered(self) -> bool {
        self == CatalogKind::Language
    }

    /// Liste sa redosledom moraju imati bar jednu stavku (podrazumevanu)
    pub fn min_len(self) -> usize {
        if self.ordered() { 1 } else { 0 }
    }

    /// Naslov reda u Preferences listi ("Serbian (Latin)" / "Windows-1250 (Central European)")
    pub fn row_title(self, id: &str) -> String {
        catalog::language_name(id)
    }

    /// Tekst po kome se pretražuje u "Add" stranici (naziv, ID, alternativni kodovi)
    pub fn search_haystack(self, id: &str) -> String {
        let extra = catalog::find_language(id).map(|l| l.iso639_2.to_string()).unwrap_or_default();
        format!("{} {} {}", self.row_title(id), id, extra).to_lowercase()
    }

    /// Opis kad pretraga nema rezultata
    pub fn no_results_text(self) -> &'static str {
        "Try a different name, or type a BCP 47 tag such as sr-Latn"
    }

    /// Stavke kataloga koje još nisu aktivne, po nazivu — varijante
    /// ("Serbian (Latin)") stoje uz osnovni jezik
    pub fn add_candidates(self, active: &[String]) -> Vec<String> {
        let mut ids: Vec<String> = self.all_ids().into_iter().filter(|id| !contains(active, id)).collect();
        ids.sort_by_key(|id| self.row_title(id).to_lowercase());
        ids
    }

    /// Kandidati koji odgovaraju upitu (sve reči upita, bez obzira na velika slova)
    pub fn filter(self, candidates: &[String], query: &str) -> Vec<String> {
        candidates.iter().filter(|id| matches(&self.search_haystack(id), query)).cloned().collect()
    }

    /// Proizvoljan tag iz upita: validan BCP 47, nije u katalogu i nije već aktivan
    pub fn custom_tag(self, query: &str, active: &[String]) -> Option<String> {
        catalog::canonicalize_tag(query.trim())
            .filter(|t| catalog::find_language(t).is_none())
            .filter(|t| !contains(active, t))
    }
}

/// Lista auto-selekcije je prazna
pub const EMPTY_AUTO_SELECT: &str = "None — no tracks are selected by language";

fn contains(ids: &[String], id: &str) -> bool {
    ids.iter().any(|x| x.eq_ignore_ascii_case(id))
}

/// Sve reči upita su u tekstu (tekst je već malim slovima); prazan upit = sve
pub fn matches(haystack: &str, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.split_whitespace().all(|w| haystack.contains(w))
}

// ── Izmene liste (true = lista je promenjena, treba je snimiti) ─────────────

/// Premesti stavku na mesto `to` (ostale se pomeraju)
pub fn move_item(ids: &mut Vec<String>, from: usize, to: usize) -> bool {
    if from >= ids.len() || to >= ids.len() || from == to {
        return false;
    }
    let item = ids.remove(from);
    ids.insert(to, item);
    true
}

pub fn remove_item(kind: CatalogKind, ids: &mut Vec<String>, index: usize) -> bool {
    if ids.len() <= kind.min_len() || index >= ids.len() {
        return false;
    }
    ids.remove(index);
    true
}

/// Dodaj na kraj (duplikat se ne dodaje)
pub fn add_item(ids: &mut Vec<String>, id: &str) -> bool {
    if contains(ids, id) {
        return false;
    }
    ids.push(id.to_string());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn list_operations() {
        let mut v = ids(&["sr", "hr", "en"]);
        assert!(move_item(&mut v, 2, 0));
        assert_eq!(v, ids(&["en", "sr", "hr"]));
        assert!(!move_item(&mut v, 1, 1));
        assert!(!move_item(&mut v, 3, 0));

        assert!(!add_item(&mut v, "EN"));
        assert!(add_item(&mut v, "de"));
        assert_eq!(v.len(), 4);

        // Lista sa redosledom zadržava bar jednu stavku, auto-selekcija može biti prazna
        let mut one = ids(&["sr"]);
        assert!(!remove_item(CatalogKind::Language, &mut one, 0));
        assert!(remove_item(CatalogKind::AutoSelectAudio, &mut one, 0));
        assert!(one.is_empty());
    }

    #[test]
    fn search_and_custom_tags() {
        let kind = CatalogKind::Language;
        let active = ids(&["sr", "en"]);
        let candidates = kind.add_candidates(&active);
        assert!(!candidates.iter().any(|c| c == "sr" || c == "en"));
        assert!(candidates.iter().any(|c| c == "sr-Latn"));

        // Reči u bilo kom redosledu, naziv ili ISO 639-2
        let found = kind.filter(&candidates, "latin serbian");
        assert!(found.iter().any(|c| c == "sr-Latn"));
        assert!(kind.filter(&candidates, "ger").iter().any(|c| c == "de"));
        assert_eq!(kind.filter(&candidates, "").len(), candidates.len());

        // Proizvoljan tag: kanonski oblik, samo ako nije u katalogu ni aktivan
        assert_eq!(kind.custom_tag("sr-latn-me", &active).as_deref(), Some("sr-Latn-ME"));
        assert_eq!(kind.custom_tag("sr-Latn", &active), None);
        assert_eq!(kind.custom_tag("not a tag", &active), None);
    }
}
