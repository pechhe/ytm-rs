//! Unified Following Shows hub & BBC Radio 6 Music catch-up browser on Mac.

use egui::{Rect, RichText, Sense, Ui, pos2, vec2};

use super::*;
use crate::radio::on_demand::{BBC6_STATION_URL, OnDemandEpisode, ResolveState};

pub(super) fn poll_ready(app: &mut App) {
    if let Some(station) = app.radio_ui.on_demand.take_ready() {
        tune(app, station);
        app.radio_ui.view = View::OnAir;
    }
}

pub(super) fn status_banner(app: &mut App, ui: &mut Ui) {
    match app.radio_ui.on_demand.resolve_state() {
        ResolveState::Idle | ResolveState::Ready(_) => {}
        ResolveState::Resolving { title } => {
            egui::Frame::new()
                .fill(theme::glass_panel(0.08))
                .corner_radius(10.0)
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(crate::tr!("radio-ondemand-loading", title = title.as_str()))
                                .font(theme::semibold(13.5))
                                .color(theme::text()),
                        );
                    });
                });
            ui.add_space(12.0);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(120));
        }
        ResolveState::Failed { title, error, web_url } => {
            egui::Frame::new()
                .fill(theme::glass_panel(0.08))
                .corner_radius(10.0)
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!("{title}: {error}"))
                                .font(theme::regular(13.0))
                                .color(theme::text_dim()),
                        );
                        if let Some(url) = web_url
                            && pill(ui, crate::tr!("radio-open-browser"), Some(icon::LINK), false).clicked()
                        {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        }
                        if pill(ui, crate::tr!("ui-close"), Some(icon::X), false).clicked() {
                            app.radio_ui.on_demand.clear_error();
                        }
                    });
                });
            ui.add_space(12.0);
        }
    }
}

pub(super) fn following_page(app: &mut App, ui: &mut Ui) {
    app.radio_ui.on_demand.ensure_bbc6(&app.backend);
    status_banner(app, ui);

    let follows = app.radio.alerts.follows();
    let (_, _, bbc_eps) = app.radio_ui.on_demand.bbc6_snapshot();

    ui.add_space(6.0);
    heading(ui, crate::tr!("radio-view-following"));
    ui.add_space(4.0);
    dim(ui, crate::tr!("radio-following-hub-about"), 13.5);
    ui.add_space(16.0);

    if follows.is_empty() {
        dim(ui, crate::tr!("radio-following-hub-empty"), 14.0);
        return;
    }

    let mut to_play: Option<OnDemandEpisode> = None;
    let mut to_unfollow: Option<String> = None;
    let mut to_open_nts: Option<String> = None;

    for f in &follows {
        let next = app.radio.alerts.next(&f.id);
        let matching_bbc: Vec<&OnDemandEpisode> = bbc_eps
            .iter()
            .filter(|ep| {
                (f.key.is_some() && ep.show_key == f.key)
                    || ep.show_title.to_lowercase().contains(&f.title.to_lowercase())
                    || f.title.to_lowercase().contains(&ep.show_title.to_lowercase())
            })
            .take(4)
            .collect();

        egui::Frame::new()
            .fill(theme::glass_panel(0.05))
            .corner_radius(theme::panel_radius())
            .inner_margin(egui::Margin::symmetric(18, 14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&f.title).font(theme::bold(17.0)).color(theme::text()));
                        let mut sub = f.station_name.clone();
                        if let Some((start_ms, _, _)) = next {
                            sub.push_str(" • ");
                            sub.push_str(&follow::when(start_ms));
                        }
                        dim(ui, &sub, 12.5);
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if pill(ui, crate::tr!("radio-following"), Some(icon::CHECK), false).clicked() {
                            to_unfollow = Some(f.id.clone());
                        }
                        if f.station_name.to_lowercase().contains("nts")
                            && pill(ui, crate::tr!("radio-browse-nts-episodes"), Some(icon::SEARCH), false).clicked()
                        {
                            to_open_nts = Some(f.title.clone());
                        }
                    });
                });

                if !matching_bbc.is_empty() {
                    ui.add_space(10.0);
                    for ep in matching_bbc {
                        if episode_row(ui, ep, false, false).0 {
                            to_play = Some(ep.clone());
                        }
                    }
                }
            });
        ui.add_space(12.0);
    }

    if let Some(id) = to_unfollow {
        app.radio.alerts.unfollow(&id);
    }
    if let Some(ep) = to_play {
        app.radio_ui.on_demand.start_play(&app.backend, ep);
    }
    if let Some(query) = to_open_nts {
        app.radio_ui.nts.search_for(query);
        app.radio_ui.view = View::Nts;
    }
}

pub(super) fn latest(app: &mut App, ui: &mut Ui) {
    app.radio_ui.on_demand.ensure_bbc6(&app.backend);
    status_banner(app, ui);
    heading(ui, crate::tr!("radio-latest"));
    for (name, view) in [(crate::tr!("radio-view-nts"), View::Nts), (crate::tr!("radio-view-bbc6"), View::Bbc6)] {
        ui.horizontal(|ui| {
            ui.label(RichText::new(name).font(theme::semibold(16.)).color(theme::text()));
            if pill(ui, crate::tr!("nav-show-all"), Some(icon::CHEVRON_RIGHT), false).clicked() {
                app.radio_ui.view = view;
            }
        });
        if view == View::Nts {
            nts::recent(app, ui);
            ui.add_space(14.);
        } else {
            bbc_episodes(app, ui, true);
        }
    }
}

pub(super) fn bbc6_page(app: &mut App, ui: &mut Ui) {
    app.radio_ui.on_demand.ensure_bbc6(&app.backend);
    status_banner(app, ui);

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        heading(ui, crate::tr!("radio-view-bbc6"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if pill(ui, crate::tr!("radio-bbc6-refresh"), Some(icon::RADIO), false).clicked() {
                app.radio_ui.on_demand.refresh_bbc6(&app.backend);
            }
        });
    });
    ui.add_space(4.0);
    dim(ui, crate::tr!("radio-bbc6-about"), 13.5);
    ui.add_space(12.0);

    ui.add_sized(
        vec2(ui.available_width().min(420.0), 36.0),
        egui::TextEdit::singleline(&mut app.radio_ui.bbc6_query)
            .hint_text(crate::tr!("radio-bbc6-search-hint")),
    );
    ui.add_space(14.0);

    bbc_episodes(app, ui, false);
}

fn bbc_episodes(app: &mut App, ui: &mut Ui, preview: bool) {
    let (loading, err, episodes) = app.radio_ui.on_demand.bbc6_snapshot();
    if loading && episodes.is_empty() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.add_space(8.0);
            dim(ui, crate::tr!("radio-bbc6-loading"), 13.5);
        });
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(120));
        return;
    }
    if let Some(e) = err
        && episodes.is_empty()
    {
        dim(ui, &e, 13.5);
        return;
    }

    let q = if preview { String::new() } else { app.radio_ui.bbc6_query.trim().to_lowercase() };
    let filtered: Vec<&OnDemandEpisode> = episodes
        .iter()
        .filter(|ep| {
            q.is_empty()
                || ep.show_title.to_lowercase().contains(&q)
                || ep.episode_title.to_lowercase().contains(&q)
                || ep
                    .synopsis
                    .as_deref()
                    .is_some_and(|s| s.to_lowercase().contains(&q))
        })
        .collect();

    if filtered.is_empty() {
        dim(ui, crate::tr!("nav-empty"), 14.0);
        return;
    }

    let mut to_play: Option<OnDemandEpisode> = None;
    let mut to_toggle_follow: Option<(OnDemandEpisode, Option<String>)> = None;

    for ep in filtered.into_iter().take(if preview { 6 } else { usize::MAX }) {
        let show = ep.to_radio_show();
        let followed_id = app.radio.alerts.followed(BBC6_STATION_URL, &show);
        let (play_clicked, follow_clicked) = episode_row(ui, ep, true, followed_id.is_some());
        if play_clicked {
            to_play = Some(ep.clone());
        }
        if follow_clicked {
            to_toggle_follow = Some((ep.clone(), followed_id));
        }
    }

    if let Some(ep) = to_play {
        app.radio_ui.on_demand.start_play(&app.backend, ep);
    }
    if let Some((ep, id)) = to_toggle_follow {
        match id {
            Some(id) => app.radio.alerts.unfollow(&id),
            None => app.radio.alerts.follow(BBC6_STATION_URL, "BBC Radio 6 Music", &ep.to_radio_show()),
        }
    }
}

fn episode_row(ui: &mut Ui, ep: &OnDemandEpisode, show_follow: bool, is_followed: bool) -> (bool, bool) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 64.0), Sense::hover());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, theme::glass(0.05));
    }
    let art = Rect::from_min_size(pos2(rect.left() + 8.0, rect.center().y - 24.0), vec2(48.0, 48.0));
    let thumbs: Vec<crate::model::Thumb> = ep
        .image_url
        .as_ref()
        .map(|u| vec![crate::model::Thumb { url: u.clone(), width: 640, height: 640 }])
        .unwrap_or_default();
    widgets::paint_cover(ui, art, &thumbs, 8.0, 1.0);

    let btn_area = if show_follow { 220.0 } else { 120.0 };
    let tx = art.right() + 12.0;
    let tw = (rect.right() - tx - btn_area).max(80.0);
    let title = if ep.episode_title == ep.show_title {
        ep.show_title.clone()
    } else {
        format!("{} — {}", ep.show_title, ep.episode_title)
    };
    widgets::text_at(ui, pos2(tx, rect.top() + 10.0), &title, theme::semibold(14.0), theme::text(), tw);
    let sub = match &ep.synopsis {
        Some(s) if !s.is_empty() => format!("{} • {s}", ep.date_label),
        _ => ep.date_label.clone(),
    };
    widgets::text_at(ui, pos2(tx, rect.top() + 31.0), &sub, theme::regular(12.0), theme::text_dim(), tw);

    let mut play_clicked = false;
    let mut follow_clicked = false;
    let right_rect = Rect::from_min_max(pos2(rect.right() - btn_area, rect.top()), pos2(rect.right() - 8.0, rect.bottom()));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(right_rect).layout(egui::Layout::right_to_left(egui::Align::Center)));
    if show_follow {
        let fl = if is_followed { crate::tr!("radio-following") } else { crate::tr!("radio-follow") };
        let fi = if is_followed { icon::CHECK } else { icon::PLUS };
        if pill(&mut child, fl, Some(fi), is_followed).clicked() {
            follow_clicked = true;
        }
        child.add_space(6.0);
    }
    if pill(&mut child, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
        play_clicked = true;
    }
    (play_clicked, follow_clicked)
}
