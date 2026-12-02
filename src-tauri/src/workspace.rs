#![allow(unsafe_code)]
//! The user workspace: a folder of self-contained projects, chosen at first run (default `~/Kookaburra Cut`, moved out of ~/Documents for TCC) and remembered in `$APPDATA/settings.json`; commands are custom `#[tauri::command]`s that bypass the webview fs ACL, each re-asserting the on-disk layout first (`ensure_layout`) so a user deleting or rearranging folders mid-session degrades gracefully instead of crashing.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

/// Folder name created inside the chosen parent ("~" becomes "~/Kookaburra Cut").
pub const WORKSPACE_DIR_NAME: &str = "Kookaburra Cut";
/// App-state folder inside the workspace (snapshots, caches). Never user-edited.
pub(crate) const STATE_DIR_NAME: &str = ".kookaburra";
/// `EXDEV`: the one `rename` failure a copy can still satisfy. Same value on every platform this ships to.
const EXDEV: i32 = 18;

/// Current on-disk project manifest filename.
pub(crate) const MANIFEST_FILENAME: &str = "project.json";

/// The template manifest a bundled project must carry to be creatable from; the frontend registry (`src/engine/templates.ts`) globs the same file. Spikes and preview labs never carry one, so they self-exclude from both.
const TEMPLATE_FILENAME: &str = "template.json";

/// The shared sample media pool inside the bundled tree: a project gets the samples it names, rather than every template shipping copies.
const SAMPLES_DIR_NAME: &str = "_samples";

/// Pool samples seeded whether or not a project names them: the fixed app icon path `BrandLockup` and the app icon picker read.
const ALWAYS_SEEDED_SAMPLES: [&str; 1] = ["app-icon.png"];

/// Sample screenshots seeded into every new project's assets (screen pickers never start empty).
const SAMPLE_SCREENSHOTS: [(&str, &[u8]); 4] = [
    (
        "sample-screenshot-1.jpg",
        include_bytes!("../templates/samples/sample-screenshot-1.jpg"),
    ),
    (
        "sample-screenshot-2.jpg",
        include_bytes!("../templates/samples/sample-screenshot-2.jpg"),
    ),
    (
        "sample-screenshot-3.jpg",
        include_bytes!("../templates/samples/sample-screenshot-3.jpg"),
    ),
    (
        "sample-screenshot-4.jpg",
        include_bytes!("../templates/samples/sample-screenshot-4.jpg"),
    ),
];

/// Persisted app settings (`$APPDATA/settings.json`); absent `workspace_root` means first run has not set one up yet.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub workspace_root: Option<String>,
    /// Project id (`ws:<slug>` or a bundled id) to reopen on boot.
    #[serde(default)]
    pub last_project: Option<String>,
    /// Unix-ms of each workspace project's last open, keyed by slug, for welcome-screen sort.
    #[serde(default)]
    pub last_opened: HashMap<String, u64>,
    /// Last export-modal selection per project id, restored on modal open; values are preset ids (`kookaburra-standard` = the frozen path, bundled ids, `ws:<slug>`, or `custom`).
    #[serde(default)]
    pub last_export_preset_by_project: HashMap<String, String>,
    /// Global fallback when the project has no entry yet (the most recent pick anywhere).
    #[serde(default)]
    pub last_export_preset: Option<String>,
    /// Inverted so the serde/Default false means opening poster frames are ON across the app.
    #[serde(default)]
    pub disable_opening_poster_frame: bool,
    /// Consented workspace projects (the F-001 trust gate), keyed by slug; a grant stands until the sources change outside a trusted session.
    #[serde(default)]
    pub trusted_projects: HashMap<String, TrustRecord>,
    /// What the kit stamp moved out of each project folder, by absolute path: here, not in the folder, so a folder can't mark itself reviewed.
    #[serde(default)]
    pub agent_files: HashMap<String, AgentFilesRecord>,
    /// Inverted so the serde/Default false means hardware ON; deterministic exports pin to software regardless.
    #[serde(default)]
    pub disable_hardware_video: bool,
    /// Inverted so the serde/Default false means Conform new videos ON: an imported video with a timing or colour trigger becomes a constant-rate mezzanine (conform.rs).
    #[serde(default)]
    pub disable_conform_new_videos: bool,
    /// Inverted so the serde/Default false means Downloads ON: app-triggered exports land in ~/Downloads; terminal autoruns always keep the canonical paths.
    #[serde(default)]
    pub keep_exports_in_project: bool,
    /// Playback slowdown-badge sensitivity: "off" | "sustained" | "strict"; absent = "off".
    #[serde(default)]
    pub lag_warning: Option<String>,
    /// The clip extraction cache's size cap in GB; absent means `clip_cache::DEFAULT_CAP_GB`.
    #[serde(default)]
    pub clip_cache_cap_gb: Option<u32>,
    /// Tri-state auto-update consent: None = undecided (first-run ask still owed), Some(true) = on, Some(false) = off.
    #[serde(default)]
    pub update_check_consent: Option<bool>,
    /// Unix-ms of the last update check; only written while consent is on (launch-check throttle marker).
    #[serde(default)]
    pub last_update_check_ms: Option<u64>,
    /// Tri-state answer to "use Claude here?": None = not asked yet, and that counts as off (agent_gate.rs); nothing is laid out for an agent until it is Some(true).
    #[serde(default)]
    pub claude_consent: Option<bool>,
    /// Inverted so the serde/Default false means the Claude launcher shows on a new project's first open.
    #[serde(default)]
    pub disable_claude_first_open: bool,
    /// Last Present-modal selection per project id, restored on modal open.
    #[serde(default)]
    pub present_options_by_project: HashMap<String, PresentOptionsDoc>,
    /// Cross-project default, written by the modal's "Save as default".
    #[serde(default)]
    pub present_options_default: Option<PresentOptionsDoc>,
    /// Who this install says it is on the packs it signs; absent means never configured (the macOS full name stands in).
    #[serde(default)]
    pub publisher: Option<PublisherProfile>,
    /// Publishers whose packs have been imported before, keyed by manifest key id (trust on first use).
    #[serde(default)]
    pub known_publishers: HashMap<String, KnownPublisher>,
}

/// Self-declared pack publisher details. Never verified: the signing key is what identifies an install, this is only what it calls itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublisherProfile {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organisation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
}

/// One publisher a pack has been imported from, first seen when its key was accepted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownPublisher {
    /// `ed25519:<base64>`, so a key id collision can never be mistaken for the same publisher.
    pub public_key: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organisation: Option<String>,
    /// RFC3339, UTC.
    pub first_seen: String,
    pub last_seen: String,
    pub pack_count: u32,
    pub last_pack_name: String,
}

/// The Present modal's remembered options (mode/quality strings are frontend enums, nothing Rust-side branches on them).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentOptionsDoc {
    pub mode: String,
    pub quality: String,
    pub soundtrack: bool,
    pub fullscreen: bool,
}

/// One consent grant: the sources fingerprint and project path it was given for.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustRecord {
    pub scenes_fingerprint: String,
    /// Absolute project folder of the grant, so a same-slug project under a different workspace root never inherits it.
    pub path: String,
    pub allowed_at_ms: u64,
}

/// A folder's kit sweep: a record means the app has seen it, so a later `CLAUDE.md` edit is the person's own.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentFilesRecord {
    /// The first sweep finished. Until then a non-default root `CLAUDE.md` still counts as arrived.
    pub swept: bool,
    pub app_version: String,
    pub stamped_at_ms: u64,
    /// Moved and not yet shown; the embedded session stays off until the person has seen them.
    #[serde(default)]
    pub unreviewed: Vec<String>,
    /// SHA-256 of the root `CLAUDE.md` after the last stamp, so a change outside the app is reviewed again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_md: Option<String>,
    /// The folder's creation time at the last stamp: a folder made at another moment is another folder at this path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_created_ns: Option<u64>,
    /// `kit::stamp_key` of each app-owned file as the last stamp left it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stamp: Vec<String>,
    /// Keys of earlier stamps, oldest first and capped: committed copies the app wrote before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stamped_before: Vec<String>,
    /// The project's history has matched a stamp the app recorded.
    #[serde(default)]
    pub history_synced: bool,
    /// The app began recording stamps in a folder it had already checked, so its history's first difference is the one-off after updating.
    #[serde(default)]
    pub stamps_late: bool,
}

/// Earlier stamp keys a record keeps: a few releases of the kit.
const STAMPED_BEFORE_CAP: usize = 512;

impl AgentFilesRecord {
    /// Take `stamp` as the latest, keeping the one it replaces as earlier.
    fn note_stamp(&mut self, stamp: Vec<String>) {
        if self.stamp == stamp {
            return;
        }
        for key in std::mem::replace(&mut self.stamp, stamp) {
            if !self.stamp.contains(&key) && !self.stamped_before.contains(&key) {
                self.stamped_before.push(key);
            }
        }
        let over = self.stamped_before.len().saturating_sub(STAMPED_BEFORE_CAP);
        self.stamped_before.drain(..over);
    }
}

/// Managed settings cache. `None` = not yet loaded from disk.
#[derive(Default)]
pub struct SettingsState(pub Mutex<Option<AppSettings>>);

/// A workspace project as listed to the frontend.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInfo {
    /// Folder name; doubles as the manifest id and the export filename stem.
    pub slug: String,
    /// Display name from the manifest (falls back to the slug).
    pub name: String,
    /// Absolute project path, used by the frontend to build `/@fs` module URLs.
    pub path: String,
    /// Project length (Σ scene durations − Σ transition overlaps), for the project card.
    pub duration_ms: u64,
    /// Absolute path of the snapshot image, when one exists (welcome-card thumbnail).
    pub snapshot_path: Option<String>,
    /// Snapshot file mtime (unix ms) if one exists, doubles as the card's cache-buster.
    pub snapshot_mtime_ms: Option<u64>,
    /// When this project was last opened (unix ms), for welcome-screen ordering.
    pub last_opened_ms: Option<u64>,
    /// Newest content edit (unix ms) across the manifest, scenes and assets, for last-updated ordering.
    pub content_mtime_ms: Option<u64>,
    /// Welcome-screen group heading from the manifest, when the project belongs to one.
    pub group: Option<String>,
}

fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("settings.json"))
}

/// The file's settings, or defaults when it is missing or unreadable (a broken settings file re-offers first-run rather than wedging boot; our own writer is atomic, so only an outside edit can produce one).
pub(crate) fn read_settings_file(path: &Path) -> AppSettings {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => AppSettings::default(),
    }
}

/// Load settings once into the managed cache.
pub(crate) fn load_settings(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
) -> Result<AppSettings, String> {
    let mut guard = state.0.lock().map_err(|_| "settings state poisoned")?;
    if let Some(settings) = guard.as_ref() {
        return Ok(settings.clone());
    }
    let settings = read_settings_file(&settings_path(app)?);
    *guard = Some(settings.clone());
    Ok(settings)
}

/// Read, edit and write the settings under ONE lock: a preference another command changes meanwhile is never overwritten, and the tmp + rename write means a crash mid-save leaves the previous file whole. Every settings writer goes through here.
pub(crate) fn update_settings<T>(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    edit: impl FnOnce(&mut AppSettings) -> T,
) -> Result<T, String> {
    update_settings_at(&settings_path(app)?, &state.0, edit)
}

fn update_settings_at<T>(
    path: &Path,
    cache: &Mutex<Option<AppSettings>>,
    edit: impl FnOnce(&mut AppSettings) -> T,
) -> Result<T, String> {
    let mut guard = cache.lock().map_err(|_| "settings state poisoned")?;
    let mut settings = match guard.as_ref() {
        Some(settings) => settings.clone(),
        None => read_settings_file(path),
    };
    let out = edit(&mut settings);
    let text = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        crate::privacy::private_dir(dir).map_err(|e| e.to_string())?;
    }
    crate::privacy::atomic_write_private(path, &text).map_err(|e| e.to_string())?;
    *guard = Some(settings);
    Ok(out)
}

/// Live websites are gone: the origin grants an earlier version stored leave `settings.json` at launch. A file the app can't read as settings is left alone.
pub(crate) fn drop_website_grants(app: &AppHandle) {
    let Ok(path) = settings_path(app) else {
        return;
    };
    let state = app.state::<SettingsState>();
    match drop_website_grants_at(&path, &state.0) {
        Ok(true) => log::info!("[website] removed the stored website grants from settings.json"),
        Ok(false) => {}
        Err(e) => log::warn!("[website] could not remove the stored website grants: {e}"),
    }
}

fn drop_website_grants_at(path: &Path, cache: &Mutex<Option<AppSettings>>) -> Result<bool, String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(false);
    };
    let held = serde_json::from_str::<serde_json::Value>(&text)
        .is_ok_and(|json| json.get("websiteOriginGrants").is_some());
    if !held || serde_json::from_str::<AppSettings>(&text).is_err() {
        return Ok(false);
    }
    update_settings_at(path, cache, |_| ())?;
    Ok(true)
}

/// What Settings ▸ Clear all app data keeps: where the workspace is and the answer to the update question. Every grant, record and preference goes, the Claude answer with them, so Claude is off until it is asked for again.
fn cleared_settings(settings: &AppSettings) -> AppSettings {
    AppSettings {
        workspace_root: settings.workspace_root.clone(),
        update_check_consent: settings.update_check_consent,
        ..AppSettings::default()
    }
}

pub(crate) fn reset_settings(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
) -> Result<(), String> {
    update_settings(app, state, |settings| {
        *settings = cleared_settings(settings)
    })
}

/// The workspace folder, made owner-only when the app is the one making it; a folder already there keeps its mode.
pub(crate) fn ensure_root(root: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    if std::fs::symlink_metadata(root).is_ok() {
        return Ok(());
    }
    if let Some(parent) = root.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("creating {}: {e}", parent.display()))?;
    }
    match std::fs::DirBuilder::new().mode(0o700).create(root) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
            Err(format!("creating {}: {e}", root.display()))
        }
        _ => Ok(()),
    }
}

/// Recreate the workspace skeleton idempotently; called by every command that touches the workspace, so a deleted subfolder heals on the next action.
fn ensure_layout(root: &Path) -> Result<(), String> {
    ensure_root(root)?;
    for dir in [
        root.to_path_buf(),
        root.join(STATE_DIR_NAME).join("snapshots"),
        root.join(STATE_DIR_NAME).join("cache"),
    ] {
        std::fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    }
    Ok(())
}

/// Rewrite a file's CREATION time (APFS setattrlist); the media listings sort by it as "date added". Best effort: a failed stamp only costs sort position.
fn stamp_crtime(path: &Path, at: std::time::SystemTime) {
    use std::os::unix::ffi::OsStrExt;
    let Ok(cpath) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return;
    };
    let Ok(dur) = at.duration_since(std::time::SystemTime::UNIX_EPOCH) else {
        return;
    };
    let ts = libc::timespec {
        tv_sec: dur.as_secs() as libc::time_t,
        tv_nsec: dur.subsec_nanos() as _,
    };
    // SAFETY: attrlist is plain C data, so all zeroes is a valid value.
    let mut attrs: libc::attrlist = unsafe { std::mem::zeroed() };
    attrs.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
    attrs.commonattr = libc::ATTR_CMN_CRTIME;
    // SAFETY: cpath is NUL-terminated, and attrs asks for the creation time alone, which ts holds.
    unsafe {
        libc::setattrlist(
            cpath.as_ptr(),
            &mut attrs as *mut _ as *mut libc::c_void,
            &ts as *const _ as *mut libc::c_void,
            std::mem::size_of::<libc::timespec>(),
            0,
        );
    }
}

/// Stamp "added just now": every user-caused asset write routes through here (imports, an app-icon replace, an edit render), because APFS clones and in-place rewrites both keep old dates. The creation stamp is what puts a file on top of the listings.
pub fn touch_now(path: &Path) {
    let now = std::time::SystemTime::now();
    stamp_crtime(path, now);
    if let Ok(file) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(now);
    }
}

/// Stamp bundled content "never added": an epoch creation time sinks seeded samples and the default app icon below every user file (mtime stays real so Finder reads sanely); `index` keeps their relative order stable.
pub fn touch_ancient(path: &Path, index: u64) {
    stamp_crtime(
        path,
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(index),
    );
}

/// True when `path` already carries an ancient (seeded) creation stamp.
fn is_ancient(path: &Path) -> bool {
    let cutoff = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(86_400);
    std::fs::metadata(path)
        .and_then(|m| m.created())
        .map(|c| c <= cutoff)
        .unwrap_or(false)
}

/// Ancient-stamp `dst` when its content still equals the bundled bytes: heals projects seeded by older versions without ever touching a file the user has replaced.
fn heal_seeded_stamp(dst: &Path, bundled: &[u8], index: u64) {
    let len_ok = std::fs::metadata(dst)
        .map(|m| m.len() == bundled.len() as u64)
        .unwrap_or(false);
    if len_ok && std::fs::read(dst).map(|a| a == bundled).unwrap_or(false) {
        touch_ancient(dst, index);
    }
}

/// Move `path` to the Trash. Always route deletes through here: `trash`'s default macOS backend drives Finder via osascript, and TCC blames the Apple Event on us, so a hardened-runtime build silently fails every delete; `NsFileManager` trashes in-process (and still records Put Back).
pub fn trash_path(path: &Path) -> Result<(), trash::Error> {
    use trash::macos::{DeleteMethod, TrashContextExtMacos};
    let mut ctx = trash::TrashContext::default();
    ctx.set_delete_method(DeleteMethod::NsFileManager);
    ctx.delete(path)
}

/// `KOOKABURRA_WORKSPACE_ROOT`: a gate can point one boot at a throwaway root without mutating the user's settings (the pack round trip does exactly this).
pub(crate) fn root_override() -> Option<PathBuf> {
    std::env::var("KOOKABURRA_WORKSPACE_ROOT")
        .ok()
        .map(|over| over.trim().to_owned())
        .filter(|over| !over.is_empty())
        .map(PathBuf::from)
}

/// The configured workspace root, layout re-asserted. Errors if first-run hasn't completed.
pub fn require_root(app: &AppHandle, state: &State<'_, SettingsState>) -> Result<PathBuf, String> {
    // A profile's WorkspaceRoot outranks the gate override and the settings file alike.
    let root = match crate::managed::policy()
        .workspace_root_path()
        .or_else(root_override)
    {
        Some(over) => over,
        None => {
            let settings = load_settings(app, state)?;
            PathBuf::from(
                settings
                    .workspace_root
                    .ok_or("no workspace configured — complete first-run setup")?,
            )
        }
    };
    ensure_layout(&root)?;
    crate::asset_reach::set_workspace(app, &root);
    Ok(root)
}

/// Folder-safe project slug: lowercase, alnum + single hyphens.
pub(crate) fn slugify(name: &str) -> String {
    let mut slug = String::with_capacity(name.len());
    let mut last_hyphen = true; // suppress leading hyphens
    for c in name.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
            last_hyphen = false;
        } else if !last_hyphen {
            slug.push('-');
            last_hyphen = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

/// Workspace folders owned by the app rather than by projects; a project taking one of these names would shadow a library or the bridge, so creation, duplication and pack import all refuse them.
const RESERVED_SLUGS: [&str; 11] = [
    "themes",
    crate::brands::BRANDS_DIR_NAME,
    "fonts",
    "gradients",
    "export-presets",
    "objects",
    "screenshots",
    crate::library::TEMPLATES_DIR_NAME,
    crate::library::PRESETS_DIR_NAME,
    "_bridge",
    "_autorun",
];

/// Matched as the volume matches names: slugs are ASCII, so APFS folds them as ASCII case.
pub(crate) fn is_reserved_slug(slug: &str) -> bool {
    RESERVED_SLUGS
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(slug))
}

fn reject_reserved_slug(slug: &str) -> Result<(), String> {
    if is_reserved_slug(slug) {
        return Err(format!(
            "\"{slug}\" is a reserved folder name: pick another"
        ));
    }
    Ok(())
}

/// Reject slugs that could escape the workspace when joined onto the root.
pub(crate) fn validate_slug(slug: &str) -> Result<(), String> {
    let ok = !slug.is_empty()
        && !slug.starts_with('.')
        && slug
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(format!("invalid project name: {slug:?}"))
    }
}

/// The roots a frontend-supplied absolute path is allowed to resolve inside: the configured workspace (ws: assets + their exports/), the bundled projects and presets trees (VideoClip/device media), the dev-only fixtures tree (gate spikes and preview labs, debug builds only) and the default ~/Kookaburra Cut (where bundled-project exports land); any may be absent since a missing root simply can't contain the file, best-effort so an unconfigured workspace still permits bundled assets.
pub fn allowed_read_roots(app: &AppHandle, state: &State<'_, SettingsState>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(root) = require_root(app, state) {
        roots.push(root);
    }
    roots.push(templates_root(app));
    roots.push(presets_root(app));
    if let Some(fixtures) = dev_fixtures_root() {
        roots.push(fixtures);
    }
    if let Ok(home) = app.path().home_dir() {
        roots.push(home.join(WORKSPACE_DIR_NAME));
    }
    roots
}

/// Canonicalise `path` and require it to sit inside one of `roots` (each canonicalised, so symlink and `..` escapes are resolved before comparison); the absolute-path analogue of `media::resolve_asset` for commands that take an already-resolved path from the frontend.
pub(crate) fn confine_to_roots(path: &str, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let canonical = PathBuf::from(path)
        .canonicalize()
        .map_err(|e| format!("cannot access {path}: {e}"))?;
    for root in roots {
        if let Ok(root) = root.canonicalize() {
            if canonical.starts_with(&root) {
                return Ok(canonical);
            }
        }
    }
    Err(format!("path is outside the workspace: {path}"))
}

/// Confine a frontend-supplied absolute path to the workspace-readable roots (TAU-01).
pub fn confine_readable(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    path: &str,
) -> Result<PathBuf, String> {
    confine_to_roots(path, &allowed_read_roots(app, state))
}

/// Where the bundled templates live: DEBUG binaries prefer the LIVE repo tree (baked in at compile time) because in dev, Tauri also copies resources beside the debug exe and that stale copy has previously shadowed newly added templates, matching the frontend's dev-tree-first resolution (engine/project.ts). RELEASE binaries prefer the resource tree (`bundle.resources` maps ../projects → Resources/projects): the packaged frontend resolves bundled assets against the resource dir, and preferring a dev checkout that happens to exist on the machine put that dir outside `allowed_read_roots`, silently failing clip extraction and breaking dev/packaged export parity on dev machines.
pub(crate) fn templates_root(app: &AppHandle) -> PathBuf {
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../projects");
    if cfg!(debug_assertions) && dev.is_dir() {
        return dev;
    }
    if let Ok(dir) = app.path().resource_dir() {
        let bundled = dir.join("projects");
        if bundled.is_dir() {
            return bundled;
        }
    }
    dev
}

/// Where the bundled scene presets live (`presets/` beside `projects/`), resolved with the same debug-tree-first / release-resource-first split as `templates_root` and for the same reasons.
pub(crate) fn presets_root(app: &AppHandle) -> PathBuf {
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../presets");
    if cfg!(debug_assertions) && dev.is_dir() {
        return dev;
    }
    if let Ok(dir) = app.path().resource_dir() {
        let bundled = dir.join("presets");
        if bundled.is_dir() {
            return bundled;
        }
    }
    dev
}

/// The workspace folder holding the user's own templates; the writers create it on demand, so a missing folder reads as an empty library rather than an error (the themes/objects pattern).
pub(crate) fn templates_dir(root: &Path) -> PathBuf {
    root.join(crate::library::TEMPLATES_DIR_NAME)
}

/// The workspace folder holding the user's own scene presets, created on demand like `templates_dir`.
pub(crate) fn presets_dir(root: &Path) -> PathBuf {
    root.join(crate::library::PRESETS_DIR_NAME)
}

// Which tree a project id points into. Bare slugs are workspace projects (every caller before the library existed); the scoped forms address a template or preset folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectScope {
    Workspace,
    UserTemplate,
    UserPreset,
    BundledTemplate,
    BundledPreset,
}

/// Split a project id into its scope and slug. The slug is validated, so every caller's join can only land one level under a fixed root. Bundled scopes resolve in every build (release reads them from the app's resources, so presets can be inserted anywhere); writing to them is what `project_dir_mut` confines to a dev checkout.
pub(crate) fn parse_project_id(id: &str) -> Result<(ProjectScope, &str), String> {
    let Some((scope, slug)) = id.split_once(':') else {
        validate_slug(id)?;
        return Ok((ProjectScope::Workspace, id));
    };
    validate_slug(slug)?;
    match scope {
        "ws-template" => Ok((ProjectScope::UserTemplate, slug)),
        "ws-preset" => Ok((ProjectScope::UserPreset, slug)),
        "template" => Ok((ProjectScope::BundledTemplate, slug)),
        "preset" => Ok((ProjectScope::BundledPreset, slug)),
        _ => Err(format!("unknown project id: {id:?}")),
    }
}

pub(crate) fn is_preset_id(id: &str) -> Result<bool, String> {
    Ok(matches!(
        parse_project_id(id)?.0,
        ProjectScope::UserPreset | ProjectScope::BundledPreset
    ))
}

pub(crate) fn require_multiple_scenes(id: &str) -> Result<(), String> {
    if is_preset_id(id)? {
        return Err("a scene preset must contain exactly one scene".into());
    }
    Ok(())
}

pub(crate) fn validate_scene_count(id: &str, count: usize) -> Result<(), String> {
    if is_preset_id(id)? && count != 1 {
        return Err("a scene preset must contain exactly one scene".into());
    }
    Ok(())
}

/// Whether this build may write to a scope: workspace trees always, the bundled trees only from a dev checkout.
pub(crate) fn scope_writable(scope: ProjectScope) -> bool {
    match scope {
        ProjectScope::BundledTemplate | ProjectScope::BundledPreset => cfg!(debug_assertions),
        _ => true,
    }
}

/// The folder a project id names, for reading.
pub fn project_dir(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    id: &str,
) -> Result<PathBuf, String> {
    let (scope, slug) = parse_project_id(id)?;
    Ok(match scope {
        ProjectScope::Workspace => require_root(app, state)?.join(slug),
        ProjectScope::UserTemplate => templates_dir(&require_root(app, state)?).join(slug),
        ProjectScope::UserPreset => presets_dir(&require_root(app, state)?).join(slug),
        ProjectScope::BundledTemplate => templates_root(app).join(slug),
        ProjectScope::BundledPreset => presets_root(app).join(slug),
    })
}

/// The folder a project id names, for writing: refuses the bundled trees outside a dev checkout.
pub fn project_dir_mut(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    id: &str,
) -> Result<PathBuf, String> {
    let (scope, _) = parse_project_id(id)?;
    if !scope_writable(scope) {
        return Err(format!(
            "\"{id}\" is a bundled item: duplicate it to your library before editing"
        ));
    }
    project_dir(app, state, id)
}

/// Where a `create_project` template id points: `ws:<slug>` is one of the user's own templates, anything else is a bundled one. The slug is validated first, so the join stays one level under whichever root it picked.
pub(crate) fn template_source(
    template_id: &str,
    workspace: &Path,
    bundled: &Path,
) -> Result<PathBuf, String> {
    match template_id.strip_prefix("ws:") {
        Some(slug) => {
            validate_slug(slug)?;
            Ok(workspace.join(slug))
        }
        None => {
            validate_slug(template_id)?;
            Ok(bundled.join(template_id))
        }
    }
}

/// A filesystem-safe cache key for a project id: the scoped forms carry a colon, which `validate_slug` (rightly) refuses, so caches keyed by id fold the scope into the name.
pub(crate) fn project_cache_key(id: &str) -> Result<String, String> {
    parse_project_id(id)?;
    Ok(id.replace(':', "@"))
}

/// The repo's dev-only fixture tree (`fixtures/`: gate spikes and preview labs), which is never bundled: DEBUG binaries read its clips like any bundled project, release binaries never see one (the frontend's fixture globs are dev-gated too).
fn dev_fixtures_root() -> Option<PathBuf> {
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures");
    (cfg!(debug_assertions) && dev.is_dir()).then_some(dev)
}

/// Where the shipped project skills live (same debug-tree-first / release-resource-first split as `templates_root`; bundled as the `claude-skills` resource so packaged apps provision projects exactly like dev).
fn skills_root(app: &AppHandle) -> PathBuf {
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.agents/skills");
    if cfg!(debug_assertions) && dev.is_dir() {
        return dev;
    }
    if let Ok(dir) = app.path().resource_dir() {
        let bundled = dir.join("claude-skills");
        if bundled.is_dir() {
            return bundled;
        }
    }
    dev
}

/// Symlinks are recreated, never followed: a link pointing at an ancestor would recurse until the disk gave out, and a
/// broken one would abort the whole copy on a file nobody can read.
pub(crate) fn copy_dir_recursive(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(from).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let meta = std::fs::symlink_metadata(&src).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "{} is a symbolic link; links are not copied, replace it with the file itself",
                src.display()
            ));
        } else if meta.is_dir() {
            copy_dir_recursive(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst).map_err(|e| format!("copying {}: {e}", src.display()))?;
        }
    }
    Ok(())
}

/// Parse a project's manifest for listing: display name + total duration, following the overlap model (`total = Σdurations − Σoverlaps`) where a scene's `transition` pulls its start back by the transition duration; the first scene's transition has nothing to overlap and is ignored, matching `engine/sceneTimeline.ts`.
pub(crate) fn manifest_summary(project_dir: &Path) -> Option<(String, u64, Option<String>)> {
    let text = std::fs::read_to_string(project_dir.join(MANIFEST_FILENAME)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let name = value.get("name")?.as_str().map(str::to_owned)?;
    let group = value
        .get("group")
        .and_then(|g| g.as_str())
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .map(str::to_owned);
    let mut total: i64 = 0;
    if let Some(scenes) = value.get("scenes").and_then(|s| s.as_array()) {
        for (i, scene) in scenes.iter().enumerate() {
            total += scene
                .get("durationMs")
                .and_then(|d| d.as_i64())
                .unwrap_or(0);
            if i > 0 {
                if let Some(overlap) = scene
                    .get("transition")
                    .and_then(|t| t.get("durationMs"))
                    .and_then(|d| d.as_i64())
                {
                    total -= overlap;
                }
            }
        }
    }
    Some((name, total.max(0) as u64, group))
}

pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn file_mtime_ms(path: &Path) -> Option<u64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

/// Newest mtime (unix ms) across the files a project edit touches: the manifest plus everything directly under `scenes/` and `assets/`.
fn content_mtime_ms(project: &Path) -> Option<u64> {
    let mut newest = file_mtime_ms(&project.join(MANIFEST_FILENAME));
    for dir in ["scenes", "assets"] {
        let Ok(entries) = std::fs::read_dir(project.join(dir)) else {
            continue;
        };
        for entry in entries.flatten() {
            newest = newest.max(file_mtime_ms(&entry.path()));
        }
    }
    newest
}

/// A workspace project's snapshot image path (`.kookaburra/snapshots/<slug>.png`).
pub(crate) fn snapshot_file(root: &Path, slug: &str) -> PathBuf {
    root.join(STATE_DIR_NAME)
        .join("snapshots")
        .join(format!("{slug}.png"))
}

// ── Commands ───────────────────────────────────────────────────────────────

/// Current app settings (first-run check). Missing/corrupt settings read as defaults.
#[tauri::command]
pub fn get_settings(
    app: AppHandle,
    state: State<'_, SettingsState>,
) -> Result<AppSettings, String> {
    let mut settings = load_settings(&app, &state)?;
    let policy = crate::managed::policy();
    if let Some(root) = &policy.workspace_root {
        settings.workspace_root = Some(root.clone());
    }
    if policy.exports_in_project {
        settings.keep_exports_in_project = true;
    }
    Ok(settings)
}

/// The root a chosen parent resolves to: picking a folder already named "Kookaburra Cut" adopts it rather than nesting another.
fn root_under(parent: PathBuf) -> PathBuf {
    if parent.file_name().and_then(|n| n.to_str()) == Some(WORKSPACE_DIR_NAME) {
        parent
    } else {
        parent.join(WORKSPACE_DIR_NAME)
    }
}

/// Where a workspace lands with no parent chosen, and the target "Reset to default" moves back to.
fn default_root(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(root_under(
        app.path().home_dir().map_err(|e| e.to_string())?,
    ))
}

#[tauri::command]
pub fn default_workspace_root(app: AppHandle) -> Result<String, String> {
    Ok(default_root(&app)?.to_string_lossy().into_owned())
}

/// So the UI can show `~/Desktop/Vids` where a full path would not fit; the tooltip still carries the real one.
#[tauri::command]
pub fn user_home_dir(app: AppHandle) -> Result<String, String> {
    Ok(app
        .path()
        .home_dir()
        .map_err(|e| e.to_string())?
        .to_string_lossy()
        .into_owned())
}

/// A path with every symlink it can resolve resolved, so `/tmp` and `/private/tmp` compare equal. Falls back to the
/// nearest existing ancestor, since a move destination does not exist yet and `canonicalize` refuses those outright.
fn resolved(path: &Path) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return real;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => resolved(parent).join(name),
        _ => path.to_path_buf(),
    }
}

/// Everything that makes a move unsafe, before a single byte is touched.
///
/// Refuses rather than merges: two workspaces folded together would silently pick a winner for every clashing slug.
fn check_move(from: &Path, to: &Path) -> Result<(), String> {
    if !from.is_dir() {
        return Err(format!(
            "your workspace is not where it used to be: {}",
            from.display()
        ));
    }
    // `rename` would move the link and leave every byte on the other volume, then report success.
    if std::fs::symlink_metadata(from).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!(
            "{} is a linked folder: move the folder it points at instead",
            from.display()
        ));
    }
    let (from_real, to_real) = (resolved(from), resolved(to));
    if to_real == from_real {
        return Err("your workspace is already there".into());
    }
    if to_real.starts_with(&from_real) {
        return Err("that folder is inside your workspace, pick one outside it".into());
    }
    if std::fs::read_dir(to).is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!(
            "there is already a workspace at {}: move or rename it first",
            to.display()
        ));
    }
    Ok(())
}

/// Relocate the workspace tree itself, once `check_move` has cleared it.
fn perform_move(from: &Path, to: &Path) -> Result<(), String> {
    // Staging and backup trees are transient (swept after a day) and can be large; they do not travel.
    for transient in [
        crate::pack::limits::STAGING_DIR,
        crate::pack::limits::BACKUP_DIR,
    ] {
        let _ = std::fs::remove_dir_all(from.join(STATE_DIR_NAME).join(transient));
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    // Rename is atomic and instant, but only within one volume; a workspace on an external disk needs the slow path.
    match std::fs::rename(from, to) {
        Ok(()) => return Ok(()),
        // Only a cross-volume refusal is worth copying for. Anything else is a real failure, reported as itself.
        Err(e) if e.raw_os_error() != Some(EXDEV) => return Err(e.to_string()),
        Err(_) => {}
    }
    if let Err(error) = copy_dir_recursive(from, to) {
        // The source is untouched, so the half-copy is pure waste, and leaving it would refuse every later attempt.
        let _ = std::fs::remove_dir_all(to);
        return Err(error);
    }
    std::fs::remove_dir_all(from).map_err(|e| {
        format!(
            "copied to {} but could not remove the old folder: {e}",
            to.display()
        )
    })
}

/// Trust is keyed by absolute project folder, so a move would otherwise re-ask the F-001 gate for every project.
fn retarget_trust(settings: &mut AppSettings, from: &Path, to: &Path) {
    let (from_prefix, to_prefix) = (from.to_string_lossy(), to.to_string_lossy());
    for record in settings.trusted_projects.values_mut() {
        // The remainder must start at a path boundary: a sibling named "Kookaburra Cut copy" is not inside this move.
        let Some(rest) = record.path.strip_prefix(from_prefix.as_ref()) else {
            continue;
        };
        if rest.is_empty() || rest.starts_with('/') {
            record.path = format!("{to_prefix}{rest}");
        }
    }
    let moved: Vec<String> = settings
        .agent_files
        .keys()
        .filter(|path| {
            path.strip_prefix(from_prefix.as_ref())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
        .cloned()
        .collect();
    for path in moved {
        if let Some(record) = settings.agent_files.remove(&path) {
            let rest = &path[from_prefix.len()..];
            // A move across volumes copies each folder, so its creation time is the app's doing.
            let record = AgentFilesRecord {
                folder_created_ns: None,
                ..record
            };
            settings.agent_files.insert(format!("{to_prefix}{rest}"), record);
        }
    }
}

/// Move the whole workspace to a new home and repoint settings at it. `parent` of `None` is the reset to default. Settings window only, behind a native sheet that names both folders: a webview can ask, only a person can confirm. Resolves to None when they cancel.
#[tauri::command]
pub async fn move_workspace(
    app: AppHandle,
    window: tauri::Window,
    state: State<'_, SettingsState>,
    export: State<'_, crate::ExportState>,
    packs: State<'_, crate::pack::commands::PackState>,
    parent: Option<String>,
) -> Result<Option<String>, String> {
    require_window(&window, "settings")?;
    crate::managed::deny_workspace_change()?;
    if export.busy() {
        return Err("an export is running: move your workspace after it finishes".into());
    }
    // The packs window imports from its own window: moving now would pull staging and the rollback backups out from under it.
    if packs.importing() {
        return Err(
            "a pack import is open: finish or cancel it before moving your workspace".into(),
        );
    }
    // A gate boot runs against a throwaway root the settings file knows nothing about; moving would repoint the real one.
    if root_override().is_some() {
        return Err("this run is pinned to a workspace by KOOKABURRA_WORKSPACE_ROOT".into());
    }
    let settings = load_settings(&app, &state)?;
    let from = PathBuf::from(
        settings
            .workspace_root
            .clone()
            .ok_or("no workspace configured yet")?,
    );
    let to = match parent {
        Some(p) => root_under(PathBuf::from(p)),
        None => default_root(&app)?,
    };
    check_move(&from, &to)?;
    let body = format!(
        "Everything in {} (projects, themes, fonts, brands and exports) moves to {}. Kookaburra Cut then works from the new folder.",
        display_path(&app, &from),
        display_path(&app, &to)
    );
    let confirmed = crate::native_alert::ask(
        &app,
        "settings",
        crate::native_alert::Prompt {
            title: &format!("Move your projects to “{}”?", display_path(&app, &to)),
            body: &body,
            default_button: "Move",
            other_button: "Cancel",
        },
    )
    .await?;
    if !confirmed {
        return Ok(None);
    }
    // A cross-volume copy runs for minutes; off the async runtime, and reading state fresh from the handle.
    tauri::async_runtime::spawn_blocking(move || perform_workspace_move(&app, &from, &to))
        .await
        .map_err(|e| e.to_string())?
        .map(Some)
}

fn perform_workspace_move(app: &AppHandle, from: &Path, to: &Path) -> Result<String, String> {
    let state = app.state::<SettingsState>();
    perform_move(from, to)?;
    ensure_layout(to)?;
    // Edited under the lock rather than from a clone taken before the copy: saving a stale snapshot would silently revert anything the main window persisted meanwhile (last opened, a trust grant, consent).
    update_settings(app, &state, |settings| {
        settings.workspace_root = Some(to.to_string_lossy().into_owned());
        retarget_trust(settings, from, to);
    })?;
    crate::asset_reach::set_workspace(app, to);
    log::info!(
        "[workspace] moved from {} to {}",
        crate::audit::path(from),
        crate::audit::path(to)
    );
    let _ = app.emit("kookaburra://workspace-moved", to.to_string_lossy());
    Ok(to.to_string_lossy().into_owned())
}

/// First run: create (or adopt) `~/Kookaburra Cut` and persist it. No parameters, so nothing to confirm; the main window calls it once.
#[tauri::command]
pub fn init_default_workspace(
    app: AppHandle,
    state: State<'_, SettingsState>,
) -> Result<String, String> {
    let parent = app.path().home_dir().map_err(|e| e.to_string())?;
    adopt_workspace(&app, &state, parent)
}

/// Create (or adopt) the workspace under `parent` and persist it, when the default location failed: Settings window only, behind a native sheet naming the folder (None when cancelled). Picking a folder already named "Kookaburra Cut" adopts it rather than nesting another.
#[tauri::command]
pub async fn init_workspace(
    app: AppHandle,
    window: tauri::Window,
    state: State<'_, SettingsState>,
    parent: String,
) -> Result<Option<String>, String> {
    require_window(&window, "settings")?;
    crate::managed::deny_workspace_change()?;
    let parent = PathBuf::from(parent);
    let root = root_under(parent.clone());
    let body = format!(
        "Kookaburra Cut will keep your projects, themes, fonts and brands in {}.",
        display_path(&app, &root)
    );
    let confirmed = crate::native_alert::ask(
        &app,
        "settings",
        crate::native_alert::Prompt {
            title: &format!("Keep your projects in “{}”?", display_path(&app, &root)),
            body: &body,
            default_button: "Use this folder",
            other_button: "Cancel",
        },
    )
    .await?;
    if !confirmed {
        return Ok(None);
    }
    adopt_workspace(&app, &state, parent).map(Some)
}

fn adopt_workspace(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    parent: PathBuf,
) -> Result<String, String> {
    let root = crate::managed::policy()
        .workspace_root_path()
        .unwrap_or_else(|| root_under(parent));
    ensure_layout(&root)?;
    update_settings(app, state, |settings| {
        settings.workspace_root = Some(root.to_string_lossy().into_owned());
    })?;
    log::info!("[workspace] now at {}", crate::audit::path(&root));
    Ok(root.to_string_lossy().into_owned())
}

/// Workspace projects: direct child folders carrying a `project.json`; everything else (legacy render folders, user clutter) is ignored, not an error state.
#[tauri::command]
pub fn list_projects(
    app: AppHandle,
    state: State<'_, SettingsState>,
) -> Result<Vec<ProjectInfo>, String> {
    let root = require_root(&app, &state)?;
    let last_opened = load_settings(&app, &state)?.last_opened;
    let mut projects = Vec::new();
    for entry in std::fs::read_dir(&root).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let Some(slug) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !path.is_dir() || slug.starts_with('.') || !path.join(MANIFEST_FILENAME).is_file() {
            continue;
        }
        let (name, duration_ms, group) =
            manifest_summary(&path).unwrap_or_else(|| (slug.clone(), 0, None));
        let snap = snapshot_file(&root, &slug);
        let snapshot_mtime_ms = file_mtime_ms(&snap);
        projects.push(ProjectInfo {
            name,
            path: path.to_string_lossy().into_owned(),
            duration_ms,
            snapshot_path: snapshot_mtime_ms
                .is_some()
                .then(|| snap.to_string_lossy().into_owned()),
            snapshot_mtime_ms,
            last_opened_ms: last_opened.get(&slug).copied(),
            content_mtime_ms: content_mtime_ms(&path),
            group,
            slug,
        });
    }
    projects.sort_by_key(|p| p.name.to_lowercase());
    Ok(projects)
}

/// Remember the project to reopen on next boot; workspace projects also get a last-opened stamp for welcome-screen ordering; `None` clears it (back at the welcome screen).
#[tauri::command]
pub fn set_last_project(
    app: AppHandle,
    state: State<'_, SettingsState>,
    project_id: Option<String>,
) -> Result<(), String> {
    let opened = project_id
        .as_deref()
        .and_then(|id| id.strip_prefix("ws:"))
        .map(str::to_owned);
    if let Some(slug) = &opened {
        validate_slug(slug)?;
    }
    update_settings(&app, &state, |settings| {
        if let Some(slug) = opened {
            settings.last_opened.insert(slug, now_unix_ms());
        }
        settings.last_project = project_id;
    })
}

pub(crate) fn stamp_just_landed<'a>(
    settings: &mut AppSettings,
    slugs: impl IntoIterator<Item = &'a str>,
    now_ms: u64,
) {
    for slug in slugs {
        settings.last_opened.insert(slug.to_owned(), now_ms);
    }
}

/// Whether hardware video (VideoToolbox decode/encode on non-gated paths) is enabled; the everyday default is on.
pub(crate) fn hardware_video_enabled(app: &AppHandle) -> bool {
    let state = app.state::<SettingsState>();
    load_settings(app, &state).map_or(true, |s| !s.disable_hardware_video)
}

/// Toggle hardware video for the everyday paths (thumbnails, clip extraction, editor render) and tell the main window so its decode lane follows live.
#[tauri::command]
pub fn set_hardware_video(
    app: AppHandle,
    state: State<'_, SettingsState>,
    enabled: bool,
) -> Result<(), String> {
    update_settings(&app, &state, |settings| {
        settings.disable_hardware_video = !enabled
    })?;
    let _ = app.emit("kookaburra://hardware-video-changed", enabled);
    Ok(())
}

/// Choose whether the Claude launcher greets a new project's first open; the main window follows live.
#[tauri::command]
pub fn set_claude_preferences(
    app: AppHandle,
    state: State<'_, SettingsState>,
    first_open: Option<bool>,
) -> Result<(), String> {
    update_settings(&app, &state, |settings| {
        if let Some(on) = first_open {
            settings.disable_claude_first_open = !on;
        }
    })?;
    let _ = app.emit("kookaburra://claude-preferences-changed", ());
    Ok(())
}

/// Toggle the Downloads export destination (app-triggered exports only; the inverted field keeps Downloads the serde/Default ON state).
#[tauri::command]
pub fn set_export_to_downloads(
    app: AppHandle,
    state: State<'_, SettingsState>,
    enabled: bool,
) -> Result<(), String> {
    // A profile that keeps exports in the project records that, whatever the switch asked for.
    let keep = !enabled || crate::managed::exports_in_project();
    update_settings(&app, &state, |settings| {
        settings.keep_exports_in_project = keep
    })
}

/// Set the playback slowdown-badge sensitivity and tell the main window so the detector follows live.
#[tauri::command]
pub fn set_lag_warning(
    app: AppHandle,
    state: State<'_, SettingsState>,
    mode: String,
) -> Result<(), String> {
    if !["off", "sustained", "strict"].contains(&mode.as_str()) {
        return Err(format!("unknown lag-warning mode: {mode}"));
    }
    update_settings(&app, &state, |settings| {
        settings.lag_warning = Some(mode.clone())
    })?;
    let _ = app.emit("kookaburra://lag-warning-changed", mode);
    Ok(())
}

/// Rename a project's DISPLAY name; the slug/folder deliberately stays, since renaming it would orphan exports, Claude sessions (cwd), git history and settings.
#[tauri::command]
pub fn rename_project(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    name: String,
) -> Result<(), String> {
    restamping_trust(&app, &state, &slug, || {
        let display_name = name.trim().to_owned();
        if display_name.is_empty() {
            return Err("the project needs a name".into());
        }
        let path = project_dir_mut(&app, &state, &slug)?.join(MANIFEST_FILENAME);
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("reading project.json: {e}"))?;
        let mut manifest: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| format!("project.json isn't valid JSON: {e}"))?;
        manifest["name"] = serde_json::Value::String(display_name);
        let pretty = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, pretty + "\n").map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
    })
}

/// Set or clear the project's welcome-screen group (empty or missing clears the field).
#[tauri::command]
pub fn set_project_group(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    group: Option<String>,
) -> Result<(), String> {
    restamping_trust(&app, &state, &slug, || {
        validate_slug(&slug)?;
        let group = group.map(|g| g.trim().to_owned()).filter(|g| !g.is_empty());
        let root = require_root(&app, &state)?;
        let path = root.join(&slug).join(MANIFEST_FILENAME);
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("reading project.json: {e}"))?;
        let mut manifest: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| format!("project.json isn't valid JSON: {e}"))?;
        match group {
            Some(g) => manifest["group"] = serde_json::Value::String(g),
            None => {
                if let Some(obj) = manifest.as_object_mut() {
                    obj.remove("group");
                }
            }
        }
        let pretty = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, pretty + "\n").map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
    })
}

/// Set or clear the project's typography override ("Family" or "Family@weight" per slot, `chart` being the project's default chart face); every slot empty clears the whole block.
#[tauri::command]
pub fn set_project_typography(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    headline: Option<String>,
    body: Option<String>,
    chart: Option<String>,
) -> Result<(), String> {
    restamping_trust(&app, &state, &slug, || {
        let headline = headline
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty());
        let body = body.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        let chart = chart.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        let path = project_dir_mut(&app, &state, &slug)?.join(MANIFEST_FILENAME);
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("reading project.json: {e}"))?;
        let mut manifest: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| format!("project.json isn't valid JSON: {e}"))?;
        if headline.is_none() && body.is_none() && chart.is_none() {
            if let Some(obj) = manifest.as_object_mut() {
                obj.remove("typography");
            }
        } else {
            let mut block = serde_json::Map::new();
            if let Some(h) = headline {
                block.insert("headline".into(), serde_json::Value::String(h));
            }
            if let Some(b) = body {
                block.insert("body".into(), serde_json::Value::String(b));
            }
            if let Some(c) = chart {
                block.insert("chart".into(), serde_json::Value::String(c));
            }
            manifest["typography"] = serde_json::Value::Object(block);
        }
        let pretty = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, pretty + "\n").map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
    })
}

/// Duplicate a project into a fresh slug; copies everything except `exports/` (outputs) and `.kookaburra/` (per-project caches, since snapshots/thumbs regenerate), `.git` rides along so Claude Code's workspace trust and history survive, and the manifest id/name are rewritten to the new identity.
#[tauri::command]
pub fn duplicate_project(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    name: String,
) -> Result<String, String> {
    validate_slug(&slug)?;
    let display_name = name.trim().to_owned();
    let new_slug = slugify(&display_name);
    validate_slug(&new_slug)?;
    reject_reserved_slug(&new_slug)?;
    let root = require_root(&app, &state)?;
    let src = root.join(&slug);
    if !src.join(MANIFEST_FILENAME).is_file() {
        return Err(format!("no project named \"{slug}\""));
    }
    let dst = root.join(&new_slug);
    if dst.exists() {
        return Err(format!("a project named \"{new_slug}\" already exists"));
    }
    std::fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(&src)
        .map_err(|e| e.to_string())?
        .flatten()
    {
        let file_name = entry.file_name();
        if duplicate_skips(&file_name) {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&file_name);
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|e| e.to_string())?;
        }
    }
    std::fs::create_dir_all(dst.join("exports")).map_err(|e| e.to_string())?;
    let manifest_path = dst.join(MANIFEST_FILENAME);
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("reading project.json: {e}"))?;
    let mut manifest: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("project.json isn't valid JSON: {e}"))?;
    manifest["id"] = serde_json::Value::String(new_slug.clone());
    manifest["name"] = serde_json::Value::String(display_name);
    let pretty = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    std::fs::write(&manifest_path, pretty + "\n").map_err(|e| e.to_string())?;
    // A copy of a folder the app has seen keeps the person's own CLAUDE.md.
    update_settings(&app, &state, |settings| {
        stamp_just_landed(settings, [new_slug.as_str()], now_unix_ms());
        if let Some(record) = settings.agent_files.get(&*src.to_string_lossy()).cloned() {
            let record = AgentFilesRecord {
                folder_created_ns: None,
                ..record
            };
            settings
                .agent_files
                .insert(dst.to_string_lossy().into_owned(), record);
        }
    })?;
    stamp_claude_provisioning(&app, &dst)?;
    Ok(new_slug)
}

/// Top-level entries a duplicate leaves behind: exports, app state, kb's agent state (leases, events, notes) and what a stamp moved aside.
fn duplicate_skips(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        matches!(name, "exports" | ".kookaburra" | ".kb") || crate::kit::is_moved_aside(name)
    })
}

/// Move a project to the TRASH, never `rm -rf`, so Finder's Put Back works; a matching `last_project` is cleared so the next boot lands on the welcome screen. The decoded frames and previews of its footage leave the caches with it (a project put back decodes again).
#[tauri::command]
pub async fn delete_project(
    app: AppHandle,
    state: State<'_, SettingsState>,
    trust: State<'_, TrustState>,
    slug: String,
) -> Result<(), String> {
    validate_slug(&slug)?;
    let root = require_root(&app, &state)?;
    let dir = root.join(&slug);
    if !dir.join(MANIFEST_FILENAME).is_file() {
        return Err(format!("no project named \"{slug}\""));
    }
    // Content hashes are read before the folder moves: the caches are keyed by them and the Trash is another path.
    let sources = {
        let app = app.clone();
        let dir = dir.clone();
        tauri::async_runtime::spawn_blocking(move || crate::media::project_media_sources(&app, &dir))
            .await
            .map_err(|e| e.to_string())?
    };
    forget_trust_at(&app, &state, &trust, std::slice::from_ref(&dir))?;
    trash_path(&dir).map_err(|e| format!("couldn't move the project to the Trash: {e}"))?;
    log::info!(
        "[workspace] {slug}: moved to the Trash ({})",
        crate::audit::path(&dir)
    );
    // The trust grant dies with the project, so a later same-slug project starts untrusted.
    update_settings(&app, &state, |settings| {
        settings.trusted_projects.remove(&slug);
        settings.agent_files.remove(&*dir.to_string_lossy());
        if settings.last_project.as_deref() == Some(&format!("ws:{slug}")) {
            settings.last_project = None;
        }
    })?;
    crate::media::forget_media(&app, &root, &dir, sources);
    Ok(())
}

/// Remember the export modal's selection, written on each successful export, restored per project with the global pick as fallback.
#[tauri::command]
pub fn set_last_export_preset(
    app: AppHandle,
    state: State<'_, SettingsState>,
    project_id: String,
    preset_id: String,
) -> Result<(), String> {
    update_settings(&app, &state, |settings| {
        settings
            .last_export_preset_by_project
            .insert(project_id, preset_id.clone());
        settings.last_export_preset = Some(preset_id);
    })
}

/// Remember the app-wide opening poster-frame choice; the inverted field keeps old and fresh settings default-on.
#[tauri::command]
pub fn set_opening_poster_frame(
    app: AppHandle,
    state: State<'_, SettingsState>,
    enabled: bool,
) -> Result<(), String> {
    update_settings(&app, &state, |settings| {
        settings.disable_opening_poster_frame = !enabled;
    })
}

/// Remember the Present modal's selection per project (and, on request, as the cross-project default).
#[tauri::command]
pub fn set_present_options(
    app: AppHandle,
    state: State<'_, SettingsState>,
    project_id: String,
    options: PresentOptionsDoc,
    save_as_default: bool,
) -> Result<(), String> {
    update_settings(&app, &state, |settings| {
        settings
            .present_options_by_project
            .insert(project_id, options.clone());
        if save_as_default {
            settings.present_options_default = Some(options);
        }
    })
}

pub(crate) fn snapshot_target(
    root: &Path,
    bundled_presets: Option<&Path>,
    id: &str,
) -> Result<PathBuf, String> {
    let (scope, slug) = parse_project_id(id)?;
    let project = match scope {
        ProjectScope::Workspace => return Ok(snapshot_file(root, slug)),
        ProjectScope::UserTemplate => templates_dir(root).join(slug),
        ProjectScope::UserPreset => {
            let presets = presets_dir(root);
            let expected = root
                .canonicalize()
                .map_err(|e| e.to_string())?
                .join("presets");
            if presets.canonicalize().map_err(|e| e.to_string())? != expected {
                return Err("preset library resolves outside the workspace".into());
            }
            let project = presets.join(slug);
            if project.canonicalize().map_err(|e| e.to_string())? != expected.join(slug) {
                return Err("preset poster resolves outside its library folder".into());
            }
            project
        }
        ProjectScope::BundledPreset => {
            let presets = bundled_presets
                .ok_or("bundled preset posters are read-only outside a dev checkout")?;
            let checkout = presets
                .parent()
                .ok_or("preset library has no checkout")?
                .canonicalize()
                .map_err(|e| e.to_string())?;
            let presets = presets.canonicalize().map_err(|e| e.to_string())?;
            if presets != checkout.join("presets") {
                return Err("preset library resolves outside the checkout".into());
            }
            let project = presets.join(slug);
            let resolved = project.canonicalize().map_err(|e| e.to_string())?;
            if resolved != project || !project.join(crate::library::PRESET_MANIFEST).is_file() {
                return Err("snapshot target is not a bundled preset folder".into());
            }
            project
        }
        ProjectScope::BundledTemplate => {
            return Err("automatic snapshots do not update bundled templates".into())
        }
    };
    if !project.join(MANIFEST_FILENAME).is_file() {
        return Err("snapshot target is not a project".into());
    }
    Ok(project.join("poster.png"))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotWritten {
    pub path: String,
    pub mtime_ms: Option<u64>,
}

/// Preset posters use the render queue; other welcome cards still use the editor snapshot.
#[tauri::command]
pub fn write_snapshot(
    app: AppHandle,
    state: State<'_, SettingsState>,
    request: tauri::ipc::Request,
) -> Result<SnapshotWritten, String> {
    let slug = request
        .headers()
        .get("x-kookaburra-slug")
        .and_then(|v| v.to_str().ok())
        .ok_or("missing x-kookaburra-slug header")?
        .to_owned();
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("write_snapshot expects a raw binary body".into());
    };
    const PNG_MAGIC: [u8; 4] = [0x89, b'P', b'N', b'G'];
    if bytes.len() < 8 || bytes[..4] != PNG_MAGIC {
        return Err("snapshot body is not a PNG".into());
    }
    if bytes.len() > 5 * 1024 * 1024 {
        return Err("snapshot too large".into());
    }
    if is_preset_id(&slug)? {
        return Err("preset posters must be captured through the render queue".into());
    }
    let root = require_root(&app, &state)?;
    let path = snapshot_target(&root, None, &slug)?;
    write_snapshot_file(&path, bytes, || Ok(true))?.ok_or_else(|| "snapshot was superseded".into())
}

pub(crate) fn write_snapshot_file(
    path: &Path,
    bytes: &[u8],
    can_publish: impl FnOnce() -> Result<bool, String>,
) -> Result<Option<SnapshotWritten>, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!(
        "png.{}.{}.tmp",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    ));
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    let result: Result<bool, String> = (|| {
        file.write_all(bytes).map_err(|e| e.to_string())?;
        if !can_publish()? {
            return Ok(false);
        }
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(true)
    })();
    if !matches!(result, Ok(true)) {
        let _ = std::fs::remove_file(&tmp);
    }
    if !result? {
        return Ok(None);
    }
    Ok(Some(SnapshotWritten {
        path: path.to_string_lossy().into_owned(),
        mtime_ms: file_mtime_ms(path),
    }))
}

// ── Scene thumbnails ──────────────────────────────────────────────────────
// Centre-frame picker thumbs, cached per project under the workspace state dir and stamped PER SCENE (`<stem>.stamp` beside `<stem>.png`), so editing or adding one scene recaptures one thumb instead of the whole set; purely UI, the frontend captures lazily when a thumb grid mounts, never during export/autorun.

fn scene_thumbs_dir(root: &Path, slug: &str) -> PathBuf {
    root.join(STATE_DIR_NAME).join("scene-thumbs").join(slug)
}

/// The cached thumb folder for a project id, for listings that read thumbs without loading the project.
pub(crate) fn scene_thumbs_dir_for(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    id: &str,
) -> Result<PathBuf, String> {
    Ok(scene_thumbs_dir(&require_root(app, state)?, &project_cache_key(id)?))
}

/// Content stamp for one scene's thumb: its module plus its sidecar. Deliberately narrower than `project_fingerprint`, which moves on every insert (project.json) and so invalidated every thumb at once.
fn scene_source_stamp(scenes: &Path, stem: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    for ext in ["tsx", "json"] {
        std::fs::read(scenes.join(format!("{stem}.{ext}")))
            .unwrap_or_default()
            .hash(&mut hasher);
    }
    format!("{:016x}", hasher.finish())
}

/// Live source stamps for every scene module in a project, stem → stamp.
fn scene_source_stamps(project: &Path) -> HashMap<String, String> {
    let scenes = project.join("scenes");
    let mut stamps = HashMap::new();
    if let Ok(read) = std::fs::read_dir(&scenes) {
        for entry in read.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("tsx") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                stamps.insert(stem.to_owned(), scene_source_stamp(&scenes, stem));
            }
        }
    }
    stamps
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneThumbs {
    /// The `project_fingerprint` a pre-per-scene cache was captured under; superseded by `stamps`, still reported so an older frontend keeps working.
    pub stamp: Option<String>,
    /// Scene file stem → absolute PNG path.
    pub thumbs: HashMap<String, String>,
    /// Scene file stem → the source stamp its cached thumb was captured under.
    pub stamps: HashMap<String, String>,
    /// Scene file stem → its CURRENT source stamp; a thumb is fresh when the two agree.
    pub source_stamps: HashMap<String, String>,
}

/// The cached thumb set for a project, plus both sides of the freshness comparison (read together so the two can't skew).
#[tauri::command]
pub fn list_scene_thumbs(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
) -> Result<SceneThumbs, String> {
    let root = require_root(&app, &state)?;
    let project = project_dir(&app, &state, &slug)?;
    let dir = scene_thumbs_dir(&root, &project_cache_key(&slug)?);
    let stamp = std::fs::read_to_string(dir.join(".stamp"))
        .ok()
        .map(|s| s.trim().to_owned());
    let mut thumbs = HashMap::new();
    let mut stamps = HashMap::new();
    if let Ok(read) = std::fs::read_dir(&dir) {
        for entry in read.flatten() {
            let path = entry.path();
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            match path.extension().and_then(|e| e.to_str()) {
                Some("png") => {
                    thumbs.insert(stem.to_owned(), path.to_string_lossy().into_owned());
                }
                Some("stamp") => {
                    if let Ok(text) = std::fs::read_to_string(&path) {
                        stamps.insert(stem.to_owned(), text.trim().to_owned());
                    }
                }
                _ => {}
            }
        }
    }
    Ok(SceneThumbs {
        stamp,
        thumbs,
        stamps,
        source_stamps: scene_source_stamps(&project),
    })
}

/// Persist one scene thumb (raw PNG body, `write_snapshot` pattern); headers: `x-kookaburra-slug`, `x-kookaburra-stem` (the scene FILE stem), `x-kookaburra-stamp` (that scene's source stamp at capture time).
#[tauri::command]
pub fn write_scene_thumb(
    app: AppHandle,
    state: State<'_, SettingsState>,
    request: tauri::ipc::Request,
) -> Result<(), String> {
    let header = |name: &str| -> Result<String, String> {
        request
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
            .ok_or_else(|| format!("missing {name} header"))
    };
    let slug = header("x-kookaburra-slug")?;
    let stem = header("x-kookaburra-stem")?;
    let stamp = header("x-kookaburra-stamp")?;
    let key = project_cache_key(&slug)?;
    validate_slug(&stem)?;
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("write_scene_thumb expects a raw binary body".into());
    };
    const PNG_MAGIC: [u8; 4] = [0x89, b'P', b'N', b'G'];
    if bytes.len() < 8 || bytes[..4] != PNG_MAGIC {
        return Err("thumb body is not a PNG".into());
    }
    if bytes.len() > 2 * 1024 * 1024 {
        return Err("thumb too large".into());
    }
    let root = require_root(&app, &state)?;
    let dir = scene_thumbs_dir(&root, &key);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(format!("{stem}.png")), bytes).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(format!("{stem}.stamp")), stamp).map_err(|e| e.to_string())
}

/// Persist one colour-emoji raster into the project's own `assets/.emoji-cache/` (raw PNG body, the `write_scene_thumb` pattern). Write-once: an existing file is NEVER overwritten, so the first-rasterised bytes stay the determinism source even across macOS emoji-artwork updates (the system-font pinning contract).
#[tauri::command]
pub fn write_emoji_raster(
    app: AppHandle,
    state: State<'_, SettingsState>,
    request: tauri::ipc::Request,
) -> Result<(), String> {
    let header = |name: &str| -> Result<String, String> {
        request
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
            .ok_or_else(|| format!("missing {name} header"))
    };
    let slug = header("x-kookaburra-slug")?;
    let key = header("x-kookaburra-key")?;
    if !valid_raster_key(&key) {
        return Err(format!("invalid raster key \"{key}\""));
    }
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("write_emoji_raster expects a raw binary body".into());
    };
    const PNG_MAGIC: [u8; 4] = [0x89, b'P', b'N', b'G'];
    if bytes.len() < 8 || bytes[..4] != PNG_MAGIC {
        return Err("raster body is not a PNG".into());
    }
    if bytes.len() > 512 * 1024 {
        return Err("raster too large".into());
    }
    let dir = project_dir_mut(&app, &state, &slug)?
        .join("assets")
        .join(".emoji-cache");
    let file = dir.join(format!("{key}.png"));
    if file.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(&file, bytes).map_err(|e| e.to_string())
}

/// Key shape: hex codepoints dash-joined plus a @size suffix, e.g. `1f680-fe0f@256`.
fn valid_raster_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == '-' || c == '@')
        && key.matches('@').count() == 1
        && !key.starts_with(['-', '@'])
}

/// One cached emoji raster's bytes (`assets/.emoji-cache/<key>.png`) for the stage worker's native port: hidden folders are not served as `asset://` URLs, so the raster cache reads through here. A missing raster is an error, which the port reports as "not cached".
#[tauri::command]
pub fn read_emoji_raster(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    key: String,
) -> Result<tauri::ipc::Response, String> {
    if !valid_raster_key(&key) {
        return Err(format!("invalid raster key \"{key}\""));
    }
    let file = project_dir(&app, &state, &slug)?
        .join("assets")
        .join(".emoji-cache")
        .join(format!("{key}.png"));
    let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// A bundled folder is a TEMPLATE only when it carries a project manifest AND declares itself with a readable `template.json`, so gate fixtures, preview labs and the sample pool can never be created from. Presence plus valid JSON is the whole native contract; the manifest's schema is validated in TS (`engine/templates.ts`).
fn require_template(template: &Path, template_id: &str) -> Result<(), String> {
    if !template.join(MANIFEST_FILENAME).is_file() {
        return Err(format!("template \"{template_id}\" not found"));
    }
    let declared = std::fs::read_to_string(template.join(TEMPLATE_FILENAME))
        .map_err(|_| format!("template \"{template_id}\" not found"))?;
    serde_json::from_str::<serde_json::Value>(&declared)
        .map_err(|e| format!("template \"{template_id}\" has an unreadable template.json: {e}"))?;
    Ok(())
}

/// Create a project from a template, bundled or one of the user's own (`ws:<slug>`): copy `project.json` + `scenes/` + `assets/` (never `template.json`), rewrite the manifest id/name, add `exports/`/`edits/`, stamp the Claude Code provisioning (CLAUDE.md, `.claude/settings.json`, the scene-authoring skill), and `git init` (best-effort, since Claude Code only persists folder trust for git repos).
#[tauri::command]
pub fn create_project(
    app: AppHandle,
    state: State<'_, SettingsState>,
    name: String,
    template_id: String,
    group: Option<String>,
) -> Result<ProjectInfo, String> {
    let root = require_root(&app, &state)?;
    let display_name = name.trim().to_owned();
    let slug = slugify(&display_name);
    validate_slug(&slug)?;
    reject_reserved_slug(&slug)?;

    let template = template_source(&template_id, &templates_dir(&root), &templates_root(&app))?;
    require_template(&template, &template_id)?;

    let dir = root.join(&slug);
    if dir.join(MANIFEST_FILENAME).is_file() {
        return Err(format!("a project named \"{slug}\" already exists"));
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    // Legacy migration: pre-v6 exports were written straight to the old default workspace root's <project>/ folder, so creating over such a folder folds its loose renders into exports/ first.
    let exports = dir.join("exports");
    std::fs::create_dir_all(&exports).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .flatten()
    {
        let path = entry.path();
        let is_render = matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("mp4") | Some("mov")
        );
        if path.is_file() && is_render {
            let _ = std::fs::rename(&path, exports.join(entry.file_name()));
        }
    }

    for sub in ["scenes", "assets", "edits"] {
        let src = template.join(sub);
        if src.is_dir() {
            copy_dir_recursive(&src, &dir.join(sub))?;
        }
    }
    // Always present even when the template ships none (e.g. "blank", since empty dirs don't survive git): media import and relative asset references expect the folder.
    std::fs::create_dir_all(dir.join("assets")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir.join("edits")).map_err(|e| e.to_string())?;
    for (i, (name, bytes)) in SAMPLE_SCREENSHOTS.iter().enumerate() {
        let dest = dir.join("assets").join(name);
        if !dest.exists() {
            std::fs::write(&dest, bytes).map_err(|e| e.to_string())?;
            touch_ancient(&dest, SAMPLE_SCREENSHOT_STAMP_OFFSET + i as u64);
        }
    }

    // Manifest: copy with id/name rewritten (id must match the folder slug).
    let manifest_text =
        std::fs::read_to_string(template.join(MANIFEST_FILENAME)).map_err(|e| e.to_string())?;
    let mut manifest: serde_json::Value =
        serde_json::from_str(&manifest_text).map_err(|e| format!("template manifest: {e}"))?;
    manifest["id"] = serde_json::Value::String(slug.clone());
    manifest["name"] = serde_json::Value::String(display_name.clone());
    let group = group.map(|g| g.trim().to_owned()).filter(|g| !g.is_empty());
    if let Some(g) = &group {
        manifest["group"] = serde_json::Value::String(g.clone());
    }
    let pretty = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(MANIFEST_FILENAME), pretty + "\n").map_err(|e| e.to_string())?;
    seed_created_project(&samples_root(&app), &dir)?;

    // Claude Code provisioning, shared with the per-open re-stamp (see `stamp_claude_provisioning`).
    stamp_claude_provisioning(&app, &dir)?;

    // git init + initial commit gives Claude Code persisted workspace trust and history; best-effort since git may be missing (Xcode CLT prompt on a fresh Mac), in which case the project still works but Claude re-asks for trust each session.
    if let Err(e) = crate::history::init_repo(
        &dir,
        &format!("chore: create project from template {template_id}"),
    ) {
        log::warn!("[history] skipping repo init: {e}");
    }

    let duration_ms = manifest_summary(&dir).map(|(_, d, _)| d).unwrap_or(0);
    Ok(ProjectInfo {
        name: display_name,
        path: dir.to_string_lossy().into_owned(),
        duration_ms,
        snapshot_path: None,
        snapshot_mtime_ms: None,
        last_opened_ms: None,
        content_mtime_ms: content_mtime_ms(&dir),
        group,
        slug,
    })
}

/// Claude Code provisioning for a project folder (docs/agent-kit.md, "Stamping"; see `kit.rs`). `false` = a shipped skill is missing (a packaging defect); the skills that are there and the rest of the kit are still stamped. While the agent gate is shut (`DisableAgentKit`, or Claude not turned on) nothing is written, moved or healed, and a kit already there stays as it is.
pub(crate) fn stamp_claude_provisioning(app: &AppHandle, dir: &Path) -> Result<bool, String> {
    if crate::agent_gate::deny().is_err() {
        return Ok(true);
    }
    let root = skills_root(app);
    let (found, missing) = crate::kit::shipped_skills_in(&root);
    for name in &missing {
        log::warn!("{name} skill not found at {}", root.join(name).display());
    }
    let stamped: Vec<&str> = found.iter().map(|(name, _)| *name).collect();
    let skills: Vec<(&str, &Path)> = found
        .iter()
        .map(|(name, src)| (*name, src.as_path()))
        .collect();
    let opts = crate::kit::StampOptions::for_app(app);
    sweep_agent_files_recorded(app, dir, &opts)?;
    crate::kit::stamp_project(&skills, dir, &opts)?;
    let state = app.state::<SettingsState>();
    let key = dir.to_string_lossy().into_owned();
    update_settings(app, &state, |settings| {
        if let Some(record) = settings.agent_files.get_mut(&key) {
            record.claude_md = root_claude_md(dir).map(|(hash, _)| hash);
            record.folder_created_ns = folder_created_ns(dir);
            record.note_stamp(crate::kit::own_stamp(dir, &stamped));
        }
    })?;
    Ok(missing.is_empty())
}

/// The review line for a root `CLAUDE.md` changed outside the app since its last stamp; the file stays where it is.
const CLAUDE_MD_CHANGED: &str = "CLAUDE.md changed since the last check";

fn folder_created_ns(dir: &Path) -> Option<u64> {
    let created = std::fs::symlink_metadata(dir).ok()?.created().ok()?;
    u64::try_from(created.duration_since(UNIX_EPOCH).ok()?.as_nanos()).ok()
}

/// The root `CLAUDE.md`'s SHA-256 and whether it is still a shipped default, when it is a text file the sweep would read.
fn root_claude_md(dir: &Path) -> Option<(String, bool)> {
    let text = crate::kit::plain_text(&dir.join("CLAUDE.md"))?;
    let hash = crate::hex_digest(Sha256::digest(text.as_bytes()).as_slice());
    Some((hash, crate::kit::is_default_claude_md(&text)))
}

/// Whether this stamp is a first open, and whether a non-default root `CLAUDE.md` changed since the last one. A folder made at another moment than the one recorded is a new folder at an old path.
fn agent_files_seen(
    record: Option<&AgentFilesRecord>,
    created_ns: Option<u64>,
    claude_md: Option<&(String, bool)>,
) -> (bool, bool) {
    let Some(record) = record.filter(|record| record.swept) else {
        return (true, false);
    };
    if record.folder_created_ns.is_some() && record.folder_created_ns != created_ns {
        return (true, false);
    }
    let changed = match (record.claude_md.as_deref(), claude_md) {
        (Some(before), Some((now, is_default))) => before != now && !is_default,
        _ => false,
    };
    (false, changed)
}

fn sweep_agent_files_recorded(
    app: &AppHandle,
    dir: &Path,
    opts: &crate::kit::StampOptions,
) -> Result<(), String> {
    let state = app.state::<SettingsState>();
    let key = dir.to_string_lossy().into_owned();
    let record = load_settings(app, &state)?.agent_files.get(&key).cloned();
    let (first_open, claude_md_changed) = agent_files_seen(
        record.as_ref(),
        folder_created_ns(dir),
        root_claude_md(dir).as_ref(),
    );
    if first_open && record.as_ref().is_some_and(|record| record.swept) {
        log::info!(
            "[kit] {}: another folder now sits at this path, so it is checked as new",
            crate::audit::path(dir)
        );
    }
    let mut sweep = crate::kit::sweep_agent_files(dir, first_open);
    if claude_md_changed {
        log::info!(
            "[kit] {}: CLAUDE.md changed outside the app",
            crate::audit::path(dir)
        );
        sweep.moved.push(CLAUDE_MD_CHANGED.into());
    }
    let stamps_late = !first_open
        && record
            .as_ref()
            .is_some_and(|record| record.stamp.is_empty());
    update_settings(app, &state, |settings| {
        note_agent_sweep(settings, &key, &sweep, opts);
        if let Some(record) = settings.agent_files.get_mut(&key) {
            record.stamps_late |= stamps_late && !record.history_synced;
        }
    })?;
    if let Some(error) = &sweep.error {
        log::warn!("[kit] {}: {error}", dir.display());
    }
    Ok(())
}

/// Longest list of moved files a record holds: enough to read, bounded against a hostile folder.
const UNREVIEWED_CAP: usize = 200;

fn note_agent_sweep(
    settings: &mut AppSettings,
    key: &str,
    sweep: &crate::kit::AgentSweep,
    opts: &crate::kit::StampOptions,
) {
    let record = settings.agent_files.entry(key.to_owned()).or_default();
    record.swept = record.swept || sweep.error.is_none();
    record.app_version = opts.app_version.clone();
    record.stamped_at_ms = opts.now_ms;
    for line in &sweep.moved {
        if !record.unreviewed.contains(line) && record.unreviewed.len() < UNREVIEWED_CAP {
            record.unreviewed.push(line.clone());
        }
    }
}

/// Why a Claude session may not start yet, or None when it may: the folder is clean, the app has swept it, and the person has seen what moved.
fn agent_files_block(record: Option<&AgentFilesRecord>, present: &[String]) -> Option<String> {
    if !present.is_empty() {
        let shown: Vec<&str> = present.iter().take(8).map(String::as_str).collect();
        let more = present.len() - shown.len();
        let tail = if more > 0 { format!(" and {more} more") } else { String::new() };
        return Some(format!(
            "Claude stays off while this folder holds files that could steer it: {}{tail}. Move or delete them, then start Claude again.",
            shown.join(", ")
        ));
    }
    match record {
        Some(record) if record.swept && record.unreviewed.is_empty() => None,
        Some(record) if record.swept => {
            Some("Claude stays off until you've looked at what moved out of this folder. Start Claude again to see it.".into())
        }
        _ => Some("Kookaburra Cut hasn't finished checking this folder. Open the project again, then start Claude.".into()),
    }
}

fn agent_files_sheet_body(unreviewed: &[String], folder: &str) -> String {
    let moved: Vec<&String> = unreviewed
        .iter()
        .filter(|line| *line != CLAUDE_MD_CHANGED)
        .collect();
    let mut parts = Vec::new();
    if !moved.is_empty() {
        let listed: Vec<String> = moved
            .iter()
            .take(12)
            .map(|line| format!("• {line}"))
            .collect();
        let more = moved.len() - listed.len();
        let more = if more > 0 {
            format!("\nand {more} more, named in the log")
        } else {
            String::new()
        };
        parts.push(format!(
            "These could have steered Claude, so Kookaburra Cut moved them:\n\n{}{more}\n\nThe text is in NOTES.md, which Claude reads as notes, not instructions. If a CLAUDE.md was your own, copy back what you want.",
            listed.join("\n")
        ));
    }
    if moved.len() < unreviewed.len() {
        parts.push("CLAUDE.md, the instructions Claude follows here, changed since Kookaburra Cut last checked this folder. Read it before you start Claude.".into());
    }
    parts.push(format!("Folder: {folder}"));
    let mut body = parts.join("\n\n");
    if unreviewed
        .iter()
        .any(|line| line.contains(crate::kit::HOOKS_ASIDE))
    {
        body.push_str(&format!(
            "\n\nGit hooks are in {}: move one back into .git/hooks if it was yours.",
            crate::kit::HOOKS_ASIDE
        ));
    }
    body
}

/// Show the person what moved out of the folder on a native sheet a webview can't answer. `true` starts the session; Return and Not now leave it off.
pub(crate) async fn review_agent_files_for(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    slug: &str,
    dir: &Path,
) -> Result<bool, String> {
    let present = crate::kit::foreign_agent_files(dir);
    let key = dir.to_string_lossy().into_owned();
    let record = load_settings(app, state)?.agent_files.get(&key).cloned();
    let unreviewed = record
        .as_ref()
        .map(|r| r.unreviewed.clone())
        .unwrap_or_default();
    if unreviewed.is_empty() || !present.is_empty() {
        return match agent_files_block(record.as_ref(), &present) {
            Some(why) => Err(why),
            None => Ok(true),
        };
    }
    let name = consent_project_name(dir, slug);
    let body = agent_files_sheet_body(&unreviewed, &display_path(app, dir));
    let declined = crate::native_alert::ask(
        app,
        "main",
        crate::native_alert::Prompt {
            title: &if unreviewed.iter().all(|line| line == CLAUDE_MD_CHANGED) {
                format!("Claude's instructions in “{name}” changed")
            } else {
                format!("“{name}” came with agent files")
            },
            body: &body,
            default_button: "Not now",
            other_button: "Start Claude",
        },
    )
    .await?;
    if declined {
        return Ok(false);
    }
    update_settings(app, state, |settings| {
        if let Some(record) = settings.agent_files.get_mut(&key) {
            record.unreviewed.retain(|line| !unreviewed.contains(line));
        }
    })?;
    Ok(true)
}

fn committed_sheet_body(found: &[String], one_off: bool, folder: &str) -> String {
    let listed: Vec<String> = found
        .iter()
        .take(12)
        .map(|rel| format!("• {}", crate::clean_text::clean_name(rel)))
        .collect();
    let more = found.len() - listed.len();
    let more = if more > 0 {
        format!("\nand {more} more")
    } else {
        String::new()
    };
    let lead = if one_off {
        "Kookaburra Cut updated its own Claude files here, and the project's saved history (git) still holds the older copies. This is a one-off after updating: later updates save them for you."
    } else {
        "This project's saved history (git) still holds these, and Claude could pick them up from there:"
    };
    format!(
        "{lead}\n\n{}{more}\n\nSave the checked files to the history and Claude starts.\n\nFolder: {folder}",
        listed.join("\n")
    )
}

/// The project's stamp record, owned so the git work can run off the main thread.
#[derive(Clone, Default)]
struct RecordedStamps {
    latest: HashSet<String>,
    earlier: HashSet<String>,
}

impl RecordedStamps {
    fn of(record: Option<&AgentFilesRecord>) -> Self {
        record.map_or_else(Self::default, |record| RecordedStamps {
            latest: record.stamp.iter().cloned().collect(),
            earlier: record.stamped_before.iter().cloned().collect(),
        })
    }

    fn view(&self) -> crate::history::Stamps<'_> {
        crate::history::Stamps {
            latest: &self.latest,
            earlier: &self.earlier,
        }
    }
}

async fn history_check(
    dir: &Path,
    stamps: &RecordedStamps,
) -> Result<crate::history::CommittedAgentFiles, String> {
    let (dir, stamps) = (dir.to_path_buf(), stamps.clone());
    tauri::async_runtime::spawn_blocking(move || {
        crate::history::committed_agent_files(&dir, &stamps.view())
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn history_save(
    dir: &Path,
    stamps: &RecordedStamps,
    own_only: bool,
) -> Result<usize, String> {
    let (dir, stamps) = (dir.to_path_buf(), stamps.clone());
    tauri::async_runtime::spawn_blocking(move || {
        crate::history::commit_agent_files(&dir, &stamps.view(), own_only)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn note_history_synced(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    key: &str,
) -> Result<(), String> {
    update_settings(app, state, |settings| {
        if let Some(record) = settings.agent_files.get_mut(key) {
            record.history_synced = true;
            record.stamps_late = false;
        }
    })
}

/// Before the handoff, the project's git history as well as its folder: a Claude worktree or a checkout brings back what was committed. The app's own earlier stamps are saved without asking; anything else is listed on a sheet whose Save commits the checked files, and the handoff refuses until the history holds only those, or when it can't be read. `true` starts the session.
pub(crate) async fn review_committed_agent_files(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    slug: &str,
    dir: &Path,
) -> Result<bool, String> {
    let shown = crate::audit::field(slug);
    let key = dir.to_string_lossy().into_owned();
    let record = load_settings(app, state)?.agent_files.get(&key).cloned();
    let synced = record.as_ref().is_some_and(|record| record.history_synced);
    let late = record.as_ref().is_some_and(|record| record.stamps_late);
    let stamps = RecordedStamps::of(record.as_ref());
    let refused = |why: String| {
        log::warn!(
            "[kit] {shown}: Claude stays off, its git history can't be checked: {}",
            crate::audit::field(&why)
        );
        format!(
            "Claude stays off: Kookaburra Cut couldn't safely read this project's saved history (git), because {}. Remove that from the project's git setup, or start Claude from a terminal of your own.",
            crate::clean_text::clean_name(&why)
        )
    };
    let mut found = history_check(dir, &stamps).await.map_err(refused)?;
    if found.listed().is_empty() && !found.own.is_empty() {
        let saved = history_save(dir, &stamps, true).await.map_err(refused)?;
        log::info!(
            "[kit] {shown}: saved Kookaburra Cut's own updated files to its git history ({saved} changed)"
        );
        found = history_check(dir, &stamps).await.map_err(refused)?;
    }
    if found.is_clean() {
        if !synced {
            note_history_synced(app, state, &key)?;
        }
        return Ok(true);
    }
    let listed = found.listed();
    let one_off = late && found.foreign.is_empty();
    log::warn!(
        "[kit] {shown}: Claude stays off, its git history holds agent files: {}",
        crate::audit::field(&listed.join(", "))
    );
    let name = consent_project_name(dir, slug);
    let declined = crate::native_alert::ask(
        app,
        "main",
        crate::native_alert::Prompt {
            title: &if one_off {
                format!("Save “{name}”'s updated Claude files")
            } else {
                format!("“{name}” has other Claude files in its history")
            },
            body: &committed_sheet_body(&listed, one_off, &display_path(app, dir)),
            default_button: "Not now",
            other_button: "Save and Start Claude",
        },
    )
    .await?;
    if declined {
        return Ok(false);
    }
    let saved = history_save(dir, &stamps, false).await.map_err(|e| {
        format!("Claude stays off: Kookaburra Cut couldn't save the checked files to the history ({e}).")
    })?;
    let left = history_check(dir, &stamps).await.map_err(refused)?;
    if !left.is_clean() {
        let mut names = left.listed();
        names.extend(left.own);
        return Err(format!(
            "Claude stays off: the history still holds {}.",
            crate::clean_text::clean_name(&names.join(", "))
        ));
    }
    note_history_synced(app, state, &key)?;
    log::info!("[kit] {shown}: saved the checked agent files to its git history ({saved} changed)");
    Ok(true)
}

/// Re-stamp a project's kit on every workspace project load, off the main thread so it never blocks it.
#[tauri::command]
pub async fn provision_project(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
) -> Result<bool, String> {
    let dir = project_dir_mut(&app, &state, &slug)?;
    if !dir.join(MANIFEST_FILENAME).is_file() {
        return Err(format!("\"{slug}\" is not a project folder"));
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<SettingsState>();
        // Git waits for Allow here rather than at each caller.
        let allowed = stored_trust_matches(&app, &state, &slug, &dir).unwrap_or(false);
        let stamped = restamping_trust(&app, &state, &slug, || {
            stamp_claude_provisioning(&app, &dir)
        });
        if allowed {
            trim_legacy_history(app.clone(), slug, dir);
        }
        stamped
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Restore a kit that went missing while the project stays open: called on every load after the first, so it only stats until something is gone, then stamps exactly as `provision_project` does (the same stripping and trust re-stamp). Answers whether it stamped.
#[tauri::command]
pub async fn heal_project_kit(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
) -> Result<bool, String> {
    let dir = project_dir_mut(&app, &state, &slug)?;
    if !dir.join(MANIFEST_FILENAME).is_file() {
        return Ok(false);
    }
    if crate::agent_gate::deny().is_err() {
        return Ok(false);
    }
    tauri::async_runtime::spawn_blocking(move || {
        let missing = crate::kit::missing_parts(&dir);
        if missing.is_empty() {
            return Ok(false);
        }
        log::warn!("[kit] {slug}: restoring {}", missing.join(", "));
        let state = app.state::<SettingsState>();
        restamping_trust(&app, &state, &slug, || {
            stamp_claude_provisioning(&app, &dir)
        })?;
        Ok(true)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// A project created before footage was kept out of git loses it from its history on its own thread: seconds once, never on the load, one `kookaburra://history-trimmed` event and one log line when it ran.
fn trim_legacy_history(app: AppHandle, slug: String, dir: PathBuf) {
    std::thread::spawn(move || {
        if !crate::history::holds_excluded(&dir) {
            return;
        }
        let started = Instant::now();
        match crate::history::purge_excluded_once(&dir) {
            None => {}
            Some(Ok(purged)) => {
                log::info!(
                    "[history] {slug}: footage removed from {} commits, {} bytes freed in {:.1} s",
                    purged.commits_rewritten,
                    purged.freed_bytes,
                    started.elapsed().as_secs_f32()
                );
                let _ = app.emit(
                    "kookaburra://history-trimmed",
                    serde_json::json!({ "slug": slug, "freedBytes": purged.freed_bytes }),
                );
            }
            Some(Err(e)) => {
                log::warn!("[history] {slug}: footage stays in history for now: {e}")
            }
        }
    });
}

/// Media the pool seeds; anything else in `_samples` (README, dotfiles) stays put.
const SAMPLE_MEDIA_EXTENSIONS: [&str; 7] = ["png", "jpg", "jpeg", "webp", "mp4", "mov", "m4a"];

/// The screenshots' ancient-stamp indices start here so a growing pool never reorders them.
const SAMPLE_SCREENSHOT_STAMP_OFFSET: u64 = 100;

/// Every pool name, which the unused sweep and the conform check leave alone: projects made before seeding followed references hold the whole pool, and those copies are the app's samples, not the user's imports.
pub(crate) fn backfilled_sample_names(app: &AppHandle) -> Vec<String> {
    pool_sample_names(&samples_root(app))
}

/// The shared sample pool inside the bundled tree (`projects/_samples/`), the one source both creation and the backfill seed from.
pub(crate) fn samples_root(app: &AppHandle) -> PathBuf {
    templates_root(app).join(SAMPLES_DIR_NAME)
}

/// Every seedable media file in the pool, sorted so ancient-stamp indices stay stable.
fn pool_sample_names(source_assets: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(source_assets)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.path().is_file())
                .filter_map(|e| e.file_name().to_str().map(str::to_owned))
                .filter(|name| {
                    !name.starts_with('.')
                        && Path::new(name)
                            .extension()
                            .and_then(|x| x.to_str())
                            .is_some_and(|x| {
                                SAMPLE_MEDIA_EXTENSIONS.contains(&x.to_ascii_lowercase().as_str())
                            })
                })
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// Copy each pool sample the project names (and the always-seeded icon) into its assets/ when missing; never clobbers. A sample is named by the in-use rule (`media::AssetRefs`) over the project's own files, so exactly the samples a delete would refuse are seeded and restored. Fresh copies and existing untouched copies are ancient-stamped so they sit below the user's own media; a user-replaced file never matches the bundled bytes and keeps its own dates.
pub(crate) fn copy_missing_sample_assets(
    source_assets: &Path,
    project: &Path,
) -> Result<(), String> {
    let project_assets = project.join("assets");
    std::fs::create_dir_all(&project_assets).map_err(|e| e.to_string())?;
    let refs = crate::media::project_asset_refs(project);
    for (i, name) in pool_sample_names(source_assets).iter().enumerate() {
        let named = ALWAYS_SEEDED_SAMPLES.contains(&name.as_str())
            || !refs.references(&format!("assets/{name}")).is_empty();
        if !named {
            continue;
        }
        let dst = project_assets.join(name);
        let src = source_assets.join(name);
        if dst.exists() {
            if !is_ancient(&dst) {
                if let Ok(bundled) = std::fs::read(&src) {
                    heal_seeded_stamp(&dst, &bundled, i as u64);
                }
            }
            continue;
        }
        if src.is_file() {
            std::fs::copy(&src, &dst).map_err(|e| format!("copying {name}: {e}"))?;
            touch_ancient(&dst, i as u64);
        }
    }
    Ok(())
}

/// Seed a just-written project before its first commit, so that commit holds what the first load would restore. Seeding reads the copied project, so it runs once the manifest is in place; a failure (after one retry) removes that manifest, leaving the name free to try again.
fn seed_created_project(source_assets: &Path, dir: &Path) -> Result<(), String> {
    copy_missing_sample_assets(source_assets, dir)
        .or_else(|_| copy_missing_sample_assets(source_assets, dir))
        .map_err(|e| {
            let _ = std::fs::remove_file(dir.join(MANIFEST_FILENAME));
            format!("could not copy the sample media into the new project: {e}")
        })
}

/// Restore the pool samples a workspace project names when they are missing (deleted outside the app, or named by a scene written outside it); the frontend calls it on every project load.
#[tauri::command]
pub fn ensure_sample_assets(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
) -> Result<(), String> {
    let root = require_root(&app, &state)?;
    validate_slug(&slug)?;
    let dir = root.join(&slug);
    if !dir.join(MANIFEST_FILENAME).is_file() {
        return Err(format!("\"{slug}\" is not a project folder"));
    }
    let project_assets = dir.join("assets");
    copy_missing_sample_assets(&samples_root(&app), &dir)?;
    // The creation-seeded screenshots heal the same way (their bundled bytes are embedded).
    for (i, (name, bytes)) in SAMPLE_SCREENSHOTS.iter().enumerate() {
        let dst = project_assets.join(name);
        if dst.is_file() && !is_ancient(&dst) {
            heal_seeded_stamp(&dst, bytes, SAMPLE_SCREENSHOT_STAMP_OFFSET + i as u64);
        }
    }
    Ok(())
}

/// Change stamp of a project's SOURCES (project.json + everything under scenes/); the frontend polls this to hot-reload the preview when Claude, or any external editor, writes files (workspace projects sit outside Vite's watch scope); returned as a hex string since u64 hashes don't survive JSON's f64 numbers. A stat-based stamp is cheap enough to poll; consent uses `trust_fingerprint`, which reads content.
#[tauri::command]
pub fn project_fingerprint(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
) -> Result<String, String> {
    Ok(source_change_stamp(&project_dir(&app, &state, &slug)?))
}

/// The stamp behind `project_fingerprint`: (path, mtime-nanos, size) for project.json + scenes/**, sorted for stability.
pub(crate) fn source_change_stamp(dir: &Path) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut entries: Vec<(String, u128, u64)> = Vec::new();
    let mut stat = |path: &Path| {
        if let Ok(meta) = std::fs::metadata(path) {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            entries.push((path.to_string_lossy().into_owned(), mtime, meta.len()));
        }
    };
    stat(&dir.join(MANIFEST_FILENAME));
    let mut stack = vec![dir.join("scenes")];
    while let Some(current) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                stat(&path);
            }
        }
    }
    entries.sort();
    let mut hasher = DefaultHasher::new();
    entries.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// The files the F-001 consent covers, relative to the project: the manifest, every non-hidden file under scenes/ (TSX and sidecars; symlinked folders are not followed), and the two agent-configuration files.
fn trust_covered_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = vec![
        dir.join(MANIFEST_FILENAME),
        dir.join("CLAUDE.md"),
        dir.join(".claude").join("settings.json"),
    ];
    let mut stack = vec![dir.join("scenes")];
    while let Some(current) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in read.flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                stack.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// The F-001 fingerprint: SHA-256 over the CONTENT of every covered file, each framed by its relative path and length so bytes cannot move between files unnoticed. Always read in full: an mtime can be put back (`touch -r`), bytes cannot. Kilobytes per project, so it runs on every open and after every app write.
pub(crate) fn trust_fingerprint(dir: &Path) -> String {
    let mut hasher = Sha256::new();
    for path in trust_covered_files(dir) {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let rel = path.strip_prefix(dir).unwrap_or(&path).to_string_lossy();
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    crate::hex_digest(hasher.finalize().as_slice())
}

/// A stored grant still stands only if both the project path and its live content fingerprint match.
pub(crate) fn trust_record_matches(
    record: &TrustRecord,
    dir: &Path,
    live_fingerprint: &str,
) -> bool {
    record.path == dir.to_string_lossy() && record.scenes_fingerprint == live_fingerprint
}

fn stored_trust_matches(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    slug: &str,
    dir: &Path,
) -> Result<bool, String> {
    let settings = load_settings(app, state)?;
    Ok(settings
        .trusted_projects
        .get(slug)
        .is_some_and(|record| trust_record_matches(record, dir, &trust_fingerprint(dir))))
}

/// Whether the user has consented to running this project's scene code and its sources are unchanged since (the F-001 trust gate).
#[tauri::command]
pub fn is_project_trusted(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
) -> Result<bool, String> {
    let dir = project_dir(&app, &state, &slug)?;
    stored_trust_matches(&app, &state, &slug, &dir)
}

/// Run `write`, an app-originated change to the files consent covers, keeping the F-001 grant current: a project the person had allowed stays allowed after the app's own edit, while a grant already stale (an outside change landed first) stays stale so the next open re-asks. Wrap every native writer of project.json, scenes/** , CLAUDE.md or .claude/settings.json in this.
pub(crate) fn restamping_trust<T>(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    slug: &str,
    write: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    restamping_trust_as(app, state, slug, true, write)
}

/// `restamping_trust`, saying whether the person made this write: the agent's own bridge inserts are its work, not an app edit it needs telling about.
pub(crate) fn restamping_trust_as<T>(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    slug: &str,
    journal: bool,
    write: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let dir = project_dir(app, state, slug)?;
    // Templates and presets have no agent beside them, and dev builds edit the bundled sets in the checkout.
    let workspace = matches!(parse_project_id(slug), Ok((ProjectScope::Workspace, _)));
    let before = (journal && workspace).then(|| crate::app_edits::snapshot(&dir));
    let trusted = stored_trust_matches(app, state, slug, &dir)?;
    let out = write()?;
    if let Some(before) = &before {
        crate::app_edits::record(&dir, before);
    }
    if trusted {
        let fingerprint = trust_fingerprint(&dir);
        update_settings(app, state, |settings| {
            if let Some(record) = settings.trusted_projects.get_mut(slug) {
                record.scenes_fingerprint = fingerprint;
            }
        })?;
    }
    Ok(out)
}

/// Whether scene code may be copied out of `id` (`copy_scene_to_project`, whichever window calls it): bundled templates and presets ship with the app; a workspace project, user template or user preset needs a grant matching its content or this session's allow, the same F-001 gate that opening it applies.
pub(crate) fn require_source_allowed(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    trust: &TrustState,
    id: &str,
) -> Result<(), String> {
    let (scope, _) = parse_project_id(id)?;
    if !copy_source_needs_grant(&scope) {
        return Ok(());
    }
    let dir = project_dir(app, state, id)?;
    let stored = stored_trust_matches(app, state, id, &dir)?;
    let in_session = trust
        .session
        .lock()
        .map_err(|_| "trust state poisoned")?
        .contains(id);
    if stored || in_session {
        return Ok(());
    }
    Err("open that project and allow its scene code before copying from it".into())
}

fn copy_source_needs_grant(scope: &ProjectScope) -> bool {
    !matches!(
        scope,
        ProjectScope::BundledTemplate | ProjectScope::BundledPreset
    )
}

/// Forget one project's grant, so it asks again on its next open: Settings ▸ Allowed projects ▸ Forget. Its folder now and the one its grant recorded are both forgotten, as a delete would.
pub(crate) fn forget_project_trust(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    trust: &TrustState,
    id: &str,
) -> Result<(), String> {
    parse_project_id(id)?;
    drop_session_then(&trust.session, id, || {
        let mut folders = vec![project_dir(app, state, id)?];
        if let Some(record) = load_settings(app, state)?.trusted_projects.get(id) {
            folders.push(PathBuf::from(&record.path));
        }
        let landing = Landing::new(&folders);
        update_settings(app, state, |settings| {
            forget_one_stored(settings, id, &landing)
        })
    })
}

fn forget_one_stored(settings: &mut AppSettings, id: &str, landing: &Landing) {
    settings.trusted_projects.remove(id);
    forget_stored_at(settings, landing)
}

/// Forget every grant held for these folders: a pack is landing in them, so the person meets the Allow sheet again on the next open. Keyed by the folder on disk, not the id, so a slug spelt in another case is forgotten too.
pub(crate) fn forget_trust_at(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    trust: &TrustState,
    folders: &[PathBuf],
) -> Result<(), String> {
    if folders.is_empty() {
        return Ok(());
    }
    let landing = Landing::new(folders);
    let ids: Vec<String> = trust
        .session
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .cloned()
        .collect();
    let dirs: HashMap<String, PathBuf> = ids
        .into_iter()
        .filter_map(|id| project_dir(app, state, &id).ok().map(|dir| (id, dir)))
        .collect();
    forget_session_at(
        &mut trust
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        &landing,
        |id| dirs.get(id).cloned(),
    );
    update_settings(app, state, |settings| forget_stored_at(settings, &landing))
}

/// Settings ▸ Clear all app data: every session allow and unredeemed Allow goes, so no project passes on this launch's word.
pub(crate) fn forget_session_trust(trust: &TrustState) {
    trust
        .nonces
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
    trust
        .session
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

/// The session allow goes before the stored grant, so a failed settings write still leaves the next open asking.
fn drop_session_then<T>(
    session: &Mutex<HashSet<String>>,
    id: &str,
    drop_stored: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    session
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(id);
    drop_stored()
}

fn forget_session_at(
    session: &mut HashSet<String>,
    landing: &Landing,
    dir_of: impl Fn(&str) -> Option<PathBuf>,
) {
    session.retain(|id| dir_of(id).is_some_and(|dir| !landing.holds(&dir)));
}

fn forget_stored_at(settings: &mut AppSettings, landing: &Landing) {
    settings
        .trusted_projects
        .retain(|_, record| !landing.holds(Path::new(&record.path)));
    settings
        .agent_files
        .retain(|key, _| !landing.holds(Path::new(key)));
}

/// The folders a pack or a delete is about to change, each read from disk once: by inode where it exists, else by its path in any case (the side that forgets more).
struct Landing {
    inodes: HashSet<(u64, u64)>,
    absent: HashSet<String>,
    spelt: HashSet<String>,
}

impl Landing {
    fn new(folders: &[PathBuf]) -> Self {
        let mut landing = Landing {
            inodes: HashSet::new(),
            absent: HashSet::new(),
            spelt: HashSet::new(),
        };
        for folder in folders {
            let name = folder.to_string_lossy().to_lowercase();
            match folder_inode(folder) {
                Some(inode) => landing.inodes.insert(inode),
                None => landing.absent.insert(name.clone()),
            };
            landing.spelt.insert(name);
        }
        landing
    }

    fn holds(&self, path: &Path) -> bool {
        let name = path.to_string_lossy().to_lowercase();
        match folder_inode(path) {
            Some(inode) => self.inodes.contains(&inode) || self.absent.contains(&name),
            None => self.spelt.contains(&name),
        }
    }
}

fn folder_inode(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path)
        .ok()
        .map(|meta| (meta.dev(), meta.ino()))
}

/// One consent the native sheet (or an autorun launch) issued and `trust_project` has not consumed yet.
struct PendingTrust {
    slug: String,
    fingerprint: String,
    issued: Instant,
}

/// Trust state that lives only as long as this app process: the consent nonces `request_project_trust` issued and `trust_project` has not consumed (nothing else writes there, so a call without one of them has nothing to redeem), the slugs this session has allowed while they stay open, whose live edits re-stamp without asking, and the project the main window has open.
#[derive(Default)]
pub struct TrustState {
    nonces: Mutex<HashMap<String, PendingTrust>>,
    session: Mutex<HashSet<String>>,
    open: Mutex<Option<String>>,
}

impl TrustState {
    /// The main window now shows `id`, or the welcome screen for None.
    pub(crate) fn main_window_shows(&self, id: Option<&str>) {
        let mut open = self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut session = self
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        leave_open_project(&mut open, &mut session, id);
    }
}

/// A project the main window leaves or enters keeps no session allow, so content replaced while it was closed asks again.
fn leave_open_project(
    open: &mut Option<String>,
    session: &mut HashSet<String>,
    next: Option<&str>,
) {
    if open.as_deref() == next {
        return;
    }
    // Entering a project starts clean too: its allow is earned while it is open, never carried in.
    for slug in open.iter().map(String::as_str).chain(next) {
        session.remove(slug);
    }
    *open = next.map(str::to_owned);
}

/// What the main window's gate check decides for a project.
#[derive(Debug, PartialEq)]
enum SessionTrust {
    /// The stored grant matches the content: pass, and the slug is this session's.
    Pass,
    /// The content moved under a project this session allowed: Rust re-stamps the grant from the hash it just computed.
    Restamp,
    /// No usable grant: the sheet asks.
    Ask,
}

/// The decision behind `check_project_trust`. A grant for another path never counts, and a slug this session has not allowed never re-stamps: the stored grant is only ever written from a session a person allowed, or in a debug build an env-gated autorun.
fn session_trust_decision(
    record: Option<&TrustRecord>,
    dir: &Path,
    fingerprint: &str,
    session: &mut HashSet<String>,
    slug: &str,
) -> SessionTrust {
    let Some(record) = record else {
        return SessionTrust::Ask;
    };
    if record.path != dir.to_string_lossy() {
        return SessionTrust::Ask;
    }
    if record.scenes_fingerprint == fingerprint {
        session.insert(slug.to_owned());
        return SessionTrust::Pass;
    }
    if session.contains(slug) {
        SessionTrust::Restamp
    } else {
        SessionTrust::Ask
    }
}

/// The main window's F-001 check, the one path that may re-stamp without asking. A stored grant that still matches passes and marks the slug trusted for this app session; a slug trusted this session whose content moved (Claude's edit landing under a person watching the reload) is re-stamped from the hash Rust computes here, never one the webview supplies; anything else answers false and the sheet asks. Content that changed while the project was closed therefore re-asks on the next open. Present and stored-only loads use `is_project_trusted` and never re-stamp.
#[tauri::command]
pub fn check_project_trust(
    app: AppHandle,
    window: tauri::Window,
    state: State<'_, SettingsState>,
    trust: State<'_, TrustState>,
    slug: String,
) -> Result<bool, String> {
    require_window(&window, "main")?;
    let dir = project_dir(&app, &state, &slug)?;
    let fingerprint = trust_fingerprint(&dir);
    let settings = load_settings(&app, &state)?;
    let decision = {
        let mut session = trust.session.lock().map_err(|_| "trust state poisoned")?;
        session_trust_decision(
            settings.trusted_projects.get(&slug),
            &dir,
            &fingerprint,
            &mut session,
            &slug,
        )
    };
    match decision {
        SessionTrust::Pass => Ok(true),
        SessionTrust::Ask => {
            if settings.trusted_projects.contains_key(&slug) {
                log::info!(
                    "[trust] {slug}: changed since it was allowed, so the sheet asks again ({})",
                    crate::audit::path(&dir)
                );
            }
            Ok(false)
        }
        SessionTrust::Restamp => {
            if !grant_lasts_only_this_session(cfg!(debug_assertions), crate::is_autorun()) {
                update_settings(&app, &state, |settings| {
                    if let Some(record) = settings.trusted_projects.get_mut(&slug) {
                        record.scenes_fingerprint = fingerprint;
                    }
                })?;
            }
            Ok(true)
        }
    }
}

/// No environment variable stands in for a person: a release autorun's Allow ends with its launch, so it never writes or re-stamps `trustedProjects`.
fn grant_lasts_only_this_session(debug_build: bool, autorun: bool) -> bool {
    autorun && !debug_build
}

/// A consent not redeemed within this long is void; the sheet's answer reaches `trust_project` within milliseconds.
const TRUST_NONCE_TTL: Duration = Duration::from_secs(120);

fn issue_trust_nonce(
    pending: &mut HashMap<String, PendingTrust>,
    slug: &str,
    fingerprint: &str,
    now: Instant,
) -> String {
    pending.retain(|_, p| now.duration_since(p.issued) < TRUST_NONCE_TTL);
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("operating system randomness");
    let nonce = crate::hex_digest(&bytes);
    pending.insert(
        nonce.clone(),
        PendingTrust {
            slug: slug.to_owned(),
            fingerprint: fingerprint.to_owned(),
            issued: now,
        },
    );
    nonce
}

/// Redeem `nonce` for `slug`: single use, slug-bound and time-limited. Returns the fingerprint the consent was given for.
fn consume_trust_nonce(
    pending: &mut HashMap<String, PendingTrust>,
    nonce: &str,
    slug: &str,
    now: Instant,
) -> Result<String, String> {
    let entry = pending
        .remove(nonce)
        .ok_or("trust can only be granted from the consent sheet")?;
    if entry.slug != slug {
        return Err("that consent was given for another project".into());
    }
    if now.duration_since(entry.issued) > TRUST_NONCE_TTL {
        return Err("the consent expired before it was recorded; open the project again".into());
    }
    Ok(entry.fingerprint)
}

/// `~`-abbreviated for the sheet.
fn display_path(app: &AppHandle, path: &Path) -> String {
    let text = path.to_string_lossy().into_owned();
    match app.path().home_dir() {
        Ok(home) => match path.strip_prefix(&home) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
            Ok(rest) => format!("~/{}", rest.to_string_lossy()),
            Err(_) => text,
        },
        Err(_) => text,
    }
}

/// The manifest's display name, flattened and capped so a crafted name cannot forge the sheet's lines; the slug when there is none.
fn consent_project_name(dir: &Path, slug: &str) -> String {
    let name = std::fs::read_to_string(dir.join(MANIFEST_FILENAME))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|doc| doc.get("name")?.as_str().map(str::to_owned))
        .unwrap_or_default();
    let flat: String = name
        .chars()
        .map(|c| {
            if c.is_control() || c.is_whitespace() {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let flat = if flat.chars().count() > 80 {
        format!("{}…", flat.chars().take(80).collect::<String>().trim_end())
    } else {
        flat
    };
    if flat.is_empty() {
        slug.to_owned()
    } else {
        flat
    }
}

/// The main window asks for the F-001 consent. In the app this shows a native sheet the webview cannot answer (Return declines); the person's Allow mints a single-use nonce for `trust_project`. An autorun launch mints the nonce without a sheet, for that launch alone in a release build, except under `KOOKABURRA_TRUST=stored-only`, which never grants. Returns None when the person declines.
#[tauri::command]
pub async fn request_project_trust(
    app: AppHandle,
    window: tauri::Window,
    state: State<'_, SettingsState>,
    trust: State<'_, TrustState>,
    slug: String,
) -> Result<Option<String>, String> {
    require_window(&window, "main")?;
    let dir = project_dir(&app, &state, &slug)?;
    if !dir.join(MANIFEST_FILENAME).is_file() {
        return Err(format!("no project named \"{slug}\""));
    }
    let fingerprint = trust_fingerprint(&dir);
    if crate::is_autorun() {
        if crate::autorun_var("KOOKABURRA_TRUST").as_deref() == Some("stored-only") {
            return Err("this run only opens projects already allowed in the app".into());
        }
    } else {
        let name = consent_project_name(&dir, &slug);
        let body = format!(
            "Scenes in this project are code. They run apart from the app's commands and can't reach the network, but they can read this project, your shared libraries and the app's caches, so only allow projects you trust.\n\nFolder: {}\n\nIf the project changes outside the app, you will be asked again.",
            display_path(&app, &dir)
        );
        let declined = crate::native_alert::ask(
            &app,
            "main",
            crate::native_alert::Prompt {
                title: &format!("Allow “{name}” to run its scenes?"),
                body: &body,
                default_button: "Don't open",
                other_button: "Allow project",
            },
        )
        .await?;
        if declined {
            log::info!("[trust] {slug}: declined ({})", crate::audit::path(&dir));
            return Ok(None);
        }
    }
    let mut pending = trust.nonces.lock().map_err(|_| "trust state poisoned")?;
    Ok(Some(issue_trust_nonce(
        &mut pending,
        &slug,
        &fingerprint,
        Instant::now(),
    )))
}

/// Record consent for a project's current sources. Only a nonce from `request_project_trust` redeems, once, for its slug, while the sources still match what the sheet described. A release autorun's consent stays in this session.
#[tauri::command]
pub fn trust_project(
    app: AppHandle,
    window: tauri::Window,
    state: State<'_, SettingsState>,
    trust: State<'_, TrustState>,
    slug: String,
    nonce: String,
) -> Result<(), String> {
    require_window(&window, "main")?;
    let dir = project_dir(&app, &state, &slug)?;
    if !dir.join(MANIFEST_FILENAME).is_file() {
        return Err(format!("no project named \"{slug}\""));
    }
    let consented_for = {
        let mut pending = trust.nonces.lock().map_err(|_| "trust state poisoned")?;
        consume_trust_nonce(&mut pending, &nonce, &slug, Instant::now())?
    };
    let fingerprint = trust_fingerprint(&dir);
    if fingerprint != consented_for {
        return Err("the project changed while the consent sheet was open; open it again".into());
    }
    let session_only = grant_lasts_only_this_session(cfg!(debug_assertions), crate::is_autorun());
    if !session_only {
        let allowed_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_millis() as u64;
        let record = TrustRecord {
            scenes_fingerprint: fingerprint,
            path: dir.to_string_lossy().into_owned(),
            allowed_at_ms,
        };
        update_settings(&app, &state, |settings| {
            settings.trusted_projects.insert(slug.clone(), record);
        })?;
    }
    log::info!(
        "[trust] {slug}: allowed{} ({})",
        if session_only { " for this launch" } else { "" },
        crate::audit::path(&dir)
    );
    trust
        .session
        .lock()
        .map_err(|_| "trust state poisoned")?
        .insert(slug);
    Ok(())
}

/// Second layer behind the per-window ACL for the commands only one window may call.
pub(crate) fn require_window(window: &tauri::Window, label: &str) -> Result<(), String> {
    if window.label() == label {
        Ok(())
    } else {
        Err(format!(
            "this command is only available to the {label} window"
        ))
    }
}

/// A project's manifest text (the frontend parses + validates it); `slug` is a workspace slug or a scoped library id (`project_dir`). Loading it makes the item's folder the one project the calling window's `asset://` URLs may read, in place of the last.
#[tauri::command]
pub fn read_project_manifest(
    window: tauri::Window,
    app: AppHandle,
    state: State<'_, SettingsState>,
    trust: State<'_, TrustState>,
    slug: String,
) -> Result<String, String> {
    let (scope, item) = parse_project_id(&slug)?;
    let dir = project_dir(&app, &state, &slug)?;
    let text = project_manifest_for_loading(&dir, scope)?;
    if window.label() == "main" {
        trust.main_window_shows(Some(&slug));
    }
    let readable = match scope {
        ProjectScope::BundledTemplate => bundled_assets_in_dev(&templates_root(&app), item)?,
        ProjectScope::BundledPreset => bundled_assets_in_dev(&presets_root(&app), item)?,
        _ => Some(dir),
    };
    match readable {
        Some(dir) => crate::asset_reach::open_project(&app, window.label(), &dir),
        None => crate::asset_reach::close_project(&app, window.label()),
    }
    Ok(text)
}

/// A bundled item's assets are files on disk only in a dev checkout; the packaged app bundles them into the frontend.
fn bundled_assets_in_dev(root: &Path, item: &str) -> Result<Option<PathBuf>, String> {
    if !cfg!(debug_assertions) {
        return Ok(None);
    }
    bundled_project_assets_path(root, item).map(Some)
}

/// The calling window reads no project any more: the main window back on the welcome screen.
#[tauri::command]
pub fn release_project(window: tauri::Window, app: AppHandle, trust: State<'_, TrustState>) {
    crate::asset_reach::close_project(&app, window.label());
    if window.label() == "main" {
        trust.main_window_shows(None);
    }
}

fn bundled_project_assets_path(root: &Path, slug: &str) -> Result<PathBuf, String> {
    validate_slug(slug)?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let project = root.join(slug);
    if project.canonicalize().map_err(|e| e.to_string())? != project {
        return Err("bundled item must stay inside its library folder".into());
    }
    let assets = project.join("assets");
    match std::fs::symlink_metadata(&assets) {
        Ok(_) => {
            if assets.canonicalize().map_err(|e| e.to_string())? != assets || !assets.is_dir() {
                return Err("bundled assets must stay inside their item folder".into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    Ok(assets)
}

fn project_manifest_for_loading(project: &Path, scope: ProjectScope) -> Result<String, String> {
    let text = std::fs::read_to_string(project.join(MANIFEST_FILENAME))
        .map_err(|e| format!("reading {}/project.json: {e}", project.display()))?;
    let marker = match scope {
        ProjectScope::UserTemplate | ProjectScope::BundledTemplate => {
            crate::library::TEMPLATE_MANIFEST
        }
        ProjectScope::UserPreset | ProjectScope::BundledPreset => crate::library::PRESET_MANIFEST,
        ProjectScope::Workspace => return Ok(text),
    };
    let name = std::fs::read_to_string(project.join(marker))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|doc| {
            doc.get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        });
    let Some(name) = name else { return Ok(text) };
    let mut manifest: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("project.json isn't valid JSON: {e}"))?;
    let Some(object) = manifest.as_object_mut() else {
        return Ok(text);
    };
    object.insert("name".into(), serde_json::Value::String(name));
    serde_json::to_string(&manifest).map_err(|e| e.to_string())
}

/// A workspace scene module's TSX source, for the runtime compiler; `file` is the manifest's project-relative module path (`scenes/<stem>.tsx`, persistent modules share the folder); traversal-hardened the same way as sidecar reads (`scene_doc::scene_doc_path`): exactly one flat path segment under `scenes/`.
#[tauri::command]
pub fn read_scene_source(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    file: String,
) -> Result<String, String> {
    let project = project_dir(&app, &state, &slug)?;
    let rest = file
        .strip_prefix("scenes/")
        .ok_or_else(|| format!("scene module path must live under scenes/: {file:?}"))?;
    let ok = rest.ends_with(".tsx")
        && !rest.contains('/')
        && !rest.contains("..")
        && !rest.starts_with('.');
    if !ok {
        return Err(format!("invalid scene module path: {file:?}"));
    }
    std::fs::read_to_string(project.join(&file)).map_err(|e| format!("reading {slug}/{file}: {e}"))
}

pub(crate) const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp"];
/// User environment maps (v9 lighting): lighting-only IBL sources, never visible media.
pub(crate) const ENVIRONMENT_EXTENSIONS: &[&str] = &["hdr", "exr"];
pub(crate) const MEDIA_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "gif", "mp4", "mov", "m4v", "webm",
];
pub(crate) const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mov", "m4v", "webm"];
/// Project-soundtrack sources, kept small and boring; ffmpeg decodes them all.
pub(crate) const AUDIO_EXTENSIONS: &[&str] = &["mp3", "wav", "m4a", "aac", "flac", "ogg"];
/// Video files a soundtrack import takes the audio from; a project's soundtrack is never one of these.
pub(crate) const SOUNDTRACK_VIDEO_EXTENSIONS: &[&str] = &["mp4"];

/// Relative paths of a project's IMAGE assets (for texture preloading, the workspace equivalent of the bundled projects' eager asset glob).
#[tauri::command]
pub fn list_project_assets(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
) -> Result<Vec<String>, String> {
    list_by_extension(&app, &state, &slug, IMAGE_EXTENSIONS)
}

/// Relative paths of a project's environment maps (.hdr/.exr) for the lighting picker and the environment preload inventory.
#[tauri::command]
pub fn list_project_environments(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
) -> Result<Vec<String>, String> {
    list_by_extension(&app, &state, &slug, ENVIRONMENT_EXTENSIONS)
}

/// Relative paths of ALL media in a project's assets/ (videos + images), newest modified first so every picker surfaces fresh imports/edits on top: used by the helper wizards' file dropdown and the media library's listing.
#[tauri::command]
pub fn list_project_media(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
) -> Result<Vec<String>, String> {
    project_media_rels(&project_dir(&app, &state, &slug)?)
}

/// Every media rel in a project's `assets/`, newest added first: `list_project_media`'s body with the folder already in hand, so other modules can list without plumbing a `State` through.
pub(crate) fn project_media_rels(project: &Path) -> Result<Vec<String>, String> {
    let mut files = list_by_extension_in(project, MEDIA_EXTENSIONS)?;
    sort_media_by_added(project, &mut files);
    Ok(files)
}

/// Newest ADDED first: creation time, stamped now by touch_now at every user action and ancient on bundled content, so imports always surface, in-place rewrites never resurface a file, and seeded samples sit last. Stable, so the alphabetical pass breaks ties; unreadable stamps sink last. Rels carry the `assets/` prefix, so they join the PROJECT dir (joining the assets dir made every stat miss and silently left the list alphabetical).
fn sort_media_by_added(project: &Path, files: &mut [String]) {
    files.sort_by_cached_key(|rel| {
        std::cmp::Reverse(
            std::fs::metadata(project.join(rel))
                .and_then(|m| m.created().or_else(|_| m.modified()))
                .ok(),
        )
    });
}

fn list_by_extension(
    app: &AppHandle,
    state: &State<'_, SettingsState>,
    slug: &str,
    extensions: &[&str],
) -> Result<Vec<String>, String> {
    list_by_extension_in(&project_dir(app, state, slug)?, extensions)
}

fn list_by_extension_in(project: &Path, extensions: &[&str]) -> Result<Vec<String>, String> {
    let assets = project.join("assets");
    let mut files = Vec::new();
    collect_files(&assets, &assets, extensions, &mut files)?;
    files.sort();
    Ok(files)
}

/// Every extension a scene or the app loads from `assets/` at a URL: the asset revision stamps' scope.
pub(crate) const STAMPED_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "gif", "mp4", "mov", "m4v", "webm", "hdr", "exr", "mp3", "wav",
    "m4a", "aac", "flac", "ogg", "cube",
];

/// One asset's revision inputs: its size and modified time (nanoseconds, as a string for JSON).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetStamp {
    pub rel: String,
    pub size: u64,
    pub mtime_ns: String,
}

/// A project's asset stamps plus one aggregate `stamp` that moves when any of them does.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectAssetStamps {
    pub stamp: String,
    pub assets: Vec<AssetStamp>,
}

fn mtime_ns(meta: &std::fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

/// One walk of `assets/` (dot names skipped, loadable extensions only), sorted by rel. Separate from `compute_project_fingerprint`, which is also the trust fingerprint and must never cover assets.
pub(crate) fn asset_stamps_in(project: &Path) -> ProjectAssetStamps {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let assets: Vec<AssetStamp> = list_by_extension_in(project, STAMPED_EXTENSIONS)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|rel| {
            let meta = std::fs::metadata(project.join(&rel)).ok()?;
            Some(AssetStamp {
                size: meta.len(),
                mtime_ns: mtime_ns(&meta).to_string(),
                rel,
            })
        })
        .collect();
    let mut hasher = DefaultHasher::new();
    for asset in &assets {
        (&asset.rel, asset.size, &asset.mtime_ns).hash(&mut hasher);
    }
    ProjectAssetStamps {
        stamp: format!("{:016x}", hasher.finish()),
        assets,
    }
}

/// Every loadable asset's size and modified time, plus the aggregate stamp: the frontend's asset revisions (`?r=<size>-<mtimeNs>`).
#[tauri::command]
pub async fn list_project_asset_stamps(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
) -> Result<ProjectAssetStamps, String> {
    let dir = project_dir(&app, &state, &slug)?;
    tauri::async_runtime::spawn_blocking(move || asset_stamps_in(&dir))
        .await
        .map_err(|e| e.to_string())
}

/// The aggregate asset stamp alone, for the once-a-second editor poll and the render window's reload check.
#[tauri::command]
pub async fn project_assets_stamp(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
) -> Result<String, String> {
    let dir = project_dir(&app, &state, &slug)?;
    tauri::async_runtime::spawn_blocking(move || asset_stamps_in(&dir).stamp)
        .await
        .map_err(|e| e.to_string())
}

/// `<size>-<mtimeNs>` for each readable path (null when unreadable or outside the readable roots), the same revision the asset stamps give, so the clip sweep re-hashes only files that moved.
#[tauri::command]
pub fn file_revisions(
    app: AppHandle,
    state: State<'_, SettingsState>,
    paths: Vec<String>,
) -> Vec<Option<String>> {
    paths
        .iter()
        .map(|path| {
            let path = confine_readable(&app, &state, path).ok()?;
            let meta = std::fs::metadata(path).ok()?;
            Some(format!("{}-{}", meta.len(), mtime_ns(&meta)))
        })
        .collect()
}

fn collect_files(
    base: &Path,
    dir: &Path,
    extensions: &[&str],
    out: &mut Vec<String>,
) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(()); // no assets folder is fine
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // Dot names are app caches and staging (.emoji-cache, .kc-render, .originals), never user media.
        let hidden = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with('.'));
        if hidden {
            continue;
        }
        if path.is_dir() {
            collect_files(base, &path, extensions, out)?;
        } else if path
            .extension()
            .and_then(|s| s.to_str())
            .map(|ext| extensions.contains(&ext.to_lowercase().as_str()))
            .unwrap_or(false)
        {
            if let Ok(rel) = path.strip_prefix(base) {
                out.push(format!("assets/{}", rel.to_string_lossy()));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    fn sweep_of(moved: &[&str], error: Option<&str>) -> crate::kit::AgentSweep {
        crate::kit::AgentSweep {
            moved: moved.iter().map(|m| m.to_string()).collect(),
            error: error.map(str::to_owned),
        }
    }

    fn stamp_opts() -> crate::kit::StampOptions {
        crate::kit::StampOptions {
            app_version: "0.0.1".into(),
            dev: false,
            now_ms: 7,
        }
    }

    #[test]
    fn a_just_landed_project_sorts_above_every_opened_one() {
        let mut settings = AppSettings::default();
        settings.last_opened.insert("product-tour".into(), 5);
        settings.last_opened.insert("highlights".into(), 9);
        stamp_just_landed(&mut settings, ["product-tour-copy"], 10);
        let newest = settings
            .last_opened
            .iter()
            .max_by_key(|(_, ms)| **ms)
            .unwrap();
        assert_eq!(newest.0, "product-tour-copy");
        assert_eq!(
            settings.last_opened["product-tour"], 5,
            "the original keeps its place"
        );
        assert_eq!(settings.last_opened["highlights"], 9);
    }

    #[test]
    fn stored_website_grants_leave_settings_and_nothing_else_does() {
        let dir = scratch_dir();
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{"lastProject":"ws:product-tour","updateCheckConsent":true,"websiteOriginGrants":{"/Users/x/Kookaburra Cut/product-tour":["https://example.com"]}}"#,
        )
        .unwrap();
        let cache = Mutex::new(None);
        assert_eq!(drop_website_grants_at(&path, &cache), Ok(true));
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(json.get("websiteOriginGrants").is_none());
        assert_eq!(json["lastProject"], "ws:product-tour");
        assert_eq!(json["updateCheckConsent"], true);
        assert_eq!(drop_website_grants_at(&path, &cache), Ok(false));

        let torn = dir.join("torn.json");
        std::fs::write(&torn, r#"{"websiteOriginGrants":{},"lastProject":7}"#).unwrap();
        assert_eq!(drop_website_grants_at(&torn, &Mutex::new(None)), Ok(false));
        assert!(std::fs::read_to_string(&torn)
            .unwrap()
            .contains("websiteOriginGrants"));
        assert_eq!(
            drop_website_grants_at(&dir.join("missing.json"), &Mutex::new(None)),
            Ok(false)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reset_keeps_the_workspace_and_the_update_answer_only() {
        let mut settings = AppSettings {
            workspace_root: Some("/Users/x/Kookaburra Cut".into()),
            update_check_consent: Some(false),
            last_project: Some("ws:product-tour".into()),
            last_update_check_ms: Some(9),
            disable_hardware_video: true,
            clip_cache_cap_gb: Some(5),
            publisher: Some(PublisherProfile {
                name: "Someone".into(),
                ..Default::default()
            }),
            ..AppSettings::default()
        };
        settings.last_opened.insert("product-tour".into(), 1);
        settings.trusted_projects.insert(
            "product-tour".into(),
            TrustRecord {
                scenes_fingerprint: "f".into(),
                path: "/w/product-tour".into(),
                allowed_at_ms: 1,
            },
        );
        settings
            .agent_files
            .insert("/w/product-tour".into(), AgentFilesRecord::default());
        let fresh = serde_json::to_value(AppSettings {
            workspace_root: settings.workspace_root.clone(),
            update_check_consent: Some(false),
            ..AppSettings::default()
        })
        .unwrap();
        assert_eq!(
            serde_json::to_value(cleared_settings(&settings)).unwrap(),
            fresh
        );
    }

    #[test]
    fn a_session_waits_for_a_swept_clean_reviewed_folder() {
        let mut settings = AppSettings::default();
        let blocked = |settings: &AppSettings, present: &[String]| {
            agent_files_block(settings.agent_files.get("/w/p"), present)
        };
        assert!(blocked(&settings, &[]).unwrap().contains("finished checking"), "no record");

        note_agent_sweep(&mut settings, "/w/p", &sweep_of(&["AGENTS.md → NOTES.md"], Some("disk full")), &stamp_opts());
        assert!(!settings.agent_files["/w/p"].swept, "a failed first sweep stays a first open");
        assert!(blocked(&settings, &[]).unwrap().contains("finished checking"));

        note_agent_sweep(&mut settings, "/w/p", &sweep_of(&["AGENTS.md → NOTES.md"], None), &stamp_opts());
        let record = &settings.agent_files["/w/p"];
        assert!(record.swept);
        assert_eq!(record.unreviewed, vec!["AGENTS.md → NOTES.md"], "the same line once");
        assert!(blocked(&settings, &[]).unwrap().contains("what moved"));

        settings.agent_files.get_mut("/w/p").unwrap().unreviewed.clear();
        assert_eq!(blocked(&settings, &[]), None);
        let held = blocked(&settings, &[".mcp.json".to_owned()]).unwrap();
        assert!(held.contains(".mcp.json") && held.contains("Move or delete"), "{held}");
    }

    #[test]
    fn a_folder_replaced_at_a_checked_path_is_checked_as_new() {
        let dir = scratch_dir().join("product-tour");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("CLAUDE.md"), "# Mine\n\nKeep scenes short.\n").unwrap();
        let mut record = AgentFilesRecord {
            swept: true,
            claude_md: root_claude_md(&dir).map(|(hash, _)| hash),
            folder_created_ns: folder_created_ns(&dir),
            ..AgentFilesRecord::default()
        };
        assert!(record.folder_created_ns.is_some());
        let seen = |dir: &Path, record: &AgentFilesRecord| {
            agent_files_seen(
                Some(record),
                folder_created_ns(dir),
                root_claude_md(dir).as_ref(),
            )
        };
        assert_eq!(
            seen(&dir, &record),
            (false, false),
            "the same folder, unchanged"
        );

        std::fs::write(dir.join("CLAUDE.md"), "# Mine\n\nKeep scenes shorter.\n").unwrap();
        assert_eq!(
            seen(&dir, &record),
            (false, true),
            "an edit in place is shown again, not moved"
        );
        std::fs::write(
            dir.join("CLAUDE.md"),
            crate::kit::render_claude_md("Product tour"),
        )
        .unwrap();
        assert_eq!(
            seen(&dir, &record),
            (false, false),
            "a shipped default steers nothing"
        );

        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("project.json"), "{}").unwrap();
        std::fs::write(dir.join("CLAUDE.md"), "# Mine\n\nKeep scenes short.\n").unwrap();
        assert_eq!(
            seen(&dir, &record),
            (true, false),
            "same path and text, another folder"
        );
        crate::kit::sweep_agent_files(&dir, true);
        assert!(std::fs::read_to_string(dir.join("NOTES.md"))
            .unwrap()
            .contains("Keep scenes short."));
        assert!(!dir.join("CLAUDE.md").exists());

        record.folder_created_ns = None;
        assert!(
            !seen(&dir, &record).0,
            "a record from before this check adopts the folder"
        );
        assert_eq!(agent_files_seen(None, None, None), (true, false));
    }

    #[test]
    fn a_changed_claude_md_reads_as_changed_on_the_review_sheet() {
        let body = agent_files_sheet_body(&[CLAUDE_MD_CHANGED.into()], "~/w/p");
        assert!(
            body.contains("changed since Kookaburra Cut last checked"),
            "{body}"
        );
        assert!(!body.contains("moved them"), "{body}");
        let both = agent_files_sheet_body(
            &["AGENTS.md → NOTES.md".into(), CLAUDE_MD_CHANGED.into()],
            "~/w/p",
        );
        assert!(
            both.contains("• AGENTS.md → NOTES.md") && both.contains("changed since"),
            "{both}"
        );
        assert!(!both.contains(&format!("• {CLAUDE_MD_CHANGED}")), "{both}");
    }

    #[test]
    fn the_history_sheet_names_each_file_and_the_one_next_step() {
        let committed = committed_sheet_body(
            &[".claude/settings.json".into(), "AGENTS.md".into()],
            false,
            "~/w/p",
        );
        assert!(
            committed.contains("• .claude/settings.json\n• AGENTS.md"),
            "{committed}"
        );
        assert!(
            committed.contains("Save the checked files to the history"),
            "{committed}"
        );
        assert!(!committed.contains("one-off"), "{committed}");
        let after_update = committed_sheet_body(&[".claude/settings.json".into()], true, "~/w/p");
        assert!(
            after_update.contains("This is a one-off after updating"),
            "{after_update}"
        );
    }

    #[test]
    fn a_new_stamp_keeps_the_one_it_replaces_as_earlier_and_stays_capped() {
        let mut record = AgentFilesRecord::default();
        record.note_stamp(vec!["a".into(), "b".into()]);
        record.note_stamp(vec!["b".into(), "c".into()]);
        assert_eq!(record.stamp, ["b", "c"]);
        assert_eq!(record.stamped_before, ["a"]);
        record.note_stamp(vec!["b".into(), "c".into()]);
        assert_eq!(
            record.stamped_before,
            ["a"],
            "an unchanged stamp adds nothing"
        );
        record.stamped_before = (0..STAMPED_BEFORE_CAP).map(|n| n.to_string()).collect();
        record.note_stamp(vec!["d".into()]);
        assert_eq!(record.stamped_before.len(), STAMPED_BEFORE_CAP);
        assert_eq!(record.stamped_before.last().map(String::as_str), Some("c"));
        assert_eq!(record.stamped_before.first().map(String::as_str), Some("2"));
    }

    #[test]
    fn forgetting_a_folder_forgets_its_agent_file_record() {
        let root = scratch_dir();
        let mine = root.join("product-tour");
        let other = root.join("other");
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let mut settings = AppSettings::default();
        for dir in [&mine, &other] {
            settings.agent_files.insert(
                dir.to_string_lossy().into_owned(),
                AgentFilesRecord {
                    swept: true,
                    ..Default::default()
                },
            );
        }
        forget_stored_at(&mut settings, &Landing::new(std::slice::from_ref(&mine)));
        assert!(!settings.agent_files.contains_key(&*mine.to_string_lossy()));
        assert!(settings.agent_files.contains_key(&*other.to_string_lossy()));
    }

    #[test]
    fn a_new_workspace_folder_is_private_and_an_existing_one_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let parent = scratch_dir();
        let made = parent.join("nested").join("Kookaburra Cut");
        ensure_layout(&made).unwrap();
        assert_eq!(mode(&made), 0o700);
        assert!(made.join(STATE_DIR_NAME).join("cache").is_dir());
        let kept = parent.join("Existing");
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o755)).unwrap();
        ensure_layout(&kept).unwrap();
        assert_eq!(mode(&kept), 0o755);
    }

    #[test]
    fn a_hook_moved_on_the_first_open_is_on_the_review_sheet() {
        let dir = std::env::temp_dir().join(format!("kookaburra-review-hook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("project.json"), "{}").unwrap();
        crate::history::init_repo(&dir, "chore: create project").unwrap();
        std::fs::create_dir_all(dir.join(".git/hooks")).unwrap();
        std::fs::write(dir.join(".git/hooks/pre-commit"), "#!/bin/sh\n").unwrap();
        let key = dir.to_string_lossy().into_owned();
        let mut settings = AppSettings::default();
        note_agent_sweep(&mut settings, &key, &crate::kit::sweep_agent_files(&dir, true), &stamp_opts());
        let line = ".git/hooks/pre-commit → .git/hooks.moved-aside/pre-commit";
        let record = &settings.agent_files[&key];
        assert_eq!(record.unreviewed, vec![line]);
        let present = crate::kit::foreign_agent_files(&dir);
        assert!(present.is_empty(), "{present:?}");
        assert!(agent_files_block(Some(record), &present).unwrap().contains("what moved"));
        let body = agent_files_sheet_body(&record.unreviewed, "~/w/p");
        assert!(body.contains(&format!("• {line}")), "{body}");
        assert!(body.contains("move one back into .git/hooks"), "{body}");
        assert!(!agent_files_sheet_body(&["AGENTS.md → NOTES.md".into()], "~/w/p").contains("hooks"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_review_record_follows_a_workspace_move_at_a_path_boundary() {
        let mut settings = AppSettings::default();
        settings.agent_files.insert("/old/root/p".into(), AgentFilesRecord::default());
        settings.agent_files.insert("/old/root copy/p".into(), AgentFilesRecord::default());
        retarget_trust(&mut settings, Path::new("/old/root"), Path::new("/new/root"));
        assert!(settings.agent_files.contains_key("/new/root/p"));
        assert!(settings.agent_files.contains_key("/old/root copy/p"));
    }

    use super::*;

    fn settings_scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("kookaburra-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("settings.json")
    }

    #[test]
    fn a_duplicate_skips_exports_app_state_and_kb_state() {
        for name in ["exports", ".kookaburra", ".kb"] {
            assert!(duplicate_skips(std::ffi::OsStr::new(name)), "{name}");
        }
        for name in [
            "scenes",
            "assets",
            "edits",
            "project.json",
            ".claude",
            "kb",
            ".kbx",
        ] {
            assert!(!duplicate_skips(std::ffi::OsStr::new(name)), "{name}");
        }
    }

    #[test]
    fn settings_land_whole_and_leave_no_temp_file() {
        let path = settings_scratch("atomic");
        let cache = Mutex::new(None);
        update_settings_at(&path, &cache, |s| {
            s.workspace_root = Some("/tmp/ws".into());
        })
        .unwrap();
        let dir = path.parent().unwrap();
        assert!(!dir.join("settings.json.tmp").exists());
        assert_eq!(
            read_settings_file(&path).workspace_root.as_deref(),
            Some("/tmp/ws")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn two_edits_keep_both_changes_on_disk_and_in_the_cache() {
        let path = settings_scratch("both");
        let cache = Mutex::new(None);
        update_settings_at(&path, &cache, |s| s.lag_warning = Some("strict".into())).unwrap();
        update_settings_at(&path, &cache, |s| s.disable_hardware_video = true).unwrap();
        let on_disk = read_settings_file(&path);
        assert_eq!(on_disk.lag_warning.as_deref(), Some("strict"));
        assert!(on_disk.disable_hardware_video);
        let cached = cache.lock().unwrap();
        let cached = cached.as_ref().unwrap();
        assert_eq!(cached.lag_warning.as_deref(), Some("strict"));
        assert!(cached.disable_hardware_video);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_cold_cache_edits_what_is_on_disk() {
        let path = settings_scratch("cold");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let existing = AppSettings {
            workspace_root: Some("/tmp/existing".into()),
            ..Default::default()
        };
        std::fs::write(&path, serde_json::to_string(&existing).unwrap()).unwrap();
        let cache = Mutex::new(None);
        let seen = update_settings_at(&path, &cache, |s| s.workspace_root.clone()).unwrap();
        assert_eq!(seen.as_deref(), Some("/tmp/existing"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_torn_file_still_reads_as_first_run() {
        let path = settings_scratch("torn");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"workspaceRoot":"/tmp/half"#).unwrap();
        assert!(read_settings_file(&path).workspace_root.is_none());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_older_file_with_a_retired_skipped_version_keeps_its_settings_and_drops_it_on_save() {
        let path = settings_scratch("retired");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"workspaceRoot":"/tmp/ws","updateCheckConsent":true,"lastUpdateCheckMs":1,"lastOfferedVersion":"0.2.0"}"#,
        )
        .unwrap();
        let loaded = read_settings_file(&path);
        assert_eq!(loaded.workspace_root.as_deref(), Some("/tmp/ws"));
        assert_eq!(loaded.update_check_consent, Some(true));
        update_settings_at(&path, &Mutex::new(None), |s| s.lag_warning = None).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("lastOfferedVersion"), "{saved}");
        assert!(saved.contains("lastUpdateCheckMs"), "{saved}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn opening_poster_frame_defaults_on_and_round_trips_the_opt_out() {
        let defaults: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(!defaults.disable_opening_poster_frame);

        let disabled = AppSettings {
            disable_opening_poster_frame: true,
            ..Default::default()
        };
        let saved = serde_json::to_string(&disabled).unwrap();
        let loaded: AppSettings = serde_json::from_str(&saved).unwrap();
        assert!(loaded.disable_opening_poster_frame);
    }

    #[test]
    fn slugify_flattens_names() {
        assert_eq!(slugify("My Launch Video"), "my-launch-video");
        assert_eq!(slugify("  Q3 — Update!  "), "q3-update");
        assert_eq!(slugify("---"), "");
        assert_eq!(slugify("Ünïcode Née"), "n-code-n-e");
    }

    #[test]
    fn root_under_adopts_a_folder_already_named_for_the_workspace() {
        assert_eq!(
            root_under(PathBuf::from("/Users/x/Desktop/Vids")),
            PathBuf::from("/Users/x/Desktop/Vids/Kookaburra Cut")
        );
        assert_eq!(
            root_under(PathBuf::from("/Users/x/Kookaburra Cut")),
            PathBuf::from("/Users/x/Kookaburra Cut")
        );
    }

    #[test]
    fn a_move_refuses_the_cases_that_would_lose_work() {
        let base = scratch_dir();
        let from = base.join("Kookaburra Cut");
        std::fs::create_dir_all(from.join("my-video")).unwrap();

        assert!(check_move(&from, &base.join("elsewhere")).is_ok());
        // Already there, including the path that only differs by a symlinked prefix.
        assert!(check_move(&from, &from).is_err());
        // Into itself: the move would consume its own source.
        assert!(check_move(&from, &from.join("nested")).is_err());
        // A destination holding someone else's work is never merged into.
        let occupied = base.join("occupied");
        std::fs::create_dir_all(occupied.join("their-video")).unwrap();
        assert!(check_move(&from, &occupied).is_err());
        // An empty folder is a fine destination; only content refuses.
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(check_move(&from, &empty).is_ok());
        // A workspace that has been moved or deleted behind our back.
        assert!(check_move(&base.join("gone"), &base.join("elsewhere")).is_err());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_move_takes_the_work_and_leaves_the_transient_trees() {
        let base = scratch_dir();
        let from = base.join("Kookaburra Cut");
        let to = base.join("moved/Kookaburra Cut");
        std::fs::create_dir_all(from.join("my-video/scenes")).unwrap();
        std::fs::write(from.join("my-video/project.json"), r#"{"id":"my-video"}"#).unwrap();
        std::fs::create_dir_all(from.join("fonts")).unwrap();
        std::fs::write(from.join("fonts/fonts.json"), "{}").unwrap();
        let state = from.join(STATE_DIR_NAME);
        std::fs::create_dir_all(state.join("snapshots")).unwrap();
        std::fs::write(state.join("snapshots/one.png"), "snap").unwrap();
        std::fs::create_dir_all(state.join(crate::pack::limits::STAGING_DIR)).unwrap();
        std::fs::create_dir_all(state.join(crate::pack::limits::BACKUP_DIR)).unwrap();

        perform_move(&from, &to).unwrap();

        assert!(!from.exists());
        assert_eq!(
            std::fs::read_to_string(to.join("my-video/project.json")).unwrap(),
            r#"{"id":"my-video"}"#
        );
        assert_eq!(
            std::fs::read_to_string(to.join(STATE_DIR_NAME).join("snapshots/one.png")).unwrap(),
            "snap"
        );
        assert!(to.join("fonts/fonts.json").is_file());
        assert!(!to
            .join(STATE_DIR_NAME)
            .join(crate::pack::limits::STAGING_DIR)
            .exists());
        assert!(!to
            .join(STATE_DIR_NAME)
            .join(crate::pack::limits::BACKUP_DIR)
            .exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// `rename` on a symlinked root moves the link and leaves every byte behind, while reporting success.
    #[test]
    fn a_linked_workspace_is_refused_rather_than_relinked() {
        let base = scratch_dir();
        let real = base.join("on-the-external-disk");
        let link = base.join("Kookaburra Cut");
        std::fs::create_dir_all(real.join("my-video")).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let error = check_move(&link, &base.join("elsewhere")).unwrap_err();
        assert!(error.contains("linked folder"), "{error}");
        // The folder it points at is a fine thing to move.
        assert!(check_move(&real, &base.join("elsewhere")).is_ok());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// A link is neither followed (one pointing at an ancestor never terminates) nor recreated (the copy would carry a reach outside the project along): the copy stops and names it.
    #[test]
    fn copying_refuses_symlinks() {
        let base = scratch_dir();
        let from = base.join("from");
        let to = base.join("to");
        std::fs::create_dir_all(from.join("assets")).unwrap();
        std::fs::write(from.join("assets/real.mp4"), "bytes").unwrap();
        std::os::unix::fs::symlink(base.join("elsewhere"), from.join("assets/out")).unwrap();

        let err = copy_dir_recursive(&from, &to).unwrap_err();
        assert!(
            err.contains("assets/out") && err.contains("symbolic link"),
            "{err}"
        );
        assert!(std::fs::symlink_metadata(to.join("assets/out")).is_err());

        std::fs::remove_file(from.join("assets/out")).unwrap();
        copy_dir_recursive(&from, &to).unwrap();
        assert_eq!(
            std::fs::read_to_string(to.join("assets/real.mp4")).unwrap(),
            "bytes"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_move_carries_trust_grants_across() {
        let mut settings = AppSettings {
            trusted_projects: HashMap::from([
                (
                    "mine".to_string(),
                    TrustRecord {
                        scenes_fingerprint: "abc".into(),
                        path: "/Users/x/Desktop/Vids/Kookaburra Cut/mine".into(),
                        allowed_at_ms: 1,
                    },
                ),
                (
                    "elsewhere".to_string(),
                    TrustRecord {
                        scenes_fingerprint: "def".into(),
                        path: "/Users/x/Other/elsewhere".into(),
                        allowed_at_ms: 2,
                    },
                ),
                (
                    "sibling".to_string(),
                    TrustRecord {
                        scenes_fingerprint: "ghi".into(),
                        path: "/Users/x/Desktop/Vids/Kookaburra Cut copy/sibling".into(),
                        allowed_at_ms: 3,
                    },
                ),
            ]),
            ..Default::default()
        };
        retarget_trust(
            &mut settings,
            Path::new("/Users/x/Desktop/Vids/Kookaburra Cut"),
            Path::new("/Users/x/Kookaburra Cut"),
        );

        assert_eq!(
            settings.trusted_projects["mine"].path,
            "/Users/x/Kookaburra Cut/mine"
        );
        // A grant for a project outside the workspace is not ours to rewrite.
        assert_eq!(
            settings.trusted_projects["elsewhere"].path,
            "/Users/x/Other/elsewhere"
        );
        // Nor one whose folder merely starts with the same characters.
        assert_eq!(
            settings.trusted_projects["sibling"].path,
            "/Users/x/Desktop/Vids/Kookaburra Cut copy/sibling"
        );
    }

    #[test]
    fn the_app_s_own_workspace_folders_are_reserved_slugs() {
        for name in [
            "themes",
            "fonts",
            "gradients",
            "export-presets",
            "objects",
            "screenshots",
            "templates",
            "presets",
        ] {
            assert!(reject_reserved_slug(name).is_err(), "{name} was allowed");
        }
        for name in ["Themes", "PRESETS", "_bridge", "_Autorun"] {
            assert!(reject_reserved_slug(name).is_err(), "{name} was allowed");
        }
        assert!(reject_reserved_slug("my-video").is_ok());
        // The library dirs are the pair that must never drift out of the guard.
        assert!(RESERVED_SLUGS.contains(&crate::library::TEMPLATES_DIR_NAME));
        assert!(RESERVED_SLUGS.contains(&crate::library::PRESETS_DIR_NAME));
    }

    #[test]
    fn project_ids_resolve_to_one_tree_each_and_never_escape() {
        assert_eq!(
            parse_project_id("launch-2026").unwrap(),
            (ProjectScope::Workspace, "launch-2026")
        );
        assert_eq!(
            parse_project_id("ws-template:my-launch").unwrap(),
            (ProjectScope::UserTemplate, "my-launch")
        );
        assert_eq!(
            parse_project_id("ws-preset:stat-hero").unwrap(),
            (ProjectScope::UserPreset, "stat-hero")
        );
        // Bundled scopes resolve in every build; only WRITING them is dev-gated.
        assert_eq!(
            parse_project_id("template:blank").unwrap(),
            (ProjectScope::BundledTemplate, "blank")
        );
        assert_eq!(
            parse_project_id("preset:stat-hero").unwrap(),
            (ProjectScope::BundledPreset, "stat-hero")
        );
        for scope in [
            ProjectScope::Workspace,
            ProjectScope::UserTemplate,
            ProjectScope::UserPreset,
        ] {
            assert!(scope_writable(scope));
        }
        assert_eq!(
            scope_writable(ProjectScope::BundledTemplate),
            cfg!(debug_assertions)
        );
        assert_eq!(
            scope_writable(ProjectScope::BundledPreset),
            cfg!(debug_assertions)
        );
        // Every escape shape is refused, scoped or bare.
        for id in [
            "ws-template:../themes",
            "ws-preset:a/b",
            "ws-template:.hidden",
            "ws-template:",
            "..",
            "a/b",
            "",
            "ws:launch",
            "nonsense:launch",
        ] {
            assert!(parse_project_id(id).is_err(), "{id} was allowed");
        }
    }

    #[test]
    fn a_template_id_picks_the_users_library_or_the_bundled_tree() {
        let workspace = PathBuf::from("/ws/templates");
        let bundled = PathBuf::from("/app/projects");
        assert_eq!(
            template_source("blank", &workspace, &bundled).unwrap(),
            bundled.join("blank")
        );
        assert_eq!(
            template_source("ws:my-launch", &workspace, &bundled).unwrap(),
            workspace.join("my-launch")
        );
        for id in ["ws:../themes", "ws:", "../projects", "ws:a/b"] {
            assert!(
                template_source(id, &workspace, &bundled).is_err(),
                "{id} was allowed"
            );
        }
    }

    #[test]
    fn scoped_cache_keys_do_not_collide_with_workspace_slugs() {
        assert_eq!(project_cache_key("launch").unwrap(), "launch");
        assert_eq!(
            project_cache_key("ws-preset:stat-hero").unwrap(),
            "ws-preset@stat-hero"
        );
        assert_ne!(
            project_cache_key("ws-preset:stat-hero").unwrap(),
            project_cache_key("ws-preset-stat-hero").unwrap()
        );
        assert!(project_cache_key("../escape").is_err());
        assert!(project_cache_key("unknown:escape").is_err());
    }

    #[test]
    fn bundled_asset_scope_includes_new_and_existing_emoji_caches_only_under_the_item() {
        let root = scratch_dir();
        let item = root.join("titleicon");
        std::fs::create_dir_all(&item).unwrap();
        let assets = bundled_project_assets_path(&root, "titleicon").unwrap();
        assert_eq!(assets, item.canonicalize().unwrap().join("assets"));
        assert!(!assets.exists());
        let cache = assets.join(".emoji-cache");
        std::fs::create_dir_all(&cache).unwrap();
        let raster = cache.join("1f680@320.png");
        std::fs::write(&raster, b"frozen emoji").unwrap();
        assert_eq!(
            bundled_project_assets_path(&root, "titleicon").unwrap(),
            assets
        );
        assert!(raster.starts_with(&assets));
        assert!(!item.join("project.json").starts_with(&assets));
        assert!(!root.join("other/assets/image.png").starts_with(&assets));
        assert!(bundled_project_assets_path(&root, "../titleicon").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn bundled_asset_scope_refuses_item_and_asset_directory_symlinks() {
        use std::os::unix::fs::symlink;
        let root = scratch_dir();
        let outside = scratch_dir();
        std::fs::create_dir_all(outside.join("assets")).unwrap();
        symlink(&outside, root.join("titleicon")).unwrap();
        assert!(bundled_project_assets_path(&root, "titleicon").is_err());
        std::fs::remove_file(root.join("titleicon")).unwrap();
        std::fs::create_dir_all(root.join("titleicon")).unwrap();
        symlink(outside.join("assets"), root.join("titleicon/assets")).unwrap();
        assert!(bundled_project_assets_path(&root, "titleicon").is_err());
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn only_presets_require_exactly_one_scene() {
        for id in ["preset:hero", "ws-preset:hero"] {
            assert!(require_multiple_scenes(id).is_err());
            assert!(validate_scene_count(id, 0).is_err());
            assert!(validate_scene_count(id, 1).is_ok());
            assert!(validate_scene_count(id, 2).is_err());
        }
        for id in ["hero", "template:hero", "ws-template:hero"] {
            assert!(require_multiple_scenes(id).is_ok());
            assert!(validate_scene_count(id, 2).is_ok());
        }
        assert!(validate_scene_count("ws-preset:../escape", 1).is_err());
    }

    #[test]
    fn library_snapshots_update_the_item_poster_and_never_a_bundled_tree() {
        let root = scratch_dir();
        for (scope, folder) in [("ws-template", "templates"), ("ws-preset", "presets")] {
            let project = root.join(folder).join("hero");
            std::fs::create_dir_all(&project).unwrap();
            std::fs::write(project.join(MANIFEST_FILENAME), "{}").unwrap();
            assert_eq!(
                snapshot_target(&root, None, &format!("{scope}:hero")).unwrap(),
                project.join("poster.png")
            );
            assert!(snapshot_target(&root, None, &format!("{scope}:missing")).is_err());
        }
        assert_eq!(
            snapshot_target(&root, None, "hero").unwrap(),
            snapshot_file(&root, "hero")
        );
        for id in ["template:hero", "preset:hero", "ws-preset:../hero"] {
            assert!(snapshot_target(&root, None, id).is_err());
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn bundled_preset_snapshots_require_a_dev_root_and_both_manifests() {
        let root = scratch_dir();
        let presets = root.join("checkout/presets");
        let project = presets.join("hero");
        std::fs::create_dir_all(&project).unwrap();
        assert!(snapshot_target(&root, Some(&presets), "preset:hero").is_err());
        std::fs::write(project.join(MANIFEST_FILENAME), "{}").unwrap();
        assert!(snapshot_target(&root, Some(&presets), "preset:hero").is_err());
        std::fs::write(project.join(crate::library::PRESET_MANIFEST), "{}").unwrap();
        assert_eq!(
            snapshot_target(&root, Some(&presets), "preset:hero").unwrap(),
            project.canonicalize().unwrap().join("poster.png")
        );
        assert!(snapshot_target(&root, None, "preset:hero").is_err());
        for id in [
            "template:hero",
            "preset:../hero",
            "preset:hero/nested",
            "unknown:hero",
        ] {
            assert!(snapshot_target(&root, Some(&presets), id).is_err());
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg(unix)]
    fn bundled_preset_snapshots_reject_symlinked_libraries_and_items() {
        let root = scratch_dir();
        let presets = root.join("checkout/presets");
        let outside = root.join("outside");
        std::fs::create_dir_all(&presets).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join(MANIFEST_FILENAME), "{}").unwrap();
        std::fs::write(outside.join(crate::library::PRESET_MANIFEST), "{}").unwrap();
        std::os::unix::fs::symlink(&outside, presets.join("hero")).unwrap();
        assert!(snapshot_target(&root, Some(&presets), "preset:hero").is_err());
        let other_checkout = root.join("other-checkout");
        std::fs::create_dir_all(&other_checkout).unwrap();
        let linked_presets = other_checkout.join("presets");
        std::os::unix::fs::symlink(&presets, &linked_presets).unwrap();
        assert!(snapshot_target(&root, Some(&linked_presets), "preset:hero").is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg(unix)]
    fn workspace_preset_snapshots_reject_symlinked_libraries_and_items() {
        let root = scratch_dir();
        let workspace = root.join("workspace");
        let outside = root.join("outside");
        std::fs::create_dir_all(workspace.join("presets")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join(MANIFEST_FILENAME), "{}").unwrap();
        std::os::unix::fs::symlink(&outside, workspace.join("presets/hero")).unwrap();
        assert!(snapshot_target(&workspace, None, "ws-preset:hero").is_err());
        let other_workspace = root.join("other-workspace");
        std::fs::create_dir_all(&other_workspace).unwrap();
        std::os::unix::fs::symlink(workspace.join("presets"), other_workspace.join("presets"))
            .unwrap();
        assert!(snapshot_target(&other_workspace, None, "ws-preset:hero").is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn snapshot_write_metadata_uses_the_frontend_field_names() {
        let result = SnapshotWritten {
            path: "/checkout/presets/hero/poster.png".into(),
            mtime_ms: Some(42),
        };
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            serde_json::json!({ "path": "/checkout/presets/hero/poster.png", "mtimeMs": 42 })
        );
    }

    #[test]
    fn scoped_library_loads_use_the_current_catalogue_name_without_rewriting_the_project() {
        let root = scratch_dir();
        let original = r#"{"name":"Original project","scenes":[{"file":"scenes/hero.tsx"}],"future":{"keep":true}}"#;
        let project_path = root.join(MANIFEST_FILENAME);
        std::fs::write(&project_path, original).unwrap();
        for (marker, scopes) in [
            (
                crate::library::TEMPLATE_MANIFEST,
                [ProjectScope::UserTemplate, ProjectScope::BundledTemplate],
            ),
            (
                crate::library::PRESET_MANIFEST,
                [ProjectScope::UserPreset, ProjectScope::BundledPreset],
            ),
        ] {
            for name in ["Renamed library item", "Improved library item"] {
                std::fs::write(
                    root.join(marker),
                    serde_json::json!({ "name": name }).to_string(),
                )
                .unwrap();
                for scope in scopes {
                    let text = project_manifest_for_loading(&root, scope).unwrap();
                    let loaded: serde_json::Value = serde_json::from_str(&text).unwrap();
                    assert_eq!(loaded["name"], name);
                    assert_eq!(loaded["future"]["keep"], true);
                    assert_eq!(loaded["scenes"][0]["file"], "scenes/hero.tsx");
                }
            }
            assert_eq!(
                project_manifest_for_loading(&root, ProjectScope::Workspace).unwrap(),
                original
            );
            assert_eq!(std::fs::read_to_string(&project_path).unwrap(), original);
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn validate_slug_rejects_escapes() {
        assert!(validate_slug("my-video").is_ok());
        assert!(validate_slug("").is_err());
        assert!(validate_slug(".kookaburra").is_err());
        assert!(validate_slug("a/b").is_err());
        assert!(validate_slug("..").is_err());
    }

    // A unique scratch dir under the OS temp root (avoids a tempfile dev-dependency).
    fn scratch_dir() -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "kc-confine-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A scratch project whose manifest, sidecar and scene module name the given assets.
    fn sample_naming_project(manifest: &[&str], sidecar: &[&str], module: &[&str]) -> PathBuf {
        let dir = scratch_dir();
        let audio = manifest
            .first()
            .map(|rel| format!(r#","audio":{{"file":"{rel}"}}"#))
            .unwrap_or_default();
        std::fs::write(
            dir.join(MANIFEST_FILENAME),
            format!(
                r#"{{"id":"p","name":"P","themeId":"t","scenes":[{{"file":"scenes/01-a.tsx","durationMs":1000}}]{audio}}}"#
            ),
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("scenes")).unwrap();
        let media: Vec<String> = sidecar
            .iter()
            .map(|rel| format!(r#"{{"src":"{rel}"}}"#))
            .collect();
        std::fs::write(
            dir.join("scenes/01-a.json"),
            format!(r#"{{"version":1,"media":[{}]}}"#, media.join(",")),
        )
        .unwrap();
        let shots: Vec<String> = module
            .iter()
            .map(|rel| format!(r#"<Shot src="{rel}" />"#))
            .collect();
        std::fs::write(dir.join("scenes/01-a.tsx"), shots.join("\n")).unwrap();
        dir
    }

    #[test]
    fn copy_missing_sample_assets_is_idempotent_and_never_clobbers() {
        let source = scratch_dir();
        std::fs::write(source.join("sample-phone-recording.mp4"), b"video-bytes").unwrap();
        std::fs::write(source.join("app-icon.png"), b"icon-bytes").unwrap();
        let project = sample_naming_project(
            &["assets/sample-phone-recording.mp4"],
            &["assets/sample-laptop-recording.mp4"],
            &[],
        );
        let dest = project.join("assets");

        copy_missing_sample_assets(&source, &project).unwrap();
        assert_eq!(
            std::fs::read(dest.join("sample-phone-recording.mp4")).unwrap(),
            b"video-bytes"
        );
        assert_eq!(
            std::fs::read(dest.join("app-icon.png")).unwrap(),
            b"icon-bytes"
        );

        // A project's own same-named file survives a later backfill.
        std::fs::write(dest.join("app-icon.png"), b"user-file").unwrap();
        copy_missing_sample_assets(&source, &project).unwrap();
        assert_eq!(
            std::fs::read(dest.join("app-icon.png")).unwrap(),
            b"user-file"
        );

        // A named sample the pool doesn't hold is skipped, not an error.
        assert!(!dest.join("sample-laptop-recording.mp4").exists());

        let _ = std::fs::remove_dir_all(&source);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn pool_seeding_enumerates_media_and_skips_notes() {
        let source = scratch_dir();
        std::fs::write(source.join("README.md"), b"notes").unwrap();
        std::fs::write(source.join(".DS_Store"), b"junk").unwrap();
        std::fs::write(source.join("home-light-sample.jpg"), b"jpg").unwrap();
        std::fs::write(source.join("app-icon.png"), b"png").unwrap();
        let project = sample_naming_project(&[], &["assets/home-light-sample.jpg"], &[]);
        let dest = project.join("assets");
        copy_missing_sample_assets(&source, &project).unwrap();
        assert!(dest.join("home-light-sample.jpg").is_file());
        assert!(dest.join("app-icon.png").is_file());
        assert!(!dest.join("README.md").exists());
        assert!(!dest.join(".DS_Store").exists());
        assert_eq!(
            pool_sample_names(&source),
            vec![
                "app-icon.png".to_string(),
                "home-light-sample.jpg".to_string()
            ]
        );
        let _ = std::fs::remove_dir_all(&source);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn seeding_copies_only_the_samples_a_project_names() {
        let source = scratch_dir();
        for name in [
            "app-icon.png",
            "first-sample.mp4",
            "second-sample.jpg",
            "third-sample.jpg",
            "unnamed-sample.mp4",
        ] {
            std::fs::write(source.join(name), name.as_bytes()).unwrap();
        }
        let project = sample_naming_project(
            &["assets/first-sample.mp4"],
            &["assets/second-sample.jpg"],
            &["assets/third-sample.jpg"],
        );
        copy_missing_sample_assets(&source, &project).unwrap();
        let mut seeded: Vec<String> = std::fs::read_dir(project.join("assets"))
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(str::to_owned))
            .collect();
        seeded.sort();
        assert_eq!(
            seeded,
            [
                "app-icon.png",
                "first-sample.mp4",
                "second-sample.jpg",
                "third-sample.jpg"
            ]
        );
        let _ = std::fs::remove_dir_all(&source);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn a_named_sample_comes_back_and_an_unnamed_one_stays_deleted() {
        let source = scratch_dir();
        std::fs::write(source.join("named-sample.jpg"), b"named").unwrap();
        std::fs::write(source.join("unnamed-sample.jpg"), b"unnamed").unwrap();
        let project = sample_naming_project(&[], &["assets/named-sample.jpg"], &[]);
        let dest = project.join("assets");
        // A project made before seeding followed references holds the whole pool.
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("unnamed-sample.jpg"), b"unnamed").unwrap();

        copy_missing_sample_assets(&source, &project).unwrap();
        assert!(dest.join("named-sample.jpg").is_file());
        assert!(
            dest.join("unnamed-sample.jpg").is_file(),
            "an existing copy is never removed"
        );

        std::fs::remove_file(dest.join("named-sample.jpg")).unwrap();
        std::fs::remove_file(dest.join("unnamed-sample.jpg")).unwrap();
        copy_missing_sample_assets(&source, &project).unwrap();
        assert!(dest.join("named-sample.jpg").is_file());
        assert!(!dest.join("unnamed-sample.jpg").exists());
        let _ = std::fs::remove_dir_all(&source);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn a_created_projects_first_commit_holds_what_its_first_load_restores() {
        let source = scratch_dir();
        std::fs::write(source.join("named-sample.jpg"), b"named").unwrap();
        let project = sample_naming_project(&[], &["assets/named-sample.jpg"], &[]);
        seed_created_project(&source, &project).unwrap();
        crate::history::init_repo(&project, "chore: create project").unwrap();

        copy_missing_sample_assets(&source, &project).unwrap();
        let status = std::process::Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&project)
            .output()
            .unwrap();
        assert!(status.status.success());
        assert_eq!(String::from_utf8_lossy(&status.stdout), "");
        let _ = std::fs::remove_dir_all(&source);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn a_create_whose_seeding_fails_says_so_and_frees_the_name() {
        let source = scratch_dir();
        std::fs::write(source.join("named-sample.jpg"), b"named").unwrap();
        let project = sample_naming_project(&[], &["assets/named-sample.jpg"], &[]);
        std::fs::write(project.join("assets"), b"not a folder").unwrap();
        let error = seed_created_project(&source, &project).unwrap_err();
        assert!(error.contains("sample media"), "{error}");
        assert!(!project.join(MANIFEST_FILENAME).exists());
        let _ = std::fs::remove_dir_all(&source);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn the_backfilled_samples_are_left_out_of_the_unused_sweep() {
        let source = scratch_dir();
        std::fs::write(source.join("home-light-sample.jpg"), b"jpg").unwrap();
        std::fs::write(source.join("README.md"), b"notes").unwrap();
        let pool = pool_sample_names(&source);
        assert!(pool.contains(&"home-light-sample.jpg".to_string()));
        // The seeded screenshots are only written at creation, so deleting one sticks.
        assert!(!pool.contains(&"sample-screenshot-1.jpg".to_string()));
        assert!(!pool.contains(&"README.md".to_string()));
        let _ = std::fs::remove_dir_all(&source);
    }

    #[test]
    fn require_template_needs_a_readable_declaration() {
        let root = scratch_dir();
        let fixture = root.join("transition-spike");
        std::fs::create_dir_all(&fixture).unwrap();
        std::fs::write(fixture.join(MANIFEST_FILENAME), b"{}").unwrap();
        // A spike carries a project manifest but declares no template, so it is not creatable from.
        assert!(require_template(&fixture, "transition-spike").is_err());
        assert!(require_template(&root.join("missing"), "missing").is_err());

        let template = root.join("blank");
        std::fs::create_dir_all(&template).unwrap();
        std::fs::write(template.join(MANIFEST_FILENAME), b"{}").unwrap();
        std::fs::write(template.join(TEMPLATE_FILENAME), b"not json").unwrap();
        assert!(require_template(&template, "blank").is_err());
        std::fs::write(template.join(TEMPLATE_FILENAME), br#"{"version":1}"#).unwrap();
        assert!(require_template(&template, "blank").is_ok());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn scene_thumb_stamps_move_per_scene_not_per_project() {
        let project = scratch_dir();
        let scenes = project.join("scenes");
        std::fs::create_dir_all(&scenes).unwrap();
        std::fs::write(scenes.join("01-intro.tsx"), b"intro").unwrap();
        std::fs::write(scenes.join("01-intro.json"), b"{}").unwrap();
        std::fs::write(scenes.join("02-outro.tsx"), b"outro").unwrap();

        let before = scene_source_stamps(&project);
        assert_eq!(before.len(), 2);
        assert!(before.contains_key("01-intro"));

        // Adding a scene leaves every existing stamp alone (project.json is deliberately not hashed).
        std::fs::write(project.join(MANIFEST_FILENAME), b"{}").unwrap();
        std::fs::write(scenes.join("03-new.tsx"), b"new").unwrap();
        let added = scene_source_stamps(&project);
        assert_eq!(added["01-intro"], before["01-intro"]);
        assert_eq!(added["02-outro"], before["02-outro"]);
        assert_eq!(added.len(), 3);

        // Editing a sidecar moves only that scene's stamp.
        std::fs::write(scenes.join("01-intro.json"), b"{\"name\":\"Intro\"}").unwrap();
        let edited = scene_source_stamps(&project);
        assert_ne!(edited["01-intro"], before["01-intro"]);
        assert_eq!(edited["02-outro"], before["02-outro"]);

        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn a_scene_stamp_separates_its_module_from_its_sidecar() {
        let project = scratch_dir();
        let scenes = project.join("scenes");
        std::fs::create_dir_all(&scenes).unwrap();
        std::fs::write(scenes.join("a.tsx"), b"ab").unwrap();
        std::fs::write(scenes.join("a.json"), b"c").unwrap();
        let split_one = scene_source_stamp(&scenes, "a");
        std::fs::write(scenes.join("a.tsx"), b"a").unwrap();
        std::fs::write(scenes.join("a.json"), b"bc").unwrap();
        assert_ne!(split_one, scene_source_stamp(&scenes, "a"));

        // A missing sidecar reads as empty, so writing an empty one is not a change.
        std::fs::write(scenes.join("b.tsx"), b"a").unwrap();
        let bare = scene_source_stamp(&scenes, "b");
        std::fs::write(scenes.join("b.json"), b"").unwrap();
        assert_eq!(bare, scene_source_stamp(&scenes, "b"));

        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn media_sort_orders_by_added_and_sinks_seeded() {
        let project = scratch_dir();
        let assets = project.join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        for name in ["alpha.png", "beta.png", "sample.png"] {
            std::fs::write(assets.join(name), b"x").unwrap();
        }
        // Two files pinned ancient with distinct indices; beta keeps its fresh creation time.
        touch_ancient(&assets.join("sample.png"), 0);
        touch_ancient(&assets.join("alpha.png"), 5);
        let mut files = vec![
            "assets/alpha.png".to_string(),
            "assets/beta.png".to_string(),
            "assets/sample.png".to_string(),
        ];
        sort_media_by_added(&project, &mut files);
        assert_eq!(
            files,
            ["assets/beta.png", "assets/alpha.png", "assets/sample.png"]
        );
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn confine_to_roots_contains_and_rejects() {
        let root = scratch_dir();
        let outside = scratch_dir();
        std::fs::write(root.join("clip.mp4"), b"x").unwrap();
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join("assets/nested.mp4"), b"x").unwrap();
        std::fs::write(outside.join("secret.pdf"), b"x").unwrap();
        let roots = [root.clone()];

        // Inside the root (direct + nested) resolves and canonicalises.
        assert!(confine_to_roots(root.join("clip.mp4").to_str().unwrap(), &roots).is_ok());
        assert!(confine_to_roots(root.join("assets/nested.mp4").to_str().unwrap(), &roots).is_ok());

        // A `..` escape to a real file outside the root is rejected.
        let escape = root
            .join("../")
            .join(outside.file_name().unwrap())
            .join("secret.pdf");
        assert!(confine_to_roots(escape.to_str().unwrap(), &roots).is_err());
        // A file plainly outside every root is rejected.
        assert!(confine_to_roots(outside.join("secret.pdf").to_str().unwrap(), &roots).is_err());
        // A non-existent path and an empty root list are rejected.
        assert!(confine_to_roots(root.join("missing.mp4").to_str().unwrap(), &roots).is_err());
        assert!(confine_to_roots(root.join("clip.mp4").to_str().unwrap(), &[]).is_err());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    fn consent_project(dir: &Path) {
        std::fs::write(dir.join("project.json"), b"{\"name\":\"Demo\"}").unwrap();
        std::fs::create_dir_all(dir.join("scenes")).unwrap();
        std::fs::write(dir.join("scenes/intro.tsx"), b"export default 1;").unwrap();
        std::fs::write(dir.join("scenes/intro.json"), b"{\"version\":1}").unwrap();
    }

    #[test]
    fn the_source_stamp_tracks_source_changes() {
        let dir = scratch_dir();
        consent_project(&dir);
        let before = source_change_stamp(&dir);
        assert_eq!(before, source_change_stamp(&dir));
        std::fs::write(dir.join("scenes/intro.tsx"), b"export default 12;").unwrap();
        assert_ne!(before, source_change_stamp(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_trust_fingerprint_is_content_so_a_touch_r_rewrite_re_asks() {
        let dir = scratch_dir();
        consent_project(&dir);
        let scene = dir.join("scenes/intro.tsx");
        let before = trust_fingerprint(&dir);
        assert_eq!(before, trust_fingerprint(&dir));
        // Same size, same mtime put back (`touch -r`), different bytes: the stat stamp cannot tell, the content hash can.
        let mtime = std::fs::metadata(&scene).unwrap().modified().unwrap();
        std::fs::write(&scene, b"export default 2;").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&scene)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        assert_eq!(
            std::fs::metadata(&scene).unwrap().modified().unwrap(),
            mtime,
            "the test needs the mtime restored"
        );
        assert_ne!(before, trust_fingerprint(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_trust_fingerprint_covers_agent_configuration_and_skips_dot_files_and_assets() {
        let dir = scratch_dir();
        consent_project(&dir);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        let base = trust_fingerprint(&dir);
        std::fs::write(dir.join("CLAUDE.md"), b"# Rules").unwrap();
        let with_claude_md = trust_fingerprint(&dir);
        assert_ne!(base, with_claude_md);
        std::fs::create_dir_all(dir.join(".claude")).unwrap();
        std::fs::write(dir.join(".claude/settings.json"), b"{\"hooks\":{}}").unwrap();
        let with_settings = trust_fingerprint(&dir);
        assert_ne!(with_claude_md, with_settings);
        // Finder metadata inside scenes/ and anything under assets/ are not consent.
        std::fs::write(dir.join("scenes/.DS_Store"), b"finder").unwrap();
        std::fs::write(dir.join("assets/shot.png"), b"png").unwrap();
        assert_eq!(with_settings, trust_fingerprint(&dir));
        // A sidecar edit is.
        std::fs::write(dir.join("scenes/intro.json"), b"{\"version\":2}").unwrap();
        assert_ne!(with_settings, trust_fingerprint(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_trust_nonce_is_single_use_slug_bound_and_time_limited() {
        let mut pending = HashMap::new();
        let now = Instant::now();
        let nonce = issue_trust_nonce(&mut pending, "demo", "fp-1", now);
        assert_eq!(nonce.len(), 64);
        assert_eq!(
            consume_trust_nonce(&mut pending, &nonce, "other", now).unwrap_err(),
            "that consent was given for another project"
        );
        // The failed redeem consumed it: nothing is redeemable twice.
        assert_eq!(
            consume_trust_nonce(&mut pending, &nonce, "demo", now).unwrap_err(),
            "trust can only be granted from the consent sheet"
        );
        let nonce = issue_trust_nonce(&mut pending, "demo", "fp-1", now);
        assert_eq!(
            consume_trust_nonce(&mut pending, &nonce, "demo", now).unwrap(),
            "fp-1"
        );
        let stale = issue_trust_nonce(&mut pending, "demo", "fp-1", now);
        let later = now + TRUST_NONCE_TTL + Duration::from_secs(1);
        assert!(consume_trust_nonce(&mut pending, &stale, "demo", later).is_err());
        // A value that was never issued: a real nonce with one character changed.
        let issued = issue_trust_nonce(&mut pending, "demo", "fp-1", now);
        let forged: String = issued
            .chars()
            .enumerate()
            .map(|(i, c)| {
                if i == 0 {
                    if c == '0' {
                        '1'
                    } else {
                        '0'
                    }
                } else {
                    c
                }
            })
            .collect();
        assert!(
            consume_trust_nonce(&mut pending, &forged, "demo", now).is_err(),
            "a made-up nonce never redeems"
        );
        // Issuing sweeps expired entries.
        let old = issue_trust_nonce(&mut pending, "demo", "fp-1", now);
        issue_trust_nonce(&mut pending, "demo", "fp-2", later);
        assert!(!pending.contains_key(&old));
    }

    #[test]
    fn only_a_release_autorun_grant_stays_out_of_settings() {
        assert!(grant_lasts_only_this_session(false, true));
        assert!(!grant_lasts_only_this_session(true, true));
        assert!(!grant_lasts_only_this_session(false, false));
        assert!(!grant_lasts_only_this_session(true, false));
    }

    #[test]
    fn a_folder_replaced_while_closed_asks_again_in_the_same_launch() {
        let dir = PathBuf::from("/ws/demo");
        let record = TrustRecord {
            scenes_fingerprint: "fp-allowed".into(),
            path: dir.to_string_lossy().into_owned(),
            allowed_at_ms: 0,
        };
        let (mut open, mut session) = (None, HashSet::new());
        leave_open_project(&mut open, &mut session, Some("demo"));
        assert_eq!(
            session_trust_decision(Some(&record), &dir, "fp-allowed", &mut session, "demo"),
            SessionTrust::Pass
        );
        leave_open_project(&mut open, &mut session, Some("demo"));
        assert_eq!(
            session_trust_decision(Some(&record), &dir, "fp-edited", &mut session, "demo"),
            SessionTrust::Restamp
        );
        leave_open_project(&mut open, &mut session, None);
        assert_eq!(
            session_trust_decision(
                Some(&record),
                &dir,
                "fp-someone-elses",
                &mut session,
                "demo"
            ),
            SessionTrust::Ask
        );
        leave_open_project(&mut open, &mut session, Some("demo"));
        assert_eq!(
            session_trust_decision(Some(&record), &dir, "fp-allowed", &mut session, "demo"),
            SessionTrust::Pass
        );
        leave_open_project(&mut open, &mut session, Some("other"));
        assert_eq!(
            session_trust_decision(
                Some(&record),
                &dir,
                "fp-someone-elses",
                &mut session,
                "demo"
            ),
            SessionTrust::Ask
        );
        // An allow given while another project was open (a scene copied from it) is not carried in.
        session.insert("demo".into());
        leave_open_project(&mut open, &mut session, Some("demo"));
        assert_eq!(
            session_trust_decision(
                Some(&record),
                &dir,
                "fp-someone-elses",
                &mut session,
                "demo"
            ),
            SessionTrust::Ask
        );
    }

    #[test]
    fn a_landing_folder_forgets_its_grants_under_any_spelling() {
        let root = scratch_dir();
        let mine = root.join("product-tour");
        let other = root.join("other");
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let record = |dir: &Path| TrustRecord {
            scenes_fingerprint: "fp".into(),
            path: dir.to_string_lossy().into_owned(),
            allowed_at_ms: 0,
        };
        let mut settings = AppSettings::default();
        settings
            .trusted_projects
            .insert("product-tour".into(), record(&mine));
        settings
            .trusted_projects
            .insert("other".into(), record(&other));
        let key = |dir: &Path| dir.canonicalize().unwrap().to_string_lossy().into_owned();
        settings
            .agent_files
            .insert(key(&mine), AgentFilesRecord::default());
        settings
            .agent_files
            .insert(key(&other), AgentFilesRecord::default());
        let mut session = HashSet::from(["product-tour".to_owned(), "other".to_owned()]);

        let landing = Landing::new(&[root.join("Product-Tour")]);
        forget_session_at(&mut session, &landing, |id| Some(root.join(id)));
        forget_stored_at(&mut settings, &landing);

        assert_eq!(session, HashSet::from(["other".to_owned()]));
        assert_eq!(
            settings.trusted_projects.keys().collect::<Vec<_>>(),
            vec!["other"]
        );
        assert_eq!(
            settings.agent_files.keys().collect::<Vec<_>>(),
            vec![&key(&other)]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pack_landing_asks_even_when_its_stored_grant_survives() {
        let dir = Path::new("/Users/x/Kookaburra Cut/demo");
        let stale = TrustRecord {
            scenes_fingerprint: "fp-1".to_owned(),
            path: dir.to_string_lossy().into_owned(),
            allowed_at_ms: 1,
        };
        let mut session = HashSet::from(["demo".to_owned(), "other".to_owned()]);
        // The session allow goes first; the settings write that follows may fail.
        forget_session_at(&mut session, &Landing::new(&[dir.to_path_buf()]), |id| {
            Some(dir.with_file_name(id))
        });
        assert_eq!(
            session_trust_decision(Some(&stale), dir, "fp-2", &mut session, "demo"),
            SessionTrust::Ask
        );
        assert_eq!(
            session_trust_decision(None, dir, "fp-2", &mut session, "demo"),
            SessionTrust::Ask
        );
        assert_eq!(session, ["other".to_owned()].into());
    }

    #[test]
    fn forget_in_settings_drops_the_projects_records_with_its_allow() {
        let root = scratch_dir();
        let mine = root.join("product-tour");
        let moved = root.join("product-tour-old");
        let other = root.join("other");
        for dir in [&mine, &other] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let mut settings = AppSettings::default();
        settings.trusted_projects.insert(
            "product-tour".into(),
            TrustRecord {
                scenes_fingerprint: "fp".into(),
                path: moved.to_string_lossy().into_owned(),
                allowed_at_ms: 0,
            },
        );
        let key = |dir: &Path| dir.canonicalize().unwrap().to_string_lossy().into_owned();
        for folder in [key(&mine), moved.to_string_lossy().into_owned(), key(&other)] {
            settings
                .agent_files
                .insert(folder, AgentFilesRecord::default());
        }

        let landing = Landing::new(&[mine.clone(), moved.clone()]);
        forget_one_stored(&mut settings, "product-tour", &landing);

        assert!(settings.trusted_projects.is_empty());
        assert_eq!(
            settings.agent_files.keys().collect::<Vec<_>>(),
            vec![&key(&other)]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn forget_in_settings_drops_the_session_allow_even_when_the_write_fails() {
        let dir = Path::new("/Users/x/Kookaburra Cut/demo");
        let shared = Mutex::new(HashSet::from(["demo".to_owned(), "other".to_owned()]));
        let failed = drop_session_then(&shared, "demo", || Err::<(), _>("disk full".to_owned()));
        assert_eq!(failed, Err("disk full".to_owned()));
        let mut session = shared.into_inner().unwrap();
        assert_eq!(
            session_trust_decision(None, dir, "fp-2", &mut session, "demo"),
            SessionTrust::Ask
        );
        assert_eq!(session, ["other".to_owned()].into());
    }

    #[test]
    fn edits_in_an_allowed_session_re_stamp_and_everything_else_asks() {
        let dir = PathBuf::from("/ws/demo");
        let record = TrustRecord {
            scenes_fingerprint: "fp-1".into(),
            path: dir.to_string_lossy().into_owned(),
            allowed_at_ms: 0,
        };
        let mut session = HashSet::new();
        // Content changed while the project was closed: this session never allowed it, so it asks.
        assert_eq!(
            session_trust_decision(Some(&record), &dir, "fp-2", &mut session, "demo"),
            SessionTrust::Ask
        );
        assert!(session.is_empty());
        // A matching grant passes and makes the slug this session's.
        assert_eq!(
            session_trust_decision(Some(&record), &dir, "fp-1", &mut session, "demo"),
            SessionTrust::Pass
        );
        // Now an edit landing while open re-stamps instead of asking.
        assert_eq!(
            session_trust_decision(Some(&record), &dir, "fp-2", &mut session, "demo"),
            SessionTrust::Restamp
        );
        // Never for another slug, a missing grant, or a grant for another path.
        assert_eq!(
            session_trust_decision(Some(&record), &dir, "fp-2", &mut session, "other"),
            SessionTrust::Ask
        );
        assert_eq!(
            session_trust_decision(None, &dir, "fp-1", &mut session, "demo"),
            SessionTrust::Ask
        );
        assert_eq!(
            session_trust_decision(
                Some(&record),
                Path::new("/elsewhere/demo"),
                "fp-1",
                &mut session,
                "demo"
            ),
            SessionTrust::Ask
        );
    }

    #[test]
    fn the_consent_sheet_name_is_flattened_capped_and_falls_back_to_the_slug() {
        let dir = scratch_dir();
        consent_project(&dir);
        assert_eq!(consent_project_name(&dir, "demo"), "Demo");
        std::fs::write(
            dir.join("project.json"),
            format!(
                "{{\"name\":\"Allow\\u001b]52;c;x\\u0007 \\n  this {}\"}}",
                "x".repeat(100)
            )
            .as_bytes(),
        )
        .unwrap();
        let name = consent_project_name(&dir, "demo");
        assert!(!name.chars().any(char::is_control), "{name:?}");
        assert!(name.starts_with("Allow ]52;c;x this "), "{name:?}");
        assert!(
            name.ends_with('…') && name.chars().count() <= 81,
            "{name:?}"
        );
        std::fs::write(dir.join("project.json"), b"{}").unwrap();
        assert_eq!(consent_project_name(&dir, "demo"), "demo");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_bundled_sources_copy_without_a_grant() {
        for id in ["template:launch", "preset:stat-hero"] {
            assert!(
                !copy_source_needs_grant(&parse_project_id(id).unwrap().0),
                "{id}"
            );
        }
        for id in ["demo", "ws-template:mine", "ws-preset:mine"] {
            assert!(
                copy_source_needs_grant(&parse_project_id(id).unwrap().0),
                "{id}"
            );
        }
    }

    #[test]
    fn trust_record_matches_requires_path_and_fingerprint() {
        let dir = PathBuf::from("/ws/demo");
        let record = TrustRecord {
            scenes_fingerprint: "abc".into(),
            path: dir.to_string_lossy().into_owned(),
            allowed_at_ms: 0,
        };
        assert!(trust_record_matches(&record, &dir, "abc"));
        // Changed sources or a different workspace root both invalidate the grant.
        assert!(!trust_record_matches(&record, &dir, "def"));
        assert!(!trust_record_matches(
            &record,
            &PathBuf::from("/other/demo"),
            "abc"
        ));
    }

    #[test]
    fn asset_stamps_skip_dot_names_and_cover_every_loadable_extension() {
        let dir = scratch_dir();
        let assets = dir.join("assets");
        for rel in [
            ".emoji-cache/1f600.png",
            ".kc-render/stage.mp4",
            ".originals/rec.mov",
            "sub/.hidden.png",
            "notes.txt",
            "rec.timing.json",
            "_meta.json",
            "clip.mp4.kbtmp",
            "a.png",
            "b.gif",
            "c.mov",
            "studio.hdr",
            "grade.cube",
            "song.mp3",
            "sub/d.webp",
        ] {
            let path = assets.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, rel.as_bytes()).unwrap();
        }
        std::fs::write(assets.join(".DS_Store"), b"x").unwrap();
        let listed = asset_stamps_in(&dir);
        let rels: Vec<&str> = listed.assets.iter().map(|a| a.rel.as_str()).collect();
        assert_eq!(
            rels,
            [
                "assets/a.png",
                "assets/b.gif",
                "assets/c.mov",
                "assets/grade.cube",
                "assets/song.mp3",
                "assets/studio.hdr",
                "assets/sub/d.webp",
            ]
        );
        let a = &listed.assets[0];
        assert_eq!(a.size, "a.png".len() as u64);
        assert!(a.mtime_ns.parse::<u128>().unwrap() > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_asset_stamp_moves_on_an_in_place_replace_and_ignores_dot_names() {
        let dir = scratch_dir();
        let assets = dir.join("assets");
        std::fs::create_dir_all(assets.join(".kc-render")).unwrap();
        std::fs::write(assets.join("shot.png"), b"one").unwrap();
        let before = asset_stamps_in(&dir).stamp;
        assert_eq!(before, asset_stamps_in(&dir).stamp);
        std::fs::write(assets.join(".kc-render/stage.png"), b"staging").unwrap();
        std::fs::write(assets.join(".hidden.png"), b"hidden").unwrap();
        assert_eq!(before, asset_stamps_in(&dir).stamp);
        std::fs::write(assets.join("shot.png"), b"two!").unwrap();
        assert_ne!(before, asset_stamps_in(&dir).stamp);
        // The trust fingerprint never sees assets.
        let trust = trust_fingerprint(&dir);
        std::fs::write(assets.join("shot.png"), b"three").unwrap();
        assert_eq!(trust, trust_fingerprint(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn collect_files_skips_dot_files_as_well_as_dot_folders() {
        let dir = scratch_dir();
        let assets = dir.join("assets");
        std::fs::create_dir_all(assets.join(".emoji-cache")).unwrap();
        std::fs::create_dir_all(assets.join("shots")).unwrap();
        for rel in [
            "shown.png",
            ".hidden.png",
            ".emoji-cache/1f600.png",
            "shots/inner.png",
            "shots/.inner.png",
        ] {
            std::fs::write(assets.join(rel), b"x").unwrap();
        }
        assert_eq!(
            list_by_extension_in(&dir, IMAGE_EXTENSIONS).unwrap(),
            ["assets/shots/inner.png", "assets/shown.png"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
