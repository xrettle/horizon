//! Offline play, customizable offline profile (name, skin, arm model, cape), and fork
//! self-update support for Horizon.
//!
//! Keeps game updates (`nightly`) on upstream `horizon-rust/horizon` signed lists while
//! allowing account-free Minecraft downloads/launches, passing `HORIZON_PLAYER_NAME`,
//! `HORIZON_OFFLINE_SKIN`, `HORIZON_OFFLINE_SKIN_MODEL`, and `HORIZON_OFFLINE_CAPE` to
//! `horizon-client` (which already reads them in singleplayer and offline servers), and
//! redirecting launcher self-updates to the offline fork (`horizon_addresses::FORK_REPO`).

use crate::{
    account,
    backend::{
        self, compare_launcher_versions, compare_versions, launcher_asset, launcher_version,
        stage_folder, Pinned, Release, Staged,
    },
    dist, heads, mojang, sources,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex, OnceLock,
    },
};

const FORK_STAGE_MARKER: &str = "FORK_RELEASE";
const PROFILE_FILE: &str = "offline-profile.json";
const SKIN_FILE: &str = "offline-skin.png";
const CAPE_FILE: &str = "offline-cape.png";
const MAX_TEXTURE_BYTES: u64 = 4 * 1024 * 1024;
const DEFAULT_PLAYER_NAME: &str = "Player";

/// Saved offline player identity in `backend::data_dir()/offline-profile.json`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct OfflineProfile {
    pub name: String,
    #[serde(default)]
    pub slim: bool,
    #[serde(default)]
    pub has_skin: bool,
    #[serde(default)]
    pub has_cape: bool,
}

impl Default for OfflineProfile {
    fn default() -> Self {
        Self {
            name: DEFAULT_PLAYER_NAME.to_owned(),
            slim: false,
            has_skin: false,
            has_cape: false,
        }
    }
}

/// Decoded RGBA assets cached in memory until [`profile_revision`] changes.
#[derive(Clone, Debug)]
pub struct PreviewAssets {
    pub revision: u64,
    pub profile: OfflineProfile,
    pub uuid: String,
    pub face: Option<Vec<[u8; 4]>>,
    pub front: Option<Vec<[u8; 4]>>,
    pub back: Option<Vec<[u8; 4]>>,
}

struct CachedState {
    revision: u64,
    profile: Option<OfflineProfile>,
    seeded_revision: u64,
    assets: Option<(PathBuf, PreviewAssets)>,
    feedback: Option<(String, bool)>,
}

static REVISION: AtomicU64 = AtomicU64::new(1);
static CACHE: OnceLock<Mutex<CachedState>> = OnceLock::new();

fn cache() -> &'static Mutex<CachedState> {
    CACHE.get_or_init(|| {
        Mutex::new(CachedState {
            revision: 0,
            profile: None,
            seeded_revision: 0,
            assets: None,
            feedback: None,
        })
    })
}

fn bump_revision() {
    REVISION.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut guard) = cache().lock() {
        guard.profile = None;
        guard.assets = None;
    }
}

/// Fast cached read of the active offline profile (avoids disk I/O during UI frames).
pub fn cached_profile() -> OfflineProfile {
    let rev = profile_revision();
    if let Ok(guard) = cache().lock() {
        if guard.revision == rev {
            if let Some(p) = &guard.profile {
                return p.clone();
            }
        }
    }
    let profile = load_profile();
    if let Ok(mut guard) = cache().lock() {
        if guard.revision != rev {
            guard.assets = None;
            guard.revision = rev;
        }
        guard.profile = Some(profile.clone());
    }
    profile
}

/// Returns `Some(name)` when the username text field should be seeded/synced from disk
/// (on first render or right after a save/revision bump), preserving unsaved user edits.
pub fn take_name_seed(focused: bool) -> Option<String> {
    let rev = profile_revision();
    let needs_seed = cache()
        .lock()
        .ok()
        .is_some_and(|guard| guard.seeded_revision != rev);
    if !needs_seed || focused {
        return None;
    }
    let name = cached_profile().name;
    if let Ok(mut guard) = cache().lock() {
        guard.seeded_revision = rev;
    }
    Some(name)
}

/// Current revision counter for offline profile assets (increments on every save/change).
pub fn profile_revision() -> u64 {
    REVISION.load(Ordering::Relaxed)
}

/// Stores a short inline status message for the offline profile card (`is_error = true` for red).
pub fn set_feedback(message: impl Into<String>, is_error: bool) {
    if let Ok(mut guard) = cache().lock() {
        guard.feedback = Some((message.into(), is_error));
    }
}

/// Clears the inline status message.
pub fn clear_feedback() {
    if let Ok(mut guard) = cache().lock() {
        guard.feedback = None;
    }
}

/// Returns the current inline status message `(message, is_error)` if any.
pub fn feedback() -> Option<(String, bool)> {
    cache().lock().ok().and_then(|guard| guard.feedback.clone())
}

fn profile_path_in(data_dir: &Path) -> PathBuf {
    data_dir.join(PROFILE_FILE)
}

fn skin_path_in(data_dir: &Path) -> PathBuf {
    data_dir.join(SKIN_FILE)
}

fn cape_path_in(data_dir: &Path) -> PathBuf {
    data_dir.join(CAPE_FILE)
}

/// Validates a Minecraft player name for offline servers (`1..=16`, ASCII letters/digits/`_`).
pub fn validate_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a player name (1–16 characters).".to_owned());
    }
    if trimmed.len() > 16 {
        return Err("Player names can be at most 16 characters.".to_owned());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err("Use only letters, numbers, and underscores (_).".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    if let Err(err) = fs::rename(&tmp, path) {
        // Windows rename can fail when destination exists.
        if path.exists() {
            let _ = fs::remove_file(path);
            fs::rename(&tmp, path).map_err(|e| {
                let _ = fs::remove_file(&tmp);
                format!("{}: {e} (original: {err})", path.display())
            })?;
        } else {
            let _ = fs::remove_file(&tmp);
            return Err(format!("{}: {err}", path.display()));
        }
    }
    Ok(())
}

fn fallback_player_name(game_home: &Path) -> Option<String> {
    let text = fs::read_to_string(game_home.join("horizon-player.txt")).ok()?;
    text.lines()
        .find_map(|line| line.trim_end_matches('\r').strip_prefix("name:"))
        .and_then(|name| validate_name(name).ok())
}

/// Loads the offline profile from `data_dir`, falling back to `game_home/horizon-player.txt`
/// when no saved profile exists yet.
pub fn load_profile_in(data_dir: &Path, game_home: &Path) -> OfflineProfile {
    let path = profile_path_in(data_dir);
    let mut profile = fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<OfflineProfile>(&text).ok())
        .unwrap_or_else(|| OfflineProfile {
            name: fallback_player_name(game_home).unwrap_or_else(|| DEFAULT_PLAYER_NAME.to_owned()),
            ..OfflineProfile::default()
        });
    if validate_name(&profile.name).is_err() {
        profile.name = DEFAULT_PLAYER_NAME.to_owned();
    }
    profile.has_skin = profile.has_skin && skin_path_in(data_dir).is_file();
    profile.has_cape = profile.has_cape && cape_path_in(data_dir).is_file();
    profile
}

/// Loads the active offline profile from the launcher data folder.
pub fn load_profile() -> OfflineProfile {
    load_profile_in(&backend::data_dir(), &backend::game_home())
}

fn save_profile_in(data_dir: &Path, profile: &OfflineProfile) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(profile).map_err(|e| e.to_string())?;
    write_atomic(&profile_path_in(data_dir), &json)
}

/// Validates and persists the offline player name in `data_dir` (and mirrors `horizon-player.txt`
/// if `game_home` is writable so standalone client launches see it too).
pub fn save_name_in(
    data_dir: &Path,
    game_home: &Path,
    raw_name: &str,
) -> Result<OfflineProfile, String> {
    let name = validate_name(raw_name)?;
    let mut profile = load_profile_in(data_dir, game_home);
    profile.name = name.clone();
    save_profile_in(data_dir, &profile)?;
    let _ = write_atomic(
        &game_home.join("horizon-player.txt"),
        format!("name:{name}\n").as_bytes(),
    );
    Ok(profile)
}

/// Saves the active offline player name and refreshes cached previews.
pub fn save_name(raw_name: &str) -> Result<OfflineProfile, String> {
    let profile = save_name_in(&backend::data_dir(), &backend::game_home(), raw_name)?;
    bump_revision();
    Ok(profile)
}

/// Sets the offline skin arm model (`slim = true` for 3px Alex arms, `false` for 4px Steve arms).
pub fn set_slim_in(
    data_dir: &Path,
    game_home: &Path,
    slim: bool,
) -> Result<OfflineProfile, String> {
    let mut profile = load_profile_in(data_dir, game_home);
    profile.slim = slim;
    save_profile_in(data_dir, &profile)?;
    Ok(profile)
}

/// Updates the active offline arm model and refreshes cached previews.
pub fn set_slim(slim: bool) -> Result<OfflineProfile, String> {
    let profile = set_slim_in(&backend::data_dir(), &backend::game_home(), slim)?;
    bump_revision();
    Ok(profile)
}

/// Decodes a PNG and normalizes it into Minecraft's 64×64 RGBA layout (supporting legacy 64×32
/// skins with limb mirroring and `doNotchTransparencyHack`, matching `horizon-client-render`).
pub fn process_legacy_skin(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    if width != 64 || (height != 32 && height != 64) {
        return None;
    }
    let legacy = height == 32;
    let mut img = vec![0u8; 64 * 64 * 4];
    let n = rgba.len().min(img.len());
    img[..n].copy_from_slice(&rgba[..n]);
    let at = |x: i32, y: i32| ((y * 64 + x) * 4) as usize;
    if legacy {
        let rects = [
            (4, 16, 16, 32, 4, 4),
            (8, 16, 16, 32, 4, 4),
            (0, 20, 24, 32, 4, 12),
            (4, 20, 16, 32, 4, 12),
            (8, 20, 8, 32, 4, 12),
            (12, 20, 16, 32, 4, 12),
            (44, 16, -8, 32, 4, 4),
            (48, 16, -8, 32, 4, 4),
            (40, 20, 0, 32, 4, 12),
            (44, 20, -8, 32, 4, 12),
            (48, 20, -16, 32, 4, 12),
            (52, 20, -8, 32, 4, 12),
        ];
        for (sx, sy, ox, oy, w, h) in rects {
            for y in 0..h {
                for x in 0..w {
                    let (s, d) = (at(sx + x, sy + y), at(sx + ox + w - 1 - x, sy + oy + y));
                    let p: [u8; 4] = img[s..s + 4].try_into().unwrap();
                    img[d..d + 4].copy_from_slice(&p);
                }
            }
        }
    }
    let no_alpha = |img: &mut Vec<u8>, x0: i32, y0: i32, x1: i32, y1: i32| {
        for x in x0..x1 {
            for y in y0..y1 {
                img[at(x, y) + 3] = 255;
            }
        }
    };
    no_alpha(&mut img, 0, 0, 32, 16);
    if legacy {
        // doNotchTransparencyHack: a fully opaque hat layer is cleared.
        let opaque = (32..64).all(|x| (0..32).all(|y| img[at(x, y) + 3] >= 128));
        if opaque {
            for x in 32..64 {
                for y in 0..32 {
                    img[at(x, y) + 3] = 0;
                }
            }
        }
    }
    no_alpha(&mut img, 0, 16, 64, 32);
    no_alpha(&mut img, 16, 48, 48, 64);
    Some(img)
}

/// Validates and decodes a skin PNG into normalized 64×64 RGBA bytes.
pub fn decode_skin_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let (w, h) = reader
        .into_dimensions()
        .map_err(|_| "That file is not a valid PNG image.".to_owned())?;
    if w != 64 || (h != 32 && h != 64) {
        return Err(format!("Skin must be 64×64 or 64×32 pixels (got {w}×{h})."));
    }
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|_| "Could not decode the skin PNG.".to_owned())?
        .to_rgba8();
    process_legacy_skin(img.width(), img.height(), img.as_raw())
        .ok_or_else(|| "Skin must be 64×64 or 64×32 pixels.".to_owned())
}

/// Validates a cape PNG and fits it to Minecraft's cape layout (64×32 max, same as client).
pub fn decode_cape_png(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let (w, h) = reader
        .into_dimensions()
        .map_err(|_| "That file is not a valid PNG image.".to_owned())?;
    if w == 0 || h == 0 || w > 1024 || h > 512 {
        return Err(format!("Cape image size {w}×{h} is not supported."));
    }
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|_| "Could not decode the cape PNG.".to_owned())?
        .to_rgba8();
    let (fit_w, fit_h) = if w <= 64 && h <= 32 { (w, h) } else { (64, 32) };
    let mut out = vec![0u8; (fit_w * fit_h * 4) as usize];
    for y in 0..fit_h {
        for x in 0..fit_w {
            let sx = (x * w / fit_w) as usize;
            let sy = (y * h / fit_h) as usize;
            let s = (sy * w as usize + sx) * 4;
            let d = (y as usize * fit_w as usize + x as usize) * 4;
            out[d..d + 4].copy_from_slice(&img.as_raw()[s..s + 4]);
        }
    }
    Ok((fit_w, fit_h, out))
}

fn read_capped(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let meta = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.len() > max {
        return Err("Image file is too large (max 4 MB).".to_owned());
    }
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Stores a validated skin PNG into `data_dir/offline-skin.png` and updates `offline-profile.json`.
pub fn set_skin_bytes_in(
    data_dir: &Path,
    game_home: &Path,
    bytes: &[u8],
) -> Result<OfflineProfile, String> {
    let _ = decode_skin_png(bytes)?;
    write_atomic(&skin_path_in(data_dir), bytes)?;
    let mut profile = load_profile_in(data_dir, game_home);
    profile.has_skin = true;
    save_profile_in(data_dir, &profile)?;
    Ok(profile)
}

/// Copies and validates a skin PNG chosen from disk.
pub fn set_skin_from_path(path: &Path) -> Result<OfflineProfile, String> {
    let bytes = read_capped(path, MAX_TEXTURE_BYTES)?;
    let profile = set_skin_bytes_in(&backend::data_dir(), &backend::game_home(), &bytes)?;
    bump_revision();
    Ok(profile)
}

/// Removes the custom skin so the game uses the default skin for the offline UUID.
pub fn clear_skin_in(data_dir: &Path, game_home: &Path) -> Result<OfflineProfile, String> {
    let skin = skin_path_in(data_dir);
    if skin.exists() {
        fs::remove_file(&skin).map_err(|e| format!("{}: {e}", skin.display()))?;
    }
    let mut profile = load_profile_in(data_dir, game_home);
    profile.has_skin = false;
    save_profile_in(data_dir, &profile)?;
    Ok(profile)
}

/// Removes the active custom skin and refreshes cached previews.
pub fn clear_skin() -> Result<OfflineProfile, String> {
    let profile = clear_skin_in(&backend::data_dir(), &backend::game_home())?;
    bump_revision();
    Ok(profile)
}

/// Stores a validated cape PNG into `data_dir/offline-cape.png` and updates `offline-profile.json`.
pub fn set_cape_bytes_in(
    data_dir: &Path,
    game_home: &Path,
    bytes: &[u8],
) -> Result<OfflineProfile, String> {
    let _ = decode_cape_png(bytes)?;
    write_atomic(&cape_path_in(data_dir), bytes)?;
    let mut profile = load_profile_in(data_dir, game_home);
    profile.has_cape = true;
    save_profile_in(data_dir, &profile)?;
    Ok(profile)
}

/// Copies and validates a cape PNG chosen from disk.
pub fn set_cape_from_path(path: &Path) -> Result<OfflineProfile, String> {
    let bytes = read_capped(path, MAX_TEXTURE_BYTES)?;
    let profile = set_cape_bytes_in(&backend::data_dir(), &backend::game_home(), &bytes)?;
    bump_revision();
    Ok(profile)
}

/// Removes the custom cape.
pub fn clear_cape_in(data_dir: &Path, game_home: &Path) -> Result<OfflineProfile, String> {
    let cape = cape_path_in(data_dir);
    if cape.exists() {
        fs::remove_file(&cape).map_err(|e| format!("{}: {e}", cape.display()))?;
    }
    let mut profile = load_profile_in(data_dir, game_home);
    profile.has_cape = false;
    save_profile_in(data_dir, &profile)?;
    Ok(profile)
}

/// Removes the active custom cape and refreshes cached previews.
pub fn clear_cape() -> Result<OfflineProfile, String> {
    let profile = clear_cape_in(&backend::data_dir(), &backend::game_home())?;
    bump_revision();
    Ok(profile)
}

fn alpha_over(dst: &mut [u8; 4], src: [u8; 4]) {
    if src[3] == 0 {
        return;
    }
    if src[3] == 255 || dst[3] == 0 {
        *dst = src;
        return;
    }
    let sa = src[3] as f32 / 255.0;
    let da = dst[3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 0.0 {
        return;
    }
    for i in 0..3 {
        let c = (src[i] as f32 * sa + dst[i] as f32 * da * (1.0 - sa)) / out_a;
        dst[i] = c.round().clamp(0.0, 255.0) as u8;
    }
    dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

fn blit(
    canvas: &mut [[u8; 4]],
    cw: usize,
    ch: usize,
    skin: &[u8],
    sw: usize,
    dx: usize,
    dy: usize,
    sx: usize,
    sy: usize,
    w: usize,
    h: usize,
) {
    for y in 0..h {
        if dy + y >= ch {
            break;
        }
        for x in 0..w {
            if dx + x >= cw {
                break;
            }
            let si = ((sy + y) * sw + (sx + x)) * 4;
            if si + 4 <= skin.len() {
                let p = [skin[si], skin[si + 1], skin[si + 2], skin[si + 3]];
                alpha_over(&mut canvas[(dy + y) * cw + (dx + x)], p);
            }
        }
    }
}

/// Renders the 8×8 face (with hat layer) from normalized 64×64 RGBA skin bytes.
pub fn face_from_rgba(skin: &[u8]) -> Vec<[u8; 4]> {
    let mut out = vec![[0u8; 4]; 64];
    blit(&mut out, 8, 8, skin, 64, 0, 0, 8, 8, 8, 8);
    blit(&mut out, 8, 8, skin, 64, 0, 0, 40, 8, 8, 8);
    out
}

/// Renders a crisp 16×32 front or back character preview from normalized 64×64 RGBA skin bytes.
/// If `back` is true and `cape` is provided `(w, h, rgba)`, draws the cape over the back.
pub fn render_body_preview(
    skin: &[u8],
    slim: bool,
    back: bool,
    cape: Option<(u32, u32, &[u8])>,
) -> Vec<[u8; 4]> {
    let (cw, ch) = (16usize, 32usize);
    let mut out = vec![[0u8; 4]; cw * ch];
    let arm_w = if slim { 3 } else { 4 };
    let left_arm_x = if slim { 1 } else { 0 };
    if !back {
        // Head + hat
        blit(&mut out, cw, ch, skin, 64, 4, 0, 8, 8, 8, 8);
        blit(&mut out, cw, ch, skin, 64, 4, 0, 40, 8, 8, 8);
        // Body + jacket
        blit(&mut out, cw, ch, skin, 64, 4, 8, 20, 20, 8, 12);
        blit(&mut out, cw, ch, skin, 64, 4, 8, 20, 36, 8, 12);
        // Right arm (viewer left) + sleeve
        blit(&mut out, cw, ch, skin, 64, left_arm_x, 8, 44, 20, arm_w, 12);
        blit(&mut out, cw, ch, skin, 64, left_arm_x, 8, 44, 36, arm_w, 12);
        // Left arm (viewer right) + sleeve
        blit(&mut out, cw, ch, skin, 64, 12, 8, 36, 52, arm_w, 12);
        blit(&mut out, cw, ch, skin, 64, 12, 8, 52, 52, arm_w, 12);
        // Right leg (viewer left) + pants
        blit(&mut out, cw, ch, skin, 64, 4, 20, 4, 20, 4, 12);
        blit(&mut out, cw, ch, skin, 64, 4, 20, 4, 36, 4, 12);
        // Left leg (viewer right) + pants
        blit(&mut out, cw, ch, skin, 64, 8, 20, 20, 52, 4, 12);
        blit(&mut out, cw, ch, skin, 64, 8, 20, 4, 52, 4, 12);
    } else {
        let r_back_x = if slim { 51 } else { 52 };
        let l_back_x = if slim { 43 } else { 44 };
        let l_sleeve_back_x = if slim { 59 } else { 60 };
        // Head + hat
        blit(&mut out, cw, ch, skin, 64, 4, 0, 24, 8, 8, 8);
        blit(&mut out, cw, ch, skin, 64, 4, 0, 56, 8, 8, 8);
        // Body + jacket
        blit(&mut out, cw, ch, skin, 64, 4, 8, 32, 20, 8, 12);
        blit(&mut out, cw, ch, skin, 64, 4, 8, 32, 36, 8, 12);
        // Left arm (viewer left on back) + sleeve
        blit(
            &mut out, cw, ch, skin, 64, left_arm_x, 8, l_back_x, 52, arm_w, 12,
        );
        blit(
            &mut out,
            cw,
            ch,
            skin,
            64,
            left_arm_x,
            8,
            l_sleeve_back_x,
            52,
            arm_w,
            12,
        );
        // Right arm (viewer right on back) + sleeve
        blit(&mut out, cw, ch, skin, 64, 12, 8, r_back_x, 20, arm_w, 12);
        blit(&mut out, cw, ch, skin, 64, 12, 8, r_back_x, 36, arm_w, 12);
        // Left leg (viewer left on back) + pants
        blit(&mut out, cw, ch, skin, 64, 4, 20, 28, 52, 4, 12);
        blit(&mut out, cw, ch, skin, 64, 4, 20, 12, 52, 4, 12);
        // Right leg (viewer right on back) + pants
        blit(&mut out, cw, ch, skin, 64, 8, 20, 12, 20, 4, 12);
        blit(&mut out, cw, ch, skin, 64, 8, 20, 12, 36, 4, 12);
        // Optional cape over back
        if let Some((cw_cape, ch_cape, cape_rgba)) = cape {
            if cw_cape >= 11 && ch_cape >= 17 {
                blit(
                    &mut out,
                    cw,
                    ch,
                    cape_rgba,
                    cw_cape as usize,
                    3,
                    8,
                    1,
                    1,
                    10,
                    16,
                );
            }
        }
    }
    out
}

/// Loads and caches the decoded preview assets for the active offline profile.
/// Uses the custom skin if saved, otherwise the default skin matching the offline UUID from `resources`.
pub fn preview_assets(resources: &Path) -> PreviewAssets {
    let rev = profile_revision();
    let res_buf = resources.to_path_buf();
    if let Ok(guard) = cache().lock() {
        if guard.revision == rev {
            if let Some((cached_res, assets)) = &guard.assets {
                if cached_res == &res_buf {
                    return assets.clone();
                }
            }
        }
    }
    let data_dir = backend::data_dir();
    let game_home = backend::game_home();
    let profile = load_profile_in(&data_dir, &game_home);
    let uuid = offline_uuid_string(&profile.name);

    let custom_skin = profile
        .has_skin
        .then(|| fs::read(skin_path_in(&data_dir)).ok())
        .flatten()
        .and_then(|bytes| decode_skin_png(&bytes).ok());

    let (skin_rgba, preview_slim) = match custom_skin {
        Some(rgba) => (Some(rgba), profile.slim),
        None => match heads::default_skin_file(resources, &uuid) {
            Some((path, is_slim)) => {
                let rgba = fs::read(path)
                    .ok()
                    .and_then(|bytes| decode_skin_png(&bytes).ok());
                (rgba, is_slim)
            }
            None => (None, profile.slim),
        },
    };

    let cape_rgba = profile
        .has_cape
        .then(|| fs::read(cape_path_in(&data_dir)).ok())
        .flatten()
        .and_then(|bytes| decode_cape_png(&bytes).ok());

    let face = skin_rgba.as_deref().map(face_from_rgba);
    let cape_ref = cape_rgba
        .as_ref()
        .map(|(w, h, rgba)| (*w, *h, rgba.as_slice()));
    let front = skin_rgba
        .as_deref()
        .map(|s| render_body_preview(s, preview_slim, false, None));
    let back = skin_rgba
        .as_deref()
        .map(|s| render_body_preview(s, preview_slim, true, cape_ref));

    let assets = PreviewAssets {
        revision: rev,
        profile,
        uuid,
        face,
        front,
        back,
    };
    if let Ok(mut guard) = cache().lock() {
        guard.revision = rev;
        guard.profile = Some(assets.profile.clone());
        guard.assets = Some((res_buf, assets.clone()));
    }
    assets
}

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

/// Builds the environment variables passed to `horizon-client` for an offline session.
pub fn offline_session_env_in(data_dir: &Path, game_home: &Path) -> Vec<(&'static str, String)> {
    let profile = load_profile_in(data_dir, game_home);
    let mut env = vec![("HORIZON_PLAYER_NAME", profile.name)];
    let skin = skin_path_in(data_dir);
    if profile.has_skin && skin.is_file() {
        env.push(("HORIZON_OFFLINE_SKIN", skin.to_string_lossy().into_owned()));
        env.push((
            "HORIZON_OFFLINE_SKIN_MODEL",
            if profile.slim { "slim" } else { "classic" }.to_owned(),
        ));
    }
    let cape = cape_path_in(data_dir);
    if profile.has_cape && cape.is_file() {
        env.push(("HORIZON_OFFLINE_CAPE", cape.to_string_lossy().into_owned()));
    }
    env
}

/// Fallback session when no owning Microsoft account is signed in: launches `horizon-client`
/// without `--session-file` and passes the saved offline name, skin, model, and cape.
pub fn offline_game_session() -> account::GameSession {
    account::GameSession {
        env: offline_session_env_in(&backend::data_dir(), &backend::game_home()),
        ..account::GameSession::default()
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
        .unwrap_or_else(|| load_profile().name);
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

    fn test_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn offline_uuid_matches_vanilla_v3_format() {
        assert_eq!(
            offline_uuid_string("Notch"),
            "b50ad385-829d-3141-a216-7e7d7539ba7f"
        );
    }

    #[test]
    fn validate_name_enforces_minecraft_rules() {
        assert_eq!(validate_name("  Alex_99  ").unwrap(), "Alex_99");
        assert_eq!(validate_name("A").unwrap(), "A");
        assert_eq!(validate_name("1234567890123456").unwrap().len(), 16);
        assert!(validate_name("").is_err());
        assert!(validate_name("   ").is_err());
        assert!(validate_name("12345678901234567").is_err());
        assert!(validate_name("has space").is_err());
        assert!(validate_name("bad-name!").is_err());
    }

    #[test]
    fn offline_profile_persists_name_skin_model_and_cape_in_launch_env() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let game = dir.path().join("game");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("horizon-player.txt"), "name:LegacyName\n").unwrap();

        // Falls back to horizon-player.txt before saving offline-profile.json.
        assert_eq!(load_profile_in(&data, &game).name, "LegacyName");

        save_name_in(&data, &game, "Builder_42").unwrap();
        assert_eq!(
            fs::read_to_string(game.join("horizon-player.txt")).unwrap(),
            "name:Builder_42\n"
        );

        let skin_png = test_png(64, 64, [40, 120, 220, 255]);
        set_skin_bytes_in(&data, &game, &skin_png).unwrap();
        set_slim_in(&data, &game, true).unwrap();
        let cape_png = test_png(64, 32, [200, 50, 60, 255]);
        set_cape_bytes_in(&data, &game, &cape_png).unwrap();

        let env = offline_session_env_in(&data, &game);
        let get = |k: &str| {
            env.iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("HORIZON_PLAYER_NAME"), Some("Builder_42"));
        assert_eq!(get("HORIZON_OFFLINE_SKIN_MODEL"), Some("slim"));
        assert!(get("HORIZON_OFFLINE_SKIN").is_some_and(|p| Path::new(p).is_file()));
        assert!(get("HORIZON_OFFLINE_CAPE").is_some_and(|p| Path::new(p).is_file()));

        clear_skin_in(&data, &game).unwrap();
        clear_cape_in(&data, &game).unwrap();
        let env2 = offline_session_env_in(&data, &game);
        assert_eq!(env2.len(), 1);
        assert_eq!(env2[0], ("HORIZON_PLAYER_NAME", "Builder_42".to_owned()));
    }

    #[test]
    fn skin_decoding_accepts_64x64_and_legacy_64x32_and_renders_previews() {
        let modern = test_png(64, 64, [10, 200, 90, 255]);
        let rgba = decode_skin_png(&modern).unwrap();
        assert_eq!(rgba.len(), 64 * 64 * 4);
        assert_eq!(face_from_rgba(&rgba).len(), 64);
        assert_eq!(
            render_body_preview(&rgba, false, false, None).len(),
            16 * 32
        );
        let slim_back = render_body_preview(&rgba, true, true, None);
        assert_eq!(slim_back.len(), 16 * 32);
        // Slim arms leave column x=0 empty on the torso row (y=12).
        assert_eq!(slim_back[12 * 16][3], 0);
        // Classic arms fill column x=0 on the torso row (y=12).
        let classic_back = render_body_preview(&rgba, false, true, None);
        assert_eq!(classic_back[12 * 16][3], 255);

        let legacy = test_png(64, 32, [220, 100, 40, 255]);
        let legacy_rgba = decode_skin_png(&legacy).unwrap();
        assert_eq!(legacy_rgba.len(), 64 * 64 * 4);
        // doNotchTransparencyHack clears a fully opaque hat layer.
        assert_eq!(legacy_rgba[(8 * 64 + 40) * 4 + 3], 0);

        let wrong = test_png(32, 32, [255, 0, 0, 255]);
        assert!(decode_skin_png(&wrong).is_err());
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
