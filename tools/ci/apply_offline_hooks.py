#!/usr/bin/env python3
"""Verify or idempotently re-apply Horizon offline launcher hooks after an upstream merge.

Usage:
    python3 tools/ci/apply_offline_hooks.py --check
    python3 tools/ci/apply_offline_hooks.py --apply
"""

from __future__ import annotations

import argparse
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
