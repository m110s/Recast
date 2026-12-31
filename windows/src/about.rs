//! Settings › About: ikonica, ime, verzija, autori, licenca. Windows instalacija nosi i
//! FFmpeg i dovi_tool (bin\), pa su navedeni sa svojim licencama (licenses\).

use crate::fluent::{Fluent, glyph, icon};
use crate::settings_ui::{Card, Section, about_card, links};
use gpui_kit::*;
use std::sync::Arc;

const NAME: &str = "Recast";
const COMMENTS: &str = "Converts films and series to AV1 or HEVC: analyzes the source and suggests the settings";
const DEVELOPERS: &str = "Milos, Claude.ai";
const COPYRIGHT: &str = "© 2026";
const WEBSITE: &[(&str, &str)] = &[("github.com/m110s/Recast", "https://github.com/m110s/Recast")];
const LICENSE: &[(&str, &str)] = &[("GNU GPL v3.0", "https://www.gnu.org/licenses/gpl-3.0.html")];
const FFMPEG: &[(&str, &str)] = &[("ffmpeg.org (GPL v3)", "https://ffmpeg.org")];
const DOVI_TOOL: &[(&str, &str)] = &[("github.com/quietvoid/dovi_tool (MIT)", "https://github.com/quietvoid/dovi_tool")];

pub fn app_icon() -> Arc<Image> {
    static ICON: std::sync::OnceLock<Arc<Image>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            include_bytes!("../../data/icons/scalable/apps/rs.recast.Recast.svg").to_vec(),
        ))
    })
    .clone()
}

/// Settings › About
pub fn sections(f: &Fluent) -> Vec<Section> {
    vec![
        Section::new(
            "",
            vec![
                about_card(app_icon(), NAME, env!("CARGO_PKG_VERSION"), COMMENTS, f),
                Card::new(glyph(icon::GLOBE), "Website").about("Source code, new versions, reporting problems").control(links("website", WEBSITE)),
                Card::new(glyph(icon::CONTACT), "Developers").about(DEVELOPERS),
                Card::new(glyph(icon::DOCUMENT), "License").about(COPYRIGHT).control(links("license", LICENSE)),
            ],
        ),
        Section::new(
            "Thanks to",
            vec![
                Card::new(glyph(icon::VIDEO), "FFmpeg, SVT-AV1, x265, Opus and VMAF")
                    .about("Read, measure and encode the video; come with Recast")
                    .control(links("ffmpeg", FFMPEG)),
                Card::new(glyph(icon::VIDEO), "dovi_tool")
                    .about("Converts the Dolby Vision metadata; comes with Recast")
                    .control(links("dovi-tool", DOVI_TOOL)),
            ],
        ),
    ]
}
