//! Settings' Account card in the glass look, as the mockup's: who plays now (a big head, the
//! name, how), and the Microsoft card beside it with its white Sign in with Microsoft button.
//!
//! Not in the mockup, kept in its patterns: the Microsoft accounts already signed in (in the
//! Microsoft card, with Play as, Refresh and Sign out), the sign-in's code, progress and problems.

use super::*;
use crate::glass_ui::{self as ui, white, Tone};
use horizon_theme::glass::{ink, radius};

impl Launcher {
    pub(super) fn glass_account(&mut self, cx: &mut Context<Self>) -> Div {
        let wide = self.window_width >= crate::glass_home::WIDE;
        let left = if self.accounts.selected().is_none() {
            self.glass_offline_card(cx)
        } else {
            self.glass_who_plays()
        };
        let right = self.glass_microsoft_card(cx);
        if wide {
            div()
                .flex()
                .flex_row()
                .gap(px(8.))
                .child(left.flex_1().min_w(px(280.)).p(px(20.)))
                .child(right.flex_none().w(px(360.)))
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(left.w_full().min_w_0().p(px(20.)))
                .child(right.w_full())
        }
    }

    /// The player now.
    fn glass_who_plays(&self) -> Div {
        let t = self.theme;
        let (uuid, name, status) = match self.accounts.selected() {
            Some(a) => (
                Some(a.uuid.clone()),
                a.name.clone(),
                (Tone::Live, tr("Microsoft account · online servers too")),
            ),
            None => (
                None,
                tr("Sign in with Microsoft").to_string(),
                (Tone::Off, tr(account::NEEDS_OWNER)),
            ),
        };
        let head = div()
            .flex_none()
            .size(px(56.))
            .rounded(px(14.))
            .overflow_hidden()
            .child(
                self.profile_heads
                    .draw(uuid.as_deref(), 56., self.scale, &t),
            );
        let header = div().flex().items_center().gap(px(16.)).child(head).child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .gap(px(10.))
                .child(
                    div()
                        .font_family(horizon_theme::glass::DISPLAY_FONT)
                        .font_weight(FontWeight::SEMIBOLD)
                        // A compact summary: the top bar and the account rows name the
                        // player too, so this is no page headline.
                        .text_size(px(22.))
                        .line_height(px(28.))
                        .text_color(white(ink::FULL))
                        .truncate()
                        .child(name),
                )
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.))
                        .child(ui::dot(status.0).mt(px(7.)))
                        .child(
                            ui::text(14., FontWeight::NORMAL, 0.65)
                                .flex_1()
                                .min_w_0()
                                .line_height(px(21.))
                                .child(status.1),
                        ),
                ),
        );

        div().flex().flex_col().child(header)
    }

    /// The Microsoft card: the accounts signed in here, then adding one (the mockup's card).
    fn glass_microsoft_card(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let has_accounts = !self.accounts.accounts.is_empty();
        let (rows, _) = if has_accounts {
            ui::flat_rows(|| self.microsoft_rows(cx))
        } else {
            (div(), 0)
        };
        let (title, detail, action) = self.sign_in_parts(cx);
        let configured = account::client_id().is_some();
        let idle = self.sign_in_state.is_none()
            || matches!(self.sign_in_state, Some(SignInState::Done(_)));
        let first = !has_accounts && self.sign_in_target.is_none();
        let heading = if first {
            tr("Play online with your Microsoft account").to_string()
        } else {
            title
        };
        let note: AnyElement = if first && configured && self.sign_in_state.is_none() {
            div()
                .child(tr(
                    "Sign in with the account that owns Minecraft: Java Edition. Your name and \
                     skin come along to online servers, like in other launchers.",
                ))
                .into_any_element()
        } else {
            detail.into_any_element()
        };
        // Adding an account is the mockup's white button; signing one in again, the code and
        // the waiting keep their own buttons.
        let button: Option<AnyElement> = if configured && idle && self.sign_in_target.is_none() {
            Some(
                keyboard(
                    div()
                        .id("glass-sign-in")
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(10.))
                        .h(px(48.))
                        .w_full()
                        .mt(px(24.))
                        .rounded(px(radius::ROW))
                        .bg(gpui::white())
                        // On a light plate, Microsoft's white button keeps an edge.
                        .when(ui::light(), |d| d.border_1().border_color(ui::white(0.15)))
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .font_family(horizon_theme::glass::FONT)
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(gpui::rgb(0x100a1f))
                        .child(microsoft::logo(18.))
                        .child(tr("Sign in with Microsoft")),
                    &t,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.start_sign_in();
                    cx.notify();
                }))
                .into_any_element(),
            )
        } else {
            action.map(|a| div().mt(px(20.)).child(a).into_any_element())
        };
        div()
            .flex()
            .flex_col()
            .rounded(px(16.))
            .bg(white(0.045))
            .border_1()
            .border_color(white(ui::edge::REST))
            .p(px(24.))
            .when(has_accounts, |d| {
                d.child(rows.mx(px(-16.)).mt(px(-16.)).mb(px(16.)))
            })
            .child(microsoft::logo(36.))
            .child(
                div()
                    .mt(px(20.))
                    .font_family(horizon_theme::glass::DISPLAY_FONT)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(22.))
                    .line_height(px(27.5))
                    .text_color(white(ink::FULL))
                    .child(heading),
            )
            .child(
                ui::text(14., FontWeight::NORMAL, 0.65)
                    .mt(px(8.))
                    .line_height(px(21.7))
                    .child(note),
            )
            .children(button)
            .when(configured, |d| {
                d.child(
                    ui::text(12., FontWeight::NORMAL, 0.45)
                        .mt(px(12.))
                        .line_height(px(18.))
                        .child(tr(
                            "Microsoft's own page opens in your browser. Horizon never sees your \
                             password.",
                        )),
                )
            })
    }
}

fn bake_cached_pixel_art(
    slot: &'static std::thread::LocalKey<
        std::cell::RefCell<Option<((u64, String, u32, u32, bool), std::sync::Arc<gpui::RenderImage>)>>,
    >,
    rev: u64,
    resources_key: String,
    w: usize,
    h: usize,
    texel: f32,
    scale: f32,
    pixels: &[[u8; 4]],
) -> std::sync::Arc<gpui::RenderImage> {
    let key = (rev, resources_key, texel.to_bits(), scale.to_bits(), true);
    slot.with(|cell| {
        if let Some((cached_key, img)) = cell.borrow().as_ref() {
            if *cached_key == key {
                return img.clone();
            }
        }
        let img = art::bake(pixels, w, h, texel, scale);
        *cell.borrow_mut() = Some((key, img.clone()));
        img
    })
}

std::thread_local! {
    static OFFLINE_HEAD_CACHE: std::cell::RefCell<
        Option<((u64, String, u32, u32, bool), std::sync::Arc<gpui::RenderImage>)>,
    > = const { std::cell::RefCell::new(None) };
    static OFFLINE_FRONT_CACHE: std::cell::RefCell<
        Option<((u64, String, u32, u32, bool), std::sync::Arc<gpui::RenderImage>)>,
    > = const { std::cell::RefCell::new(None) };
    static OFFLINE_BACK_CACHE: std::cell::RefCell<
        Option<((u64, String, u32, u32, bool), std::sync::Arc<gpui::RenderImage>)>,
    > = const { std::cell::RefCell::new(None) };
}

impl Launcher {
    pub(super) fn offline_head_box(&self, size: f32) -> Div {
        let t = self.theme;
        let resources = self.game_resources();
        let assets = horizon_launcher::offline::preview_assets(&resources);
        let base = div()
            .flex_none()
            .size(px(size))
            .overflow_hidden()
            .bg(t.well)
            .flex()
            .items_center()
            .justify_center();
        match assets.face {
            Some(face) => {
                let image = bake_cached_pixel_art(
                    &OFFLINE_HEAD_CACHE,
                    assets.revision,
                    resources.to_string_lossy().into_owned(),
                    8,
                    8,
                    size / 8.,
                    self.scale,
                    &face,
                );
                base.child(gpui::img(image).size(px(size)))
            }
            None => base.child(blocks::icon("user", size * 0.6, t.muted)),
        }
    }

    fn offline_body_box(
        &self,
        pixels: Option<&[[u8; 4]]>,
        back: bool,
        rev: u64,
        resources_key: String,
    ) -> Div {
        let texel = 4.0;
        let (w, h) = (16usize, 32usize);
        let stage = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .w(px(w as f32 * texel))
                    .h(px(h as f32 * texel))
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(pixels.map(|p| {
                        let slot = if back {
                            &OFFLINE_BACK_CACHE
                        } else {
                            &OFFLINE_FRONT_CACHE
                        };
                        let image = bake_cached_pixel_art(
                            slot,
                            rev,
                            resources_key,
                            w,
                            h,
                            texel,
                            self.scale,
                            p,
                        );
                        gpui::img(image)
                            .w(px(w as f32 * texel))
                            .h(px(h as f32 * texel))
                    })),
            )
            .child(ui::text(11., FontWeight::MEDIUM, ink::QUIET).child(if back {
                tr("Back")
            } else {
                tr("Front")
            }));
        stage
    }

    pub(super) fn save_offline_name(&mut self) {
        let raw = self.servers.value(servers_page::Field::OfflineName).to_owned();
        match horizon_launcher::offline::save_name(&raw) {
            Ok(profile) => {
                self.servers
                    .text(servers_page::Field::OfflineName)
                    .set(profile.name);
                horizon_launcher::offline::set_feedback(tr("Saved."), false);
            }
            Err(err) => {
                horizon_launcher::offline::set_feedback(err, true);
            }
        }
    }

    fn choose_offline_skin(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose skin PNG".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { horizon_launcher::offline::set_skin_from_path(&path) })
                .await;
            let _ = this.update(cx, |_this, cx| {
                match result {
                    Ok(_) => horizon_launcher::offline::set_feedback(tr("Skin updated."), false),
                    Err(err) => horizon_launcher::offline::set_feedback(err, true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn choose_offline_cape(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose cape PNG".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { horizon_launcher::offline::set_cape_from_path(&path) })
                .await;
            let _ = this.update(cx, |_this, cx| {
                match result {
                    Ok(_) => horizon_launcher::offline::set_feedback(tr("Cape updated."), false),
                    Err(err) => horizon_launcher::offline::set_feedback(err, true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn glass_offline_card(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let resources = self.game_resources();
        let res_key = resources.to_string_lossy().into_owned();
        let assets = horizon_launcher::offline::preview_assets(&resources);
        let profile = assets.profile.clone();

        let focused = self.servers.has_focus(servers_page::Field::OfflineName);
        if let Some(seed) = horizon_launcher::offline::take_name_seed(focused) {
            self.servers
                .text(servers_page::Field::OfflineName)
                .set(seed);
        }
        let dirty = self
            .servers
            .value(servers_page::Field::OfflineName)
            .trim()
            != profile.name;

        let head = div()
            .flex_none()
            .size(px(56.))
            .rounded(px(14.))
            .overflow_hidden()
            .child(self.offline_head_box(56.));
        let header = div()
            .flex()
            .items_center()
            .gap(px(16.))
            .child(head)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap(px(6.))
                    .child(
                        div()
                            .font_family(horizon_theme::glass::DISPLAY_FONT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(22.))
                            .line_height(px(28.))
                            .text_color(white(ink::FULL))
                            .truncate()
                            .child(profile.name.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(ui::dot(Tone::Live))
                            .child(
                                ui::text(13., FontWeight::NORMAL, 0.65)
                                    .line_height(px(19.))
                                    .child(tr("Offline profile · local & offline servers")),
                            ),
                    ),
            );

        let preview = div()
            .flex_none()
            .flex()
            .items_end()
            .justify_center()
            .gap(px(16.))
            .px(px(18.))
            .py(px(14.))
            .rounded(px(12.))
            .bg(white(0.03))
            .border_1()
            .border_color(white(ui::edge::REST))
            .child(self.offline_body_box(
                assets.front.as_deref(),
                false,
                assets.revision,
                res_key.clone(),
            ))
            .child(self.offline_body_box(
                assets.back.as_deref(),
                true,
                assets.revision,
                res_key,
            ));

        let name_row = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(ui::text(12., FontWeight::MEDIUM, ink::QUIET).child(tr("Player name")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(self.field(servers_page::Field::OfflineName, "Player", 200., cx))
                    .child(
                        ui::button(
                            "offline-name-save".into(),
                            tr("Save").into(),
                            if dirty {
                                Kind::Primary
                            } else {
                                Kind::Secondary
                            },
                            &t,
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.save_offline_name();
                            cx.notify();
                        })),
                    ),
            );

        let skin_row = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(ui::text(12., FontWeight::MEDIUM, ink::QUIET).child(tr("Skin")))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        ui::button(
                            "offline-skin-pick".into(),
                            tr("Choose skin…").into(),
                            Kind::Secondary,
                            &t,
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.choose_offline_skin(cx);
                        })),
                    )
                    .children(profile.has_skin.then(|| {
                        ui::button(
                            "offline-skin-reset".into(),
                            tr("Reset").into(),
                            Kind::Ghost,
                            &t,
                        )
                        .on_click(cx.listener(|_this, _: &ClickEvent, _, cx| {
                            match horizon_launcher::offline::clear_skin() {
                                Ok(_) => horizon_launcher::offline::set_feedback(
                                    tr("Reset to default skin."),
                                    false,
                                ),
                                Err(err) => horizon_launcher::offline::set_feedback(err, true),
                            }
                            cx.notify();
                        }))
                    })),
            );

        let model_btn = |id: &'static str, label: &'static str, slim: bool, active: bool| {
            keyboard(
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(32.))
                    .px(px(14.))
                    .rounded(px(radius::CONTROL - 2.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(white(if active { ink::FULL } else { ink::BODY }))
                    .when(active, |d| d.bg(white(0.14)))
                    .when(!active, |d| d.hover(|s| s.bg(white(0.06))))
                    .child(tr(label)),
                &t,
            )
            .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
                if let Err(err) = horizon_launcher::offline::set_slim(slim) {
                    horizon_launcher::offline::set_feedback(err, true);
                } else {
                    horizon_launcher::offline::set_feedback(
                        if slim {
                            tr("Switched to Slim arms.")
                        } else {
                            tr("Switched to Classic arms.")
                        },
                        false,
                    );
                }
                cx.notify();
            }))
        };
        let model_row = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(ui::text(12., FontWeight::MEDIUM, ink::QUIET).child(tr("Arms")))
            .child(
                div()
                    .flex()
                    .self_start()
                    .p(px(3.))
                    .gap(px(2.))
                    .rounded(px(radius::CONTROL))
                    .bg(white(0.04))
                    .border_1()
                    .border_color(white(ui::edge::REST))
                    .child(model_btn("offline-model-classic", "Classic", false, !profile.slim))
                    .child(model_btn("offline-model-slim", "Slim", true, profile.slim)),
            );

        let cape_row = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(ui::text(12., FontWeight::MEDIUM, ink::QUIET).child(tr("Cape")))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        ui::button(
                            "offline-cape-pick".into(),
                            tr("Choose cape…").into(),
                            Kind::Secondary,
                            &t,
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.choose_offline_cape(cx);
                        })),
                    )
                    .children(profile.has_cape.then(|| {
                        ui::button(
                            "offline-cape-remove".into(),
                            tr("Remove").into(),
                            Kind::Ghost,
                            &t,
                        )
                        .on_click(cx.listener(|_this, _: &ClickEvent, _, cx| {
                            match horizon_launcher::offline::clear_cape() {
                                Ok(_) => horizon_launcher::offline::set_feedback(
                                    tr("Cape removed."),
                                    false,
                                ),
                                Err(err) => horizon_launcher::offline::set_feedback(err, true),
                            }
                            cx.notify();
                        }))
                    })),
            );

        let controls = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(220.))
            .gap(px(14.))
            .child(name_row)
            .child(skin_row)
            .child(model_row)
            .child(cape_row);

        let body_wide = self.window_width >= crate::glass_home::WIDE + 120.;
        let body = if body_wide {
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(20.))
                .mt(px(20.))
                .child(preview)
                .child(controls)
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(16.))
                .mt(px(20.))
                .child(preview.self_start())
                .child(controls)
        };

        let status = horizon_launcher::offline::feedback().map(|(msg, is_error)| {
            div()
                .mt(px(14.))
                .text_size(px(13.))
                .text_color(if is_error {
                    ui::danger()
                } else {
                    white(ink::BODY)
                })
                .child(msg)
        });

        div()
            .flex()
            .flex_col()
            .rounded(px(16.))
            .bg(white(0.045))
            .border_1()
            .border_color(white(ui::edge::REST))
            .p(px(24.))
            .child(header)
            .child(body)
            .children(status)
            .child(
                ui::text(12., FontWeight::NORMAL, 0.45)
                    .mt(px(14.))
                    .line_height(px(18.))
                    .child(tr(
                        "Your name is sent to offline servers. Your custom skin and cape stay \
                         saved across launches and updates.",
                    )),
            )
    }
}