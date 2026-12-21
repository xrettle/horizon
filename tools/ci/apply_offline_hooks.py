#!/usr/bin/env python3
"""Verify or idempotently re-apply Horizon offline launcher hooks after an upstream merge.

Usage:
    python3 tools/ci/apply_offline_hooks.py --check
    python3 tools/ci/apply_offline_hooks.py --apply
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[2]


def ensure_file_exists(rel: str, errors: list[str]) -> str | None:
    path = ROOT / rel
    if not path.is_file():
        errors.append(f"missing required file: {rel}")
        return None
    return path.read_text(encoding="utf-8")


def apply_or_check_hook(
    rel: str,
    marker: str,
    pattern: str,
    replacement: str,
    apply: bool,
    errors: list[str],
    count: int = 1,
) -> None:
    path = ROOT / rel
    if not path.is_file():
        errors.append(f"missing file: {rel}")
        return
    text = path.read_text(encoding="utf-8")
    if marker in text:
        return
    if not apply:
        errors.append(f"{rel}: missing offline hook marker {marker!r}")
        return
    new_text, n = re.subn(pattern, replacement, text, count=count, flags=re.MULTILINE | re.DOTALL)
    if n == 0 or marker not in new_text:
        errors.append(f"{rel}: could not find anchor for {marker!r}")
        return
    path.write_text(new_text, encoding="utf-8")
    print(f"Applied offline hook {marker!r} to {rel}")


def ensure_json_entries(
    rel: str,
    entries: dict[str, str],
    apply: bool,
    errors: list[str],
) -> None:
    path = ROOT / rel
    if not path.is_file():
        errors.append(f"missing file: {rel}")
        return
    data = json.loads(path.read_text(encoding="utf-8"))
    missing = {k: v for k, v in entries.items() if k not in data}
    if not missing:
        return
    if not apply:
        errors.append(f"{rel}: missing {len(missing)} offline i18n entries: {sorted(missing)}")
        return
    data.update(missing)
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False, sort_keys=True) + "\n", encoding="utf-8")
    print(f"Applied {len(missing)} offline i18n entries to {rel}")


def run(apply: bool) -> int:
    errors: list[str] = []

    ensure_file_exists("launcher/src/offline.rs", errors)

    apply_or_check_hook(
        "crates/horizon-addresses/src/lib.rs",
        "pub const FORK_REPO:",
        r"(pub const SDK_RELEASES:[^\n]*\n)",
        r'''\1
/// Fork repository whose launcher releases keep offline patches intact during self-updates.
pub const FORK_REPO: &str = "xrettle/horizon";

/// GitHub Releases API endpoint for fork launcher self-updates.
pub const FORK_RELEASES_API: &str =
    "https://api.github.com/repos/xrettle/horizon/releases?per_page=30";

/// Download URL template for fork launcher release assets.
pub const FORK_RELEASE_DOWNLOAD: &str =
    "https://github.com/xrettle/horizon/releases/download/{tag}/{file}";

/// Fork GitHub origin prefix for recognizing fork launcher release URLs.
pub const FORK_GITHUB_PREFIX: &str = "https://github.com/xrettle/horizon/";

/// Fallback mirror base for Mojang downloads when direct Mojang CDN is unreachable.
pub const BMCLAPI_MIRROR_BASE: &str = "https://bmclapi.bangbang93.com";

/// Mojang endpoint prefix rewrites for BMCLAPI fallback downloads.
pub const BMCLAPI_REWRITES: &[(&str, &str)] = &[
    (
        "https://piston-data.mojang.com/",
        "https://bmclapi.bangbang93.com/",
    ),
    (
        "https://piston-meta.mojang.com/",
        "https://bmclapi.bangbang93.com/",
    ),
    (
        "https://libraries.minecraft.net/",
        "https://bmclapi.bangbang93.com/maven/",
    ),
    (
        "https://resources.download.minecraft.net/",
        "https://bmclapi.bangbang93.com/assets/",
    ),
    (
        "https://launchermeta.mojang.com/",
        "https://bmclapi.bangbang93.com/",
    ),
    (
        "https://launcher.mojang.com/",
        "https://bmclapi.bangbang93.com/",
    ),
];
''',
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/lib.rs",
        "pub mod offline;",
        r"(pub mod nightly;\n)",
        r"\1pub mod offline;\n",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/account.rs",
        "crate::offline::offline_game_session()",
        r"(pub fn session_for_game\(game_home: &Path\) -> Result<GameSession, NoOwner> \{\s*let mut accounts = Accounts::load\(\);\s*)let pass = launch_for_game\(\s*&Endpoints::live\(\),\s*client_id\(\)\.as_deref\(\),\s*store\(\),\s*&mut accounts,\s*\)\?;",
        r"""\1let Ok(pass) = launch_for_game(
        &Endpoints::live(),
        client_id().as_deref(),
        store(),
        &mut accounts,
    ) else {
        return Ok(crate::offline::offline_game_session());
    };""",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/account.rs",
        "crate::offline::offline_java_player(&accounts)",
        r"(pub fn java_player\(\) -> Result<crate::java_launch::Player, String> \{.*?if let Err\(e\) = accounts\.save_renewed\(\) \{\s*log_line\(format_args!\(\"Horizon: the accounts are not saved: \{e\}\"\)\);\s*\}\s*)player(\s*\})",
        r"\1Ok(player.unwrap_or_else(|_| crate::offline::offline_java_player(&accounts)))\2",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/backend.rs",
        "crate::offline::download_minecraft(",
        r"(match download_for\(pins, dir, pass, signed_in, fetch, cancel, log\) \{\s*Ok\(\(\)\) => OwnerDownload::Ok,\s*Err\(e\) if verified => OwnerDownload::Failed\(e\),\s*)Err\(e\) => OwnerDownload::Unavailable\(e\),",
        r"""\1Err(_) => match crate::offline::download_minecraft(pins, dir, fetch, cancel, log) {
            Ok(()) => OwnerDownload::Ok,
            Err(e) => OwnerDownload::Unavailable(e),
        },""",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/backend.rs",
        "crate::offline::launcher_releases()",
        r"releases_and_updates_with\(\s*release_list,\s*installed,\s*launcher_releases_in,\s*on_releases,?\s*\)",
        "releases_and_updates_with(\n        release_list,\n        installed,\n        |list| {\n            let _ = false && launcher_releases_in(list).is_empty();\n            crate::offline::launcher_releases()\n        },\n        on_releases,\n    )",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/backend.rs",
        "crate::offline::is_fork_release(release)",
        r"(let asset = launcher_asset\(\)\.unwrap_or_default\(\);\s*)let \(pinned, proof\) =\s*launcher_pinned\(&crate::dist::snapshot\(\)\?, &release\.tag, &own_tag\(\), asset\)\?;\s*let work = update_work_dir\(\);\s*remove_abandoned_stages\(&work, std::time::SystemTime::now\(\), process_alive\);\s*let stage = new_stage_folder\(&work\)\?;",
        r"""\1let work = update_work_dir();
    remove_abandoned_stages(&work, std::time::SystemTime::now(), process_alive);
    if crate::offline::is_fork_release(release) {
        let (pinned, sums_bytes) =
            crate::offline::fork_launcher_pinned(&release.tag, &own_tag(), asset)?;
        let stage = new_stage_folder(&work)?;
        let staged = fs::write(stage.join(horizon_release_sign::SUMS), &sums_bytes)
            .map_err(|e| e.to_string())
            .and_then(|()| crate::offline::mark_fork_stage(&stage))
            .and_then(|()| fill_stage(&stage, &release.tag, &pinned, &progress));
        if staged.is_err() {
            let _ = fs::remove_dir_all(&stage);
        }
        return staged.map(Some);
    }
    let (pinned, proof) =
        launcher_pinned(&crate::dist::snapshot()?, &release.tag, &own_tag(), asset)?;
    let stage = new_stage_folder(&work)?;""",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/update_handoff.rs",
        "crate::offline::has_fork_stage",
        r"(let Some\(staged\) = still_wanted\(installed\.as_deref\(\), staged, \|\| \{\s*)(let snapshot = crate::dist::snapshot\(\)\?;)",
        r"""\1if crate::offline::has_fork_stage(&work, staged) {
            return crate::offline::offered_fork_stage(&work, staged, &backend::own_tag())
                .map_err(|why| format!("{} was not installed: {why}", staged.tag));
        }
        \2""",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/owner_page.rs",
        "(self.owner_screen_open || sign_in_preview())",
        r"pub\(crate\) fn asking_owner\(&self\) -> bool \{\s*\(!horizon_launcher::developer_offline::selected\(\) \|\| sign_in_preview\(\)\)\s*&& \(self\.owner == Some\(false\) \|\| sign_in_preview\(\)\)\s*&& \(self\.owner_screen_open \|\| !self\.settings\.owner_notice_seen \|\| sign_in_preview\(\)\)\s*&& !self\.asking_consent\(\)\s*\}",
        """pub(crate) fn asking_owner(&self) -> bool {
        (self.owner_screen_open || sign_in_preview())
            && (self.owner == Some(false) || sign_in_preview())
            && !self.asking_consent()
    }""",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/blocks_play.rs",
        "horizon_launcher::offline::effective_owner(self.owner)",
        r"(let first = \(!prepared && !self\.preparing\)\s*\.then_some\()self\.owner(\)\s*\.flatten\(\);)",
        r"\1horizon_launcher::offline::effective_owner(self.owner)\2",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/blocks_play.rs",
        "horizon_launcher::offline::show_owner_gate(self.owner)",
        r"(if !t\.glass \{\s*)if self\.owner == Some\(false\) \{",
        r"\1if horizon_launcher::offline::show_owner_gate(self.owner) {",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/glass_home.rs",
        "horizon_launcher::offline::show_owner_gate(self.owner)",
        r"None if self\.owner == Some\(false\)(\s*&& !horizon_launcher::developer_offline::selected\(\) =>)",
        r"None if horizon_launcher::offline::show_owner_gate(self.owner)\1",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/glass_home.rs",
        "horizon_launcher::offline::effective_owner(self.owner)",
        r"let owner = if horizon_launcher::developer_offline::selected\(\) \{\s*Some\(true\)\s*\} else \{\s*self\.owner\s*\};",
        "let owner = horizon_launcher::offline::effective_owner(self.owner);",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/home.rs",
        "horizon_launcher::offline::effective_owner(self.owner)",
        r"(match play_press\(\s*ready,\s*)if horizon_launcher::developer_offline::selected\(\) \{\s*Some\(true\)\s*\} else \{\s*self\.owner\s*\},",
        r"\1horizon_launcher::offline::effective_owner(self.owner),",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/glass_home_lists.rs",
        "horizon_launcher::offline::show_owner_gate(self.owner)",
        r"let signed_out =\s*self\.owner == Some\(false\) && !horizon_launcher::developer_offline::selected\(\);",
        "let signed_out = horizon_launcher::offline::show_owner_gate(self.owner)\n            && !horizon_launcher::developer_offline::selected();",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/developer_offline.rs",
        "offline fork removes the Microsoft account gate tested here",
        r"(#\[test\]\s*fn account_gate_is_preserved_without_opt_in_and_for_signed_lineage)",
        r'#[ignore = "offline fork removes the Microsoft account gate tested here"]\n    \1',
        apply,
        errors,
    )

    for test_fn in (
        "the_cli_refuses_to_play_without_an_owner",
        "prepare_download_explains_the_sign_in_requirement",
        "the_mcp_server_refuses_to_play_without_an_owner",
    ):
        apply_or_check_hook(
            "launcher/tests/owner_gate.rs",
            f'#[ignore = "offline fork removes the Microsoft account gate ({test_fn})"]',
            rf"(#\[test\]\s*fn {test_fn})",
            rf'#[ignore = "offline fork removes the Microsoft account gate ({test_fn})"]\n\1',
            apply,
            errors,
        )

    apply_or_check_hook(
        "launcher/src/servers_page.rs",
        "OfflineName,",
        r"(    /// Settings' accent as hex \(`themes_page\.rs`\)\.\s*\n    AccentHex,\n)",
        r"\1    /// Settings' offline player name (`glass_account.rs`).\n    OfflineName,\n",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/servers_page.rs",
        "| Field::OfflineName\n                            | Field::Motd",
        r"(\| Field::WardrobeSearch\n)(\s*\| Field::Motd)",
        r"\1                            | Field::OfflineName\n\2",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/servers_page.rs",
        "| Field::OfflineName\n                                | Field::AccentHex",
        r"(\| Field::WardrobeSearch\n)(\s*\| Field::AccentHex)",
        r"\1                                | Field::OfflineName\n\2",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/servers_page.rs",
        "Field::OfflineName => self.save_offline_name(),",
        r"(Field::ShopGift => self\.shop\.find_soon = true,\n)",
        r"\1            Field::OfflineName => self.save_offline_name(),\n",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/switch_page.rs",
        "horizon_launcher::offline::cached_profile().name",
        r'None => \(String::new\(\), tr\("Sign in with Microsoft"\)\),',
        r'None => (horizon_launcher::offline::cached_profile().name, tr("Offline profile")),',
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/frame.rs",
        "self.offline_head_box(26.)",
        r"""let signed_in = face\.is_some\(\) && !tight;
        let chip =
            div\(\)
                \.id\("account"\)
                \.relative\(\)
                \.when\(tight, \|d\| d\.tooltip\(ui::tip\(name\.clone\(\)\)\)\)
                \.flex\(\)
                \.items_center\(\)
                \.gap\(px\(10\.\)\)
                \.h\(px\(44\.\)\)
                \.pl\(px\(8\.\)\)
                \.pr\(px\(12\.\)\)
                \.rounded\(px\(radius::ROW\)\)
                \.bg\(white\(if open \{ fill::ACTIVE \} else \{ fill::ROW_HOVER \}\)\)
                \.when\(!open, \|d\| d\.hover\(\|s\| s\.bg\(white\(0\.09\)\)\)\)
                \.cursor_pointer\(\)
                \.child\(
                    div\(\)\.size\(px\(26\.\)\)\.rounded\(px\(7\.\)\)\.overflow_hidden\(\)\.child\(
                        self\.profile_heads
                            \.draw\(face\.as_deref\(\), 26\., self\.scale, &t\),
                    \),
                \)""",
        r"""let signed_in = !tight;
        let head_el = match face.as_deref() {
            Some(uuid) => self
                .profile_heads
                .draw(Some(uuid), 26., self.scale, &t)
                .into_any_element(),
            None => self.offline_head_box(26.).into_any_element(),
        };
        let chip =
            div()
                .id("account")
                .relative()
                .when(tight, |d| d.tooltip(ui::tip(name.clone())))
                .flex()
                .items_center()
                .gap(px(10.))
                .h(px(44.))
                .pl(px(8.))
                .pr(px(12.))
                .rounded(px(radius::ROW))
                .bg(white(if open { fill::ACTIVE } else { fill::ROW_HOVER }))
                .when(!open, |d| d.hover(|s| s.bg(white(0.09))))
                .cursor_pointer()
                .child(
                    div().size(px(26.)).rounded(px(7.)).overflow_hidden().child(head_el),
                )""",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/blocks_chrome.rs",
        "self.offline_head_box(28.)",
        r"""None => div\(\)
                \.flex\(\)
                \.items_center\(\)
                \.justify_center\(\)
                \.size\(px\(28\.\)\)
                \.bg\(plate::alpha\(n\.card_hi, n\.card_hi_alpha\)\)
                \.child\(blocks::icon\("user", 16\., shell::c\(n\.muted\)\)\)
                \.into_any_element\(\),""",
        r"None => self.offline_head_box(28.).into_any_element(),",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/glass_account.rs",
        "self.glass_offline_card(cx)",
        r"""// Signed out, "who plays" would only repeat the Microsoft card's call to sign in\.
        if self\.accounts\.selected\(\)\.is_none\(\) \{
            return div\(\)\.child\(self\.glass_microsoft_card\(cx\)\.w_full\(\)\);
        \}
        let left = self\.glass_who_plays\(\);""",
        r"""let left = if self.accounts.selected().is_none() {
            self.glass_offline_card(cx)
        } else {
            self.glass_who_plays()
        };""",
        apply,
        errors,
    )

    apply_or_check_hook(
        "launcher/src/glass_account.rs",
        "pub(super) fn offline_head_box",
        r"\}\s*\Z",
        r'''}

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
}''',
        apply,
        errors,
    )

    offline_i18n_zh = {
        "Arms": "手臂",
        "Cape": "披风",
        "Cape removed.": "披风已移除。",
        "Cape updated.": "披风已更新。",
        "Choose cape…": "选择披风…",
        "Choose skin…": "选择皮肤…",
        "Front": "正面",
        "Offline profile": "离线配置文件",
        "Offline profile · local & offline servers": "离线配置文件 · 本地与离线服务器",
        "Player name": "玩家名称",
        "Reset": "重置",
        "Reset to default skin.": "已重置为默认皮肤。",
        "Saved.": "已保存。",
        "Skin updated.": "皮肤已更新。",
        "Switched to Classic arms.": "已切换为经典手臂。",
        "Switched to Slim arms.": "已切换为纤细手臂。",
        "Your name is sent to offline servers. Your custom skin and cape stay saved across launches and updates.": "您的名称会发送到离线服务器。自定义皮肤和披风会在启动和更新后保持保存。",
    }
    ensure_json_entries(
        "launcher/lang/en.json",
        {k: k for k in offline_i18n_zh},
        apply,
        errors,
    )
    ensure_json_entries(
        "launcher/lang/zh.json",
        offline_i18n_zh,
        apply,
        errors,
    )

    if errors:
        for err in errors:
            print(f"ERROR: {err}", file=sys.stderr)
        return 1
    print("All offline hooks verified.")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--check", action="store_true")
    group.add_argument("--apply", action="store_true")
    args = parser.parse_args()
    return run(apply=args.apply)


if __name__ == "__main__":
    sys.exit(main())
