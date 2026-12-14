//! „Test Clips“ — isečci probnog enkoda (procena veličine) za gledanje u plejeru, uz isti
//! deo izvora za poređenje (korisnik 2026-12-14: posle merenja zrna na Sense and Sensibility
//! — razliku treba videti okom, a probni enkod već pravi 16 isečaka sa podešavanjima posla).

use adw::prelude::*;
use gtk::glib::{self, clone};

use super::Window;
use crate::encode::plan;
use crate::media::analysis::{self, ESTIMATE_CLIP_SECS};
use crate::util::{format_duration, format_size};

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
        let current = item
            .group()
            .and_then(|g| plan::resolve(&info, &g.current_settings()))
            .map(|r| plan::video_key(&r.video));
        let stale = current.is_some_and(|k| k != estimate.key);

        // Opis: šta su isečci i čime su napravljeni.
        let mut text = format!(
            "{} clips × {} s spread over the video, encoded with the job's settings{}.",
            clips.len(),
            ESTIMATE_CLIP_SECS,
            if estimate.summary.is_empty() { String::new() } else { format!(": {}", estimate.summary) }
        );
        if stale {
            text.push_str(" The settings changed since — Re-estimate makes clips with the current ones.");
        }
        text.push_str(" Double-click a clip to play it; Source plays the same seconds of the original. Only video, no sound; film grain is added by the player, as in the real encode.");
        let desc = gtk::Label::builder().label(&text).wrap(true).xalign(0.0).width_chars(40).max_width_chars(70).build();
        desc.add_css_class("dim-label");

        // Najskuplji isečak je istaknut (tu je najviše posla za enkoder).
        let max = clips.iter().map(|(_, c)| c.bytes).max().unwrap_or(0);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .activate_on_single_click(false)
            .css_classes(["boxed-list"])
            .build();
        for (i, clip) in &clips {
            let (i, start) = (*i, clip.start);
            let mbps = clip.bytes as f64 * 8.0 / ESTIMATE_CLIP_SECS / 1e6;
            let row = adw::ActionRow::builder().use_markup(false).activatable(true).build();
            row.set_title(&format!("Clip {} · {}", i + 1, format_duration(start)));
            let mut sub = format!("{mbps:.1} Mb/s · {}", format_size(clip.bytes));
            if clip.bytes == max && clips.len() > 1 {
                sub.push_str(" · the heaviest clip");
            }
            row.set_subtitle(&sub);
            row.set_tooltip_text(Some(&format!(
                "Starts at {} in the source. Double-click or Play opens the encoded clip in the player.",
                format_duration(start)
            )));

            let source = gtk::Button::builder().label("Source").valign(gtk::Align::Center).width_request(90).build();
            source.set_tooltip_text(Some("The same seconds of the original (copied, not encoded) — for comparison"));
            let play = gtk::Button::builder().label("Play").valign(gtk::Align::Center).width_request(90).build();
            play.set_tooltip_text(Some("The encoded clip"));
            row.add_suffix(&source);
            row.add_suffix(&play);

            let clip_path = analysis::estimate_clip(&path, i);
            let open_clip = move || crate::player::open(&clip_path, 0.0);
            let open_clip2 = open_clip.clone();
            play.connect_clicked(move |_| open_clip());
            row.connect_activated(move |_| open_clip2());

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
                            // Kopija dela izvora (bez enkoda) — na 4K ~1 s, posle iz keša.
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
            list.append(&row);
        }

        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height((self.height() - 300).clamp(200, 640))
            .child(&list)
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(6)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();
        content.append(&desc);
        content.append(&scroll);

        // Folder sa isečcima (za upoređivanje u drugom programu).
        let folder = gtk::Button::builder().icon_name("folder-open-symbolic").tooltip_text("Open the folder with the clips").build();
        let dir = analysis::estimate_dir(&path);
        folder.connect_clicked(move |_| {
            let uri = gtk::gio::File::for_path(&dir).uri();
            let _ = gtk::gio::AppInfo::launch_default_for_uri(&uri, None::<&gtk::gio::AppLaunchContext>);
        });
        let header = adw::HeaderBar::new();
        header.pack_start(&folder);
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&content));

        let dialog = adw::Dialog::builder()
            .title("Test Clips")
            .content_width(560.min(self.width() - 80).max(320))
            .child(&toolbar)
            .build();
        dialog.present(Some(self));
    }
}
