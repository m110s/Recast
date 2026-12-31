//! Recast bez UI-ja: ffprobe, analiza izvora, Auto pravila, ffmpeg komanda i pokretanje,
//! podešavanja. Koriste ga Linux (GTK, `src/`) i Windows (GPUI, `windows/`) verzija.

// Katalog jezika iz mkv-processor-a (doslovna kopija; encoding deo se ne koristi).
#[allow(dead_code)]
pub mod catalog;
mod catalog_iso639_3;
pub mod encode;
pub mod media;
pub mod os;
pub mod player;
pub mod queue;
pub mod recent;
pub mod report;
pub mod settings;
pub mod speed;
pub mod system;
pub mod tools;
pub mod util;
