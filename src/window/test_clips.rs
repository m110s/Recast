//! „Test Clips“ — isečci probnog enkoda (procena veličine) kao mreža sličica, kao mreža
//! kadrova u Overview-u (korisnik 2026-12-14). Miš iznad sličice: **Source** (isti deo
//! izvora, kopija bez enkoda) i **Encoded** (isečak probnog enkoda) se otvaraju u plejeru;
//! dvoklik = Encoded. Sličice se prave pri prvom otvaranju (kadar na 1 s, keš).

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::glib::{self, clone};

use super::Window;
use crate::encode::plan;
use crate::media::analysis::{self, ESTIMATE_CLIP_SECS};
use crate::util::{format_duration, format_size};

/// Kolona u mreži (16 isečaka = 4 × 4).
const COLUMNS: i32 = 4;

impl Window {
    /// `win.test-clips`: prozor sa isečcima poslednjeg probnog enkoda posla u radu.
    pub(super) fn test_clips(&self) {
        let Some(item) = self.analysed_item() else { return };
        let (Some(info), Some(estimate)) = (item.info(), item.analysis().and_then(|a| a.estimate)) else { return };
        let path = info.path.clone();
        let clips: Vec<(usize, analysis::EstimateClip)> = estimate
            .clips
            .iter()
            .cloned()
            .enumerate()
            .filter(|(i, _)| analysis::estimate_clip(&path, *i).exists())
            .collect();
        if clips.is_empty() {
            self.toast("The test clips are gone (cache cleared) — Re-estimate makes new ones");
            return;
        }
        let resolved = item.group().and_then(|g| plan::resolve(&info, &g.current_settings()));
        let stale = resolved.as_ref().is_some_and(|r| plan::video_key(&r.video) != estimate.key);
        // Razmera sličice = razmera izlaza (posle crop-a / smanjenja).
        let ratio = resolved
            .as_ref()
            .map(|r| r.video.out_size())
            .filter(|(w, h)| *w > 0 && *h > 0)
            .map(|(w, h)| w as f32 / h as f32)
            .unwrap_or(16.0 / 9.0);
        let zscale = self.imp().system.get().is_none_or(|s| s.zscale);

        // Zaglavlje: naslov + podešavanja isečaka; folder levo.
        let subtitle = if estimate.summary.is_empty() {
            format!("{} clips × {} s", clips.len(), ESTIMATE_CLIP_SECS)
        } else {
            format!("{} clips × {} s · {}", clips.len(), ESTIMATE_CLIP_SECS, estimate.summary)
        };
        let title = adw::WindowTitle::new("Test Clips", &subtitle);
        title.set_tooltip_text(Some(
            "Clips of the test encode, spread over the video and encoded with the job's settings. Point at a clip: Source plays the same seconds of the original, Encoded plays the test encode (double-click does the same). Video only, no sound; film grain is added by the player, as in the real encode.",
        ));
        let folder = gtk::Button::builder().icon_name("folder-open-symbolic").tooltip_text("Open the folder with the clips").build();
        let dir = analysis::estimate_dir(&path);
        folder.connect_clicked(move |_| {
            let uri = gtk::gio::File::for_path(&dir).uri();
            let _ = gtk::gio::AppInfo::launch_default_for_uri(&uri, None::<&gtk::gio::AppLaunchContext>);
        });
        let header = adw::HeaderBar::builder().title_widget(&title).build();
        header.pack_start(&folder);

        // Mreža kartica.
        let grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .column_spacing(12)
            .row_spacing(12)
            .margin_top(12)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();
        let max = clips.iter().map(|(_, c)| c.bytes).max().unwrap_or(0);
        let mut pictures: Vec<(usize, gtk::Picture, adw::Spinner)> = Vec::new();
        for (n, (i, clip)) in clips.iter().enumerate() {
            let (card, picture, spinner) = self.clip_card(&info, *i, clip, clip.bytes == max && clips.len() > 1, ratio);
            grid.attach(&card, n as i32 % COLUMNS, n as i32 / COLUMNS, 1, 1);
            pictures.push((*i, picture, spinner));
        }
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height((self.height() - 140).max(240))
            .child(&grid)
            .build();

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        // Zastarela podešavanja: traka ispod zaglavlja (ne menja raspored mreže).
        if stale {
            let banner = adw::Banner::new("Made with earlier settings — Re-estimate makes clips with the current ones");
            banner.set_revealed(true);
            toolbar.add_top_bar(&banner);
        }
        toolbar.set_content(Some(&scroll));

        // Veličina: širina do prozora aplikacije, visina koliko mreža traži (skrol kad nema
        // mesta) — korisnik: ne mora preko cele aplikacije.
        let dialog = adw::Dialog::builder()
            .title("Test Clips")
            .content_width((self.width() - 48).clamp(360, 1180))
            .child(&toolbar)
            .build();
        dialog.present(Some(self));

        // Sličice: na pozadinskoj niti, po jedna kako stigne (iz keša odmah).
        let (tx, rx) = async_channel::unbounded::<(usize, Option<std::path::PathBuf>)>();
        let thread_info = info.clone();
        let ids: Vec<usize> = pictures.iter().map(|(i, _, _)| *i).collect();
        std::thread::spawn(move || {
            for i in ids {
                let r = analysis::clip_thumb(&thread_info, i, zscale).ok();
                if tx.send_blocking((i, r)).is_err() {
                    break; // prozor je zatvoren
                }
            }
        });
        glib::spawn_future_local(async move {
            while let Ok((i, path)) = rx.recv().await {
                let Some((_, picture, spinner)) = pictures.iter().find(|(n, _, _)| *n == i) else { continue };
                spinner.set_visible(false);
                if let Some(p) = path {
                    picture.set_filename(Some(&p));
                }
            }
        });
    }

    /// Kartica isečka: sličica (+ Source / Encoded na hover), ispod vreme i bitrate.
    fn clip_card(
        &self,
        info: &crate::media::probe::MediaInfo,
        i: usize,
        clip: &analysis::EstimateClip,
        heaviest: bool,
        ratio: f32,
    ) -> (gtk::Box, gtk::Picture, adw::Spinner) {
        let start = clip.start;
        let picture = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).can_shrink(true).build();
        let spinner = adw::Spinner::builder().width_request(24).height_request(24).halign(gtk::Align::Center).valign(gtk::Align::Center).build();

        // Dugmad na hover (OSD, jednake širine, na sredini sličice).
        let source = gtk::Button::builder().label("Source").width_request(96).css_classes(["osd"]).build();
        source.set_tooltip_text(Some("The same seconds of the original (copied, not encoded)"));
        let encoded = gtk::Button::builder().label("Encoded").width_request(96).css_classes(["osd"]).build();
        encoded.set_tooltip_text(Some("The clip of the test encode"));
        let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
        buttons.append(&source);
        buttons.append(&encoded);
        let reveal = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::Crossfade)
            .transition_duration(150)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .child(&buttons)
            .build();

        let overlay = gtk::Overlay::builder().child(&picture).build();
        overlay.add_overlay(&spinner);
        overlay.add_overlay(&reveal);
        let frame = gtk::AspectFrame::builder().ratio(ratio).obey_child(false).child(&overlay).build();
        frame.add_css_class("clip-thumb");
        frame.set_overflow(gtk::Overflow::Hidden);

        let title = gtk::Label::builder().label(format!("Clip {} · {}", i + 1, format_duration(start))).xalign(0.0).build();
        title.add_css_class("heading");
        let mbps = clip.bytes as f64 * 8.0 / ESTIMATE_CLIP_SECS / 1e6;
        let mut sub = format!("{mbps:.1} Mb/s · {}", format_size(clip.bytes));
        if heaviest {
            sub.push_str(" · heaviest");
        }
        let sub_label = gtk::Label::builder().label(sub).xalign(0.0).build();
        sub_label.add_css_class("caption");
        sub_label.add_css_class(if heaviest { "accent" } else { "dim-label" });
        if heaviest {
            sub_label.set_tooltip_text(Some("The clip that took the most bits — where the encoder had the most work"));
        }

        let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["clip-card"]).build();
        card.append(&frame);
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).margin_start(4).margin_end(4).build();
        text.append(&title);
        text.append(&sub_label);
        card.append(&text);

        // Hover: dugmad se pojave preko sličice.
        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter(clone!(
            #[weak]
            reveal,
            move |_, _, _| reveal.set_reveal_child(true)
        ));
        motion.connect_leave(clone!(
            #[weak]
            reveal,
            move |_| reveal.set_reveal_child(false)
        ));
        card.add_controller(motion);

        // Encoded: dugme i dvoklik.
        let clip_path = analysis::estimate_clip(&info.path, i);
        let open_clip = move || crate::player::open(&clip_path, 0.0);
        let open2 = open_clip.clone();
        encoded.connect_clicked(move |_| open_clip());
        let click = gtk::GestureClick::new();
        click.connect_pressed(move |_, n, _, _| {
            if n == 2 {
                open2();
            }
        });
        frame.add_controller(click);

        // Source: kopija dela izvora (na 4K ~0.1 s, posle iz keša).
        let info = info.clone();
        source.connect_clicked(clone!(
            #[weak(rename_to = win)]
            self,
            move |button| {
                let info = info.clone();
                button.set_sensitive(false);
                glib::spawn_future_local(clone!(
                    #[weak]
                    win,
                    #[weak]
                    button,
                    async move {
                        let r = crate::util::on_thread(move || analysis::source_clip(&info, i, start)).await;
                        button.set_sensitive(true);
                        match r {
                            Ok(Ok(p)) => crate::player::open(&p, 0.0),
                            Ok(Err(e)) => win.toast(&format!("Could not cut the source: {e}")),
                            Err(_) => {}
                        }
                    }
                ));
            }
        ));
        (card, picture, spinner)
    }
}
