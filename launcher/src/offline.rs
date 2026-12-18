//! Offline play and fork self-update support for Horizon.
//!
//! Keeps game updates (`nightly`) on upstream `horizon-rust/horizon` signed lists while
//! allowing account-free Minecraft downloads/launches and redirecting launcher self-updates
//! to the offline fork (`horizon_addresses::FORK_REPO`).

use crate::{
    account,
    backend::{
        self, compare_launcher_versions, compare_versions, launcher_asset, launcher_version,
        stage_folder, Pinned, Release, Staged,
    },
    dist, mojang, sources,
};
use std::{
    fs,
    io::Read,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const FORK_STAGE_MARKER: &str = "FORK_RELEASE";

/// Treats missing/unverified Microsoft ownership as permitted for UI play/prepare gates.
pub fn effective_owner(owner: Option<bool>) -> Option<bool> {
    match owner {
        Some(true) => Some(true),
        _ => Some(true),
    }
}

/// Never auto-pops the Microsoft ownership gate on startup or blocks Play on missing owner.
pub fn show_owner_gate(_owner: Option<bool>) -> bool {
    false
}

/// Fallback session when no owning Microsoft account is signed in: launches `horizon-client`
/// without `--session-file` so it runs cleanly in offline mode.
pub fn offline_game_session() -> account::GameSession {
    account::GameSession {
        file: None,
        offline: None,
        env: Vec::new(),
    }
}

/// Generates a vanilla v3 offline UUID string for `username` (`OfflinePlayer:<username>`).
pub fn offline_uuid_string(username: &str) -> String {
    let raw = horizon_platform::protocol::crypto::offline_uuid(username);
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        (raw >> 96) as u32,
        ((raw >> 80) & 0xffff) as u16,
        ((raw >> 64) & 0xffff) as u16,
        ((raw >> 48) & 0xffff) as u16,
        raw & 0xffff_ffff_ffff
    )
}

/// Fallback Java Edition player profile when no owning Microsoft account is available.
pub fn offline_java_player(accounts: &account::Accounts) -> crate::java_launch::Player {
    let name = accounts
        .selected()
        .map(|a| a.name.clone())
        .unwrap_or_else(|| "Player".to_owned());
    let uuid = offline_uuid_string(&name);
    crate::java_launch::Player {
        name,
        uuid,
        token: "0".to_owned(),
        xuid: String::new(),
    }
}

/// Rewrites Mojang CDN URLs to BMCLAPI as a fallback mirror.
pub fn mirror_url(url: &str) -> String {
    let mirror = horizon_addresses::BMCLAPI_MIRROR_BASE;
    if let Some(idx) = url.find("/v1/objects/") {
        let after = &url[idx + 12..];
        if after.len() >= 40 {
            let hash = &after[..40];
            if hash.chars().all(|c| c.is_ascii_hexdigit()) {
                return format!("{mirror}/v1/objects/{hash}");
            }
        }
    }
    let mut rewritten = url.to_owned();
    for (from, to) in horizon_addresses::BMCLAPI_REWRITES {
        rewritten = rewritten.replace(from, to);
    }
    rewritten
}

/// Downloads Minecraft files without requiring Microsoft account ownership.
/// Tries Mojang's public CDN first, then falls back to BMCLAPI mirror if unreachable.
pub fn download_minecraft(
    pins: &sources::Pins,
    dir: &Path,
    fetch: sources::Fetch,
    cancel: &AtomicBool,
    log: &dyn Fn(String),
) -> Result<(), String> {
    let v = &pins.version;
    let os = match sources::Os::current() {
        sources::Os::Linux => "linux",
        sources::Os::MacOs => "osx",
        sources::Os::Windows => "windows",
    };
    log(format!("Downloading Minecraft {v} (offline mode)"));
    let download_http = mojang::download_http;
    match download_http(pins, dir, os, mojang::JOBS, fetch, cancel, log) {
        Ok(()) => Ok(()),
        Err(primary_err) => {
            if cancel.load(Ordering::Relaxed) {
                return Err(primary_err);
            }
            log(format!(
                "Direct download failed ({primary_err}); trying BMCLAPI mirror…"
            ));
            let mirror_fetch = |url: &str| -> Result<Vec<u8>, String> {
                let rewritten = mirror_url(url);
                let mut body = Vec::new();
                backend::get(&rewritten)?
                    .into_reader()
                    .read_to_end(&mut body)
                    .map_err(|e| e.to_string())?;
                Ok(body)
            };
            mojang::download(pins, dir, os, 8, &mirror_fetch, cancel, log).map_err(|mirror_err| {
                format!("Offline download failed (Mojang: {primary_err}; mirror: {mirror_err})")
            })
        }
    }
}

/// Fetches launcher releases from the offline fork (`horizon_addresses::FORK_REPO`).
/// Returns an empty list on error rather than falling back to upstream's non-offline launcher.
pub fn launcher_releases() -> Vec<Release> {
    let Some(response) = dist::open(horizon_addresses::FORK_RELEASES_API)
        .ok()
        .flatten()
    else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_reader::<_, serde_json::Value>(response.into_reader()) else {
        return Vec::new();
    };
    parse_github_launcher_releases(&json, launcher_asset())
}

/// Parses GitHub Releases API JSON into sorted launcher `Release` entries.
pub(crate) fn parse_github_launcher_releases(
    json: &serde_json::Value,
    asset_name: Option<&str>,
) -> Vec<Release> {
    let mut out: Vec<Release> = json
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false))
        .filter_map(|r| {
            let tag = r["tag_name"].as_str()?.to_owned();
            launcher_version(&tag)?;
            let published = r["published_at"].as_str().unwrap_or_default();
            let date = published.get(..10).unwrap_or_default().to_owned();
            let time = published.get(11..16).unwrap_or_default().to_owned();
            let asset = asset_name.and_then(|wanted| {
                r["assets"].as_array()?.iter().find_map(|a| {
                    let name = a["name"].as_str()?;
                    if name != wanted {
                        return None;
                    }
                    let url = a["browser_download_url"].as_str()?.to_owned();
                    let size = a["size"].as_u64().unwrap_or(0);
                    Some((url, size))
                })
            });
            Some(Release {
                tag,
                name: r["name"].as_str().unwrap_or_default().to_owned(),
                body: r["body"].as_str().unwrap_or_default().to_owned(),
                date,
                time,
                asset,
                prerelease: r["prerelease"].as_bool().unwrap_or(false),
                nightly: None,
                minecraft: None,
            })
        })
        .collect();
    out.sort_by(|a, b| compare_versions(&b.tag, &a.tag));
    out
}

/// Whether `release` points to the fork's GitHub download origin.
pub(crate) fn is_fork_release(release: &Release) -> bool {
    release
        .asset
        .as_ref()
        .is_some_and(|(url, _)| url.starts_with(horizon_addresses::FORK_GITHUB_PREFIX))
}

/// Resolves a fork launcher release's `SHA256SUMS` over HTTPS and returns its `Pinned` download.
pub(crate) fn fork_launcher_pinned(
    tag: &str,
    own: &str,
    asset: &str,
) -> Result<(Pinned, Vec<u8>), String> {
    if launcher_version(tag).is_none() || compare_launcher_versions(tag, own).is_le() {
        return Err(format!("{tag} is not a newer launcher update."));
    }
    let bases = vec![horizon_addresses::FORK_RELEASE_DOWNLOAD.to_owned()];
    let sums_bytes = dist::small_from(
        &bases,
        tag,
        horizon_release_sign::SUMS,
        dist::MAX_SUMS,
        |bytes| {
            let text = std::str::from_utf8(bytes)
                .map_err(|_| format!("{} is not UTF-8", horizon_release_sign::SUMS))?;
            let entries = horizon_release_sign::parse_sums(text)?;
            if entries.iter().any(|(name, _)| name == asset) {
                Ok(())
            } else {
                Err(format!("{asset} is missing from {tag} SHA256SUMS."))
            }
        },
    )?
    .ok_or_else(|| {
        format!(
            "{tag} has no {} on {}.",
            horizon_release_sign::SUMS,
            horizon_addresses::FORK_REPO
        )
    })?;

    let text = String::from_utf8_lossy(&sums_bytes);
    let sha256 = horizon_release_sign::parse_sums(&text)?
        .into_iter()
        .find(|(name, _)| name == asset)
        .map(|(_, hex)| hex)
        .ok_or_else(|| format!("{asset} is missing from {tag} SHA256SUMS."))?;

    Ok((
        Pinned {
            bases,
            tag: tag.to_owned(),
            name: asset.to_owned(),
            sha256,
            size: None,
        },
        sums_bytes,
    ))
}

/// Marks a stage folder as originating from the fork's GitHub release.
pub(crate) fn mark_fork_stage(stage: &Path) -> Result<(), String> {
    fs::write(stage.join(FORK_STAGE_MARKER), b"1").map_err(|e| e.to_string())
}

/// Whether `staged` was staged from the fork's GitHub release.
pub(crate) fn has_fork_stage(work: &Path, staged: &Staged) -> bool {
    stage_folder(work, &staged.payload).is_some_and(|stage| stage.join(FORK_STAGE_MARKER).is_file())
}

/// Verifies a staged fork update against its staged `SHA256SUMS` without needing `dl.playhorizon.dev`.
pub(crate) fn offered_fork_stage(
    work: &Path,
    staged: &Staged,
    own: &str,
) -> Result<Staged, String> {
    let stage = stage_folder(work, &staged.payload).ok_or_else(|| {
        format!(
            "{} is not a launcher update this launcher downloaded.",
            staged.payload.display()
        )
    })?;
    if !stage.join(FORK_STAGE_MARKER).is_file() {
        return Err("Not a fork launcher stage.".to_owned());
    }
    if launcher_version(&staged.tag).is_none()
        || compare_launcher_versions(&staged.tag, own).is_le()
    {
        return Err(format!("{} is not a newer launcher update.", staged.tag));
    }
    let asset = launcher_asset().unwrap_or_default();
    let sums = fs::read(stage.join(horizon_release_sign::SUMS)).map_err(|e| e.to_string())?;
    let text = std::str::from_utf8(&sums)
        .map_err(|_| format!("{} is not UTF-8", horizon_release_sign::SUMS))?;
    let sha256 = horizon_release_sign::parse_sums(text)?
        .into_iter()
        .find(|(name, _)| name == asset)
        .map(|(_, hex)| hex)
        .ok_or_else(|| format!("{asset} is missing from staged SHA256SUMS."))?;
    Ok(Staged {
        sha256,
        ..staged.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_uuid_matches_vanilla_v3_format() {
        assert_eq!(
            offline_uuid_string("Notch"),
            "b50ad385-829d-3141-a216-7e7d7539ba7f"
        );
    }

    #[test]
    fn mirror_url_rewrites_mojang_endpoints() {
        assert_eq!(
            mirror_url("https://piston-data.mojang.com/v1/objects/0123456789abcdef0123456789abcdef01234567/client.jar"),
            "https://bmclapi.bangbang93.com/v1/objects/0123456789abcdef0123456789abcdef01234567"
        );
        assert_eq!(
            mirror_url("https://resources.download.minecraft.net/ab/abcdef"),
            "https://bmclapi.bangbang93.com/assets/ab/abcdef"
        );
    }

    #[test]
    fn parse_github_launcher_releases_filters_and_sorts_newest_first() {
        let json = serde_json::json!([
            {
                "tag_name": "launcher@0.2.110",
                "name": "Horizon launcher 0.2.110",
                "published_at": "2026-12-14T20:51:36Z",
                "draft": false,
                "prerelease": false,
                "assets": [{
                    "name": "horizon-launcher-macos-x64.zip",
                    "browser_download_url": "https://github.com/xrettle/horizon/releases/download/launcher@0.2.110/horizon-launcher-macos-x64.zip",
                    "size": 100
                }]
            },
            {
                "tag_name": "launcher@0.2.111",
                "name": "Horizon launcher 0.2.111",
                "published_at": "2026-12-18T05:00:00Z",
                "draft": false,
                "prerelease": false,
                "assets": [{
                    "name": "horizon-launcher-macos-x64.zip",
                    "browser_download_url": "https://github.com/xrettle/horizon/releases/download/launcher@0.2.111/horizon-launcher-macos-x64.zip",
                    "size": 200
                }]
            },
            {
                "tag_name": "nightly",
                "name": "Nightly",
                "draft": false,
                "assets": []
            }
        ]);
        let parsed = parse_github_launcher_releases(&json, Some("horizon-launcher-macos-x64.zip"));
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].tag, "launcher@0.2.111");
        assert_eq!(parsed[1].tag, "launcher@0.2.110");
        assert!(is_fork_release(&parsed[0]));
    }
}
