//! Non-destructive mini video editor: an edit is a JSON document under a project's `edits/` folder describing trim/reorder/retime of clips cut from `assets/` source videos and still images (never modified), edited in a second Tauri window (label `editor`); the flatten render defaults to VideoToolbox decode + `h264_videotoolbox` at a generous bitrate (retrying once with the old `libx264 -crf 18 -preset veryfast` lane on failure) and is NOT part of the byte-identical export path, but re-entering as a `VideoClip` source deterministically re-extracts to a CFR-60 PNG sequence, so a rendered edit still passes `Verify ×2`. The same app-free cores (`write_doc_checked`, `render_doc`, `validate_doc`) back the headless `edit` CLI (cli.rs), so an agent's edit saves and renders exactly like the editor's.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

use crate::edit_masks;
use crate::live_edits;
use crate::media;
use crate::tools;
use crate::workspace::{self, SettingsState};

/// What a source is: a video with a span, or a still image whose clips are all holds. Absent in documents written before images were editable, so it defaults to video.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EditSourceKind {
    #[default]
    Video,
    Image,
}

/// A source video or still image referenced by an edit (read-only; identified by `id`, located by `rel`). Images probe as 0 fps / 0 ms.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditSource {
    pub id: String,
    pub rel: String,
    #[serde(default)]
    pub kind: EditSourceKind,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration_ms: u64,
    /// Resolved absolute path, filled in server-side before a render. Never persisted.
    #[serde(skip)]
    pub abs: String,
}

/// One clip on the single video track: a `[inMs, outMs)` slice of `sourceId`, retimed by `speed`, positioned at `startMs` on the timeline. A freeze frame carries `holdMs`: the source frame at `inMs` (== `outMs`) held for that long.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditClip {
    pub id: String,
    pub source_id: String,
    pub in_ms: u64,
    pub out_ms: u64,
    pub speed: f64,
    pub start_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_ms: Option<u64>,
    /// Static crop `[x, y, w, h]` normalised 0..1 across the SOURCE frame (even pixels), letterboxed into the output; absent = the whole frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<[f64; 4]>,
    /// Keyed zoom (never beside `crop`): the framing glides between keys and holds outside them; keys that never move render exactly like `crop`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom: Option<EditZoom>,
}

/// How the glide from a zoom key to the next one eases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EditZoomEase {
    Linear,
    Smooth,
}

/// One zoom key: the framing at a clip-local OUTPUT moment.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditZoomKey {
    /// Clip-local output ms on the output frame grid; a split or trim can leave a key before the clip's start or past its end.
    pub t_ms: i64,
    /// `[x, y, w, h]` normalised 0..1 across the SOURCE frame at the output's shape (even pixels).
    pub rect: [f64; 4],
    /// Absent = linear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease: Option<EditZoomEase>,
}

/// A clip's zoom keys, sorted by time, one per output frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditZoom {
    pub keys: Vec<EditZoomKey>,
}

/// Output geometry, taken from the first source when the edit is created, editable later.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditSettings {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

/// A tap highlight: a glow-dot animation composited over the render at a source moment. Anchored in SOURCE time so it survives re-slicing; a duplicated segment shows it in each copy.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditTap {
    pub id: String,
    pub source_id: String,
    pub source_ms: u64,
    /// Normalised 0..1 across the SOURCE video frame.
    pub pos: [f64; 2],
}

/// How a mask covers its box: an opaque fill, a gaussian blur or a mosaic.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EditMaskStyle {
    #[default]
    Solid,
    Blur,
    Pixelate,
}

/// One mask keyframe: the box at a source moment.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditMaskKey {
    pub source_ms: u64,
    /// `[x, y, w, h]` normalised 0..1 across the SOURCE frame.
    pub rect: [f64; 4],
}

/// A privacy mask: a box that hides part of a source over a source span `[startMs, endMs)`, gliding linearly between keys (held before the first and after the last). Applied to the source before it is cut into clips, so every clip, speed and freeze of that span inherits it. A still image's mask ignores the span and uses its first key.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditMask {
    pub id: String,
    pub source_id: String,
    #[serde(default)]
    pub style: EditMaskStyle,
    /// 0..1 across the blur/pixelate range above its safe floor; absent = the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strength: Option<f64>,
    /// Solid fill as `#rrggbb`; absent = black.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default)]
    pub start_ms: u64,
    #[serde(default)]
    pub end_ms: u64,
    /// Source ms the mask fades in over from `startMs` and out over before `endMs` (sum <= the span); absent = a hard edge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out_ms: Option<u64>,
    pub keys: Vec<EditMaskKey>,
}

/// The full edit document (`<project>/edits/<name>.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditDoc {
    pub version: u32,
    pub name: String,
    pub sources: Vec<EditSource>,
    pub settings: EditSettings,
    pub clips: Vec<EditClip>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taps: Vec<EditTap>,
    /// Tap style (shape) id; absent = the default (first) style.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap_style: Option<String>,
    /// Tap colour id; absent = the default (first) colour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap_color: Option<String>,
    /// Tap size multiplier on the default dot size; absent = 1.25.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap_size: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub masks: Vec<EditMask>,
    /// The side-by-side reference pairing (scene matching); editor convenience, never read by renders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<EditReference>,
}

/// A remembered reference video for side-by-side matching: another scene video shown in a read-only pane, its playhead offset in output ms (negative = the reference runs early).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditReference {
    pub rel: String,
    #[serde(default)]
    pub offset_ms: i64,
}

/// Which edit the editor window should open; stored in managed state and read by the editor on boot (`get_editor_target`) rather than smuggled through a URL query.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditTarget {
    pub slug: String,
    pub name: String,
    /// Absolute project folder, the editor builds `/@fs` source URLs from it (dev).
    pub path: String,
    /// The originating source video (project-relative); lets the editor recreate the document from scratch when `edit.json` is corrupt (`reset_edit`).
    pub source_rel: String,
    /// The scene the edit was opened from; feeds the reference dropdown's media inventory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene_index: Option<usize>,
}

/// The pending editor target (set just before the window opens / is refocused).
#[derive(Default)]
pub struct EditorState(pub Mutex<Option<EditTarget>>);

/// Determinate render progress, streamed to the editor over an ipc `Channel`.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderProgress {
    frame: u32,
    total: u32,
}

const EDIT_VERSION: u32 = 1;
/// A masked edit saves as this version, so an older app (which drops unknown fields on autosave) refuses it instead of silently unmasking the next render.
pub(crate) const EDIT_VERSION_MASKS: u32 = 2;
/// A cropped or zoomed edit saves as this version: an older app would render the whole frame and show what the crop hides.
pub(crate) const EDIT_VERSION_CROP: u32 = 3;
pub(crate) const EDIT_VERSION_READ_MAX: u32 = 3;

/// A core failure carrying the CLI's machine code (`invalid`, `missing`, `ffmpeg`, ...); the Tauri commands surface only the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CoreError {
    pub code: &'static str,
    pub message: String,
}

impl CoreError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<CoreError> for String {
    fn from(error: CoreError) -> String {
        error.message
    }
}

/// The version a document is written as: the lowest one that still carries everything in it.
pub(crate) fn doc_version(doc: &EditDoc) -> u32 {
    if doc
        .clips
        .iter()
        .any(|c| c.crop.is_some() || c.zoom.is_some())
    {
        EDIT_VERSION_CROP
    } else if doc.masks.is_empty() {
        EDIT_VERSION
    } else {
        EDIT_VERSION_MASKS
    }
}

fn edits_dir(project: &Path) -> std::path::PathBuf {
    project.join("edits")
}

pub(crate) fn edit_path(project: &Path, name: &str) -> std::path::PathBuf {
    edits_dir(project).join(format!("{name}.json"))
}

pub(crate) fn edit_rel(name: &str) -> String {
    format!("edits/{name}.json")
}

/// The exact bytes an edit is written as: stamped with the lowest version that carries everything in it, pretty JSON and one trailing newline.
pub(crate) fn doc_bytes(doc: &EditDoc) -> Result<Vec<u8>, String> {
    let mut stamped = doc.clone();
    stamped.version = doc_version(doc);
    let text = serde_json::to_string_pretty(&stamped).map_err(|e| e.to_string())?;
    Ok((text + "\n").into_bytes())
}

/// The one writer of `edits/<name>.json` (editor and CLI): atomic, so a crash mid-save can never corrupt the document, and refused when `base` (a content hash, or `absent`) no longer describes the file; no base writes unconditionally.
pub(crate) fn write_doc_checked(
    project: &Path,
    name: &str,
    doc: &EditDoc,
    base: Option<&str>,
) -> Result<live_edits::LandedWrite, String> {
    let rel = edit_rel(name);
    let bytes = doc_bytes(doc)?;
    live_edits::write_bytes_checked(&edit_path(project, name), &rel, &bytes, base).map_err(|e| {
        if e.starts_with(live_edits::CONFLICT_PREFIX) {
            format!(
                "{} {rel} changed outside the editor",
                live_edits::CONFLICT_PREFIX
            )
        } else {
            e
        }
    })
}

/// Editor tap preferences remembered per project (`<slug>/edits/_tap_prefs.json`): the last saved style/colour/size seeds the next new edit. Editor convenience only, never part of the deterministic project schema.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct TapPrefs {
    #[serde(skip_serializing_if = "Option::is_none")]
    tap_style: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tap_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tap_size: Option<f64>,
}

fn tap_prefs_path(project: &Path) -> std::path::PathBuf {
    edits_dir(project).join("_tap_prefs.json")
}

/// Missing or corrupt prefs read as empty; they are a convenience, never an error.
fn read_tap_prefs(project: &Path) -> TapPrefs {
    std::fs::read_to_string(tap_prefs_path(project))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Best-effort atomic write on every save carrying tap fields; a prefs failure never fails the save. Merges per field: a doc that never touched a field must not wipe another edit's saved preference.
pub(crate) fn write_tap_prefs(project: &Path, doc: &EditDoc) {
    if doc.tap_style.is_none() && doc.tap_color.is_none() && doc.tap_size.is_none() {
        return;
    }
    let mut prefs = read_tap_prefs(project);
    if doc.tap_style.is_some() {
        prefs.tap_style = doc.tap_style.clone();
    }
    if doc.tap_color.is_some() {
        prefs.tap_color = doc.tap_color.clone();
    }
    if doc.tap_size.is_some() {
        prefs.tap_size = doc.tap_size;
    }
    let path = tap_prefs_path(project);
    let Some(dir) = path.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let Ok(text) = serde_json::to_string_pretty(&prefs) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, text + "\n").is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn read_doc(path: &Path) -> Result<EditDoc, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("reading edit at {}: {e}", path.display()))?;
    parse_doc(&text)
}

fn parse_doc(text: &str) -> Result<EditDoc, String> {
    parse_doc_coded(text).map_err(String::from)
}

/// Parse with serde's strictness (a fractional or negative ms is corrupt), refusing versions this build cannot read.
pub(crate) fn parse_doc_coded(text: &str) -> Result<EditDoc, CoreError> {
    let doc: EditDoc = serde_json::from_str(text)
        .map_err(|e| CoreError::new("corrupt", format!("edit is corrupt: {e}")))?;
    if doc.version > EDIT_VERSION_READ_MAX {
        return Err(CoreError::new(
            "version",
            format!(
                "this edit uses document version {} and needs a newer Kookaburra Cut",
                doc.version
            ),
        ));
    }
    Ok(doc)
}

/// An edit's on-disk bytes, parsed, with their content hash: what a render or a checked save is based on.
pub(crate) fn load_doc_bytes(
    project: &Path,
    name: &str,
) -> Result<(EditDoc, Vec<u8>, String), CoreError> {
    let path = edit_path(project, name);
    let bytes = std::fs::read(&path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            CoreError::new(
                "missing",
                format!("no edit named {name}: {} does not exist", edit_rel(name)),
            )
        } else {
            CoreError::new("corrupt", format!("reading {}: {e}", path.display()))
        }
    })?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| CoreError::new("corrupt", "edit is corrupt: not UTF-8 text"))?;
    let doc = parse_doc_coded(text)?;
    let hash = live_edits::content_hash(&bytes);
    Ok((doc, bytes, hash))
}

/// Open the editor window for `(slug, name)`, retargeting and focusing it if it already exists, otherwise creating it; the `editor` label picks up `capabilities/editor.json` at runtime, so Rust-side creation needs no create-window capability on the main window.
fn open_editor_window(app: &AppHandle, target: &EditTarget) -> Result<(), String> {
    // The editor window never loads a manifest, so its asset reach is set here, on every target.
    crate::asset_reach::open_project(app, "editor", Path::new(&target.path));
    if let Some(win) = app.get_webview_window("editor") {
        let _ = win.set_title(&format!("Kookaburra Cut — {}", target.name));
        let _ = win.emit("kookaburra://editor-target", target.clone());
        win.set_focus().map_err(|e| e.to_string())?;
        return Ok(());
    }
    let builder = WebviewWindowBuilder::new(app, "editor", WebviewUrl::App("editor.html".into()))
        .title(format!("Kookaburra Cut — {}", target.name))
        .inner_size(1200.0, 800.0)
        .min_inner_size(900.0, 600.0)
        .theme(Some(tauri::Theme::Dark))
        // --surface-window; the NSWindow layer of the anti-flash work.
        .background_color(tauri::window::Color(0x0E, 0x11, 0x13, 0xFF))
        // HTML5 drag-and-drop (media panel → timeline) only works with Tauri's native drag-drop interception OFF; editor window only, the MAIN window keeps native drag-anywhere file import (tauri://drag-drop).
        .disable_drag_drop_handler();
    // Overlay titlebar chrome, matching the main window's config (tauri.conf.json: titleBarStyle Overlay, hiddenTitle, trafficLightPosition 12,20).
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(tauri::LogicalPosition::new(12.0, 20.0));
    let window = builder.build().map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    crate::deflash_webview(&window);
    #[cfg(not(target_os = "macos"))]
    let _ = window;
    Ok(())
}

/// Create (or re-open) an edit for `source_rel` and open the editor window on it; the edit name is the slugified source stem, so re-editing the same clip reopens the same document.
#[tauri::command]
pub async fn open_edit(
    app: AppHandle,
    settings: State<'_, SettingsState>,
    editor: State<'_, EditorState>,
    slug: String,
    source_rel: String,
    scene_index: Option<usize>,
) -> Result<String, String> {
    let project = workspace::project_dir_mut(&app, &settings, &slug)?;
    let source_abs = media::resolve_asset_in(&project, &source_rel)?;
    if !source_abs.is_file() {
        return Err(format!("source not found: {source_rel}"));
    }

    let name = default_edit_name(&source_abs);
    if !edit_path(&project, &name).is_file() {
        let doc = create_default_doc(&project, &name, &source_rel).await?;
        // Someone else (the CLI) creating it meanwhile is fine: open theirs.
        match write_doc_checked(&project, &name, &doc, Some(live_edits::ABSENT_BASE)) {
            Ok(_) => {}
            Err(e) if e.starts_with(live_edits::CONFLICT_PREFIX) => {}
            Err(e) => return Err(e),
        }
    }

    let target = EditTarget {
        slug: slug.clone(),
        name: name.clone(),
        path: project.to_string_lossy().into_owned(),
        source_rel: source_rel.clone(),
        scene_index,
    };
    *editor.0.lock().map_err(|_| "editor state poisoned")? = Some(target.clone());
    open_editor_window(&app, &target)?;
    Ok(name)
}

/// Default hold for a still image clip, mirroring editMath.ts `DEFAULT_HOLD_MS`.
pub(crate) const DEFAULT_IMAGE_HOLD_MS: u64 = 2000;
/// editMath.ts floors: the shortest source span a trim or split leaves, and the shortest hold.
pub(crate) const MIN_CLIP_SOURCE_MS: u64 = 100;
pub(crate) const MIN_HOLD_MS: u64 = 100;

/// The edit name a source seeds: its slugified file stem, so re-editing the same clip reopens the same document.
pub(crate) fn default_edit_name(source_abs: &Path) -> String {
    let stem = source_abs
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("edit");
    let name = workspace::slugify(stem);
    if name.is_empty() {
        "edit".into()
    } else {
        name
    }
}

/// The output rate a fresh edit adopts: the probed rate, except a variable-frame-rate source (a Simulator recording writes a frame per screen change and averages ~15 fps against 60 fps bursts) renders at 60.
pub(crate) fn edit_fps(probe: &media::ProbeInfo) -> f64 {
    if probe.vfr || probe.fps <= 0.0 {
        60.0
    } else {
        probe.fps
    }
}

/// yuv420p needs even output dimensions; a screenshot can be odd, a recording never is.
pub(crate) fn even(w: u32, h: u32) -> (u32, u32) {
    (w - w % 2, h - h % 2)
}

/// The fresh single-clip document `open_edit` seeds (and `reset_edit` and `edit create` recreate), probing with the given ffprobe; an image seeds one default-length freeze instead of a full-span clip.
pub(crate) fn create_default_doc_at(
    ffprobe: &Path,
    project: &Path,
    name: &str,
    source_rel: &str,
) -> Result<EditDoc, CoreError> {
    let source_abs =
        media::resolve_asset_in(project, source_rel).map_err(|e| CoreError::new("usage", e))?;
    if !source_abs.is_file() {
        return Err(CoreError::new(
            "missing",
            format!("source not found: {source_rel}"),
        ));
    }
    let probe =
        media::probe_media_at(ffprobe, &source_abs).map_err(|e| CoreError::new("invalid", e))?;
    default_doc(&probe, project, name, source_rel)
}

/// `create_default_doc_at` with the bundled ffprobe, off the async runtime.
async fn create_default_doc(
    project: &Path,
    name: &str,
    source_rel: &str,
) -> Result<EditDoc, String> {
    let ffprobe = tools::sidecar_path("ffprobe")?;
    let (project, name, source_rel) = (
        project.to_path_buf(),
        name.to_owned(),
        source_rel.to_owned(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        create_default_doc_at(&ffprobe, &project, &name, &source_rel)
    })
    .await
    .map_err(|e| format!("edit setup failed: {e}"))?
    .map_err(String::from)
}

fn default_doc(
    probe: &media::ProbeInfo,
    project: &Path,
    name: &str,
    source_rel: &str,
) -> Result<EditDoc, CoreError> {
    let kind = match probe.kind.as_str() {
        "video" => EditSourceKind::Video,
        "image" => EditSourceKind::Image,
        other => {
            return Err(CoreError::new(
                "invalid",
                format!("{other} files can't be edited"),
            ))
        }
    };
    let image = kind == EditSourceKind::Image;
    let (width, height) = if image {
        even(probe.width, probe.height)
    } else {
        (probe.width, probe.height)
    };
    let fps = edit_fps(probe);
    let prefs = read_tap_prefs(project);
    Ok(EditDoc {
        version: EDIT_VERSION,
        name: name.to_owned(),
        sources: vec![EditSource {
            id: "s1".into(),
            rel: source_rel.to_owned(),
            kind,
            width: probe.width,
            height: probe.height,
            fps: probe.fps,
            duration_ms: probe.duration_ms,
            abs: String::new(),
        }],
        settings: EditSettings { width, height, fps },
        clips: vec![EditClip {
            id: "c1".into(),
            source_id: "s1".into(),
            in_ms: 0,
            out_ms: probe.duration_ms,
            speed: 1.0,
            start_ms: 0,
            hold_ms: image.then_some(DEFAULT_IMAGE_HOLD_MS),
            crop: None,
            zoom: None,
        }],
        taps: Vec::new(),
        tap_style: prefs.tap_style,
        tap_color: prefs.tap_color,
        tap_size: prefs.tap_size,
        masks: Vec::new(),
        reference: None,
    })
}

/// Open the editor on an EXISTING edit by name; the media library's "Open in editor" action on a rendered `assets/<name>-edited.mp4` maps back to its document.
#[tauri::command]
pub fn open_edit_named(
    app: AppHandle,
    settings: State<'_, SettingsState>,
    editor: State<'_, EditorState>,
    slug: String,
    name: String,
    scene_index: Option<usize>,
) -> Result<String, String> {
    let project = workspace::project_dir_mut(&app, &settings, &slug)?;
    workspace::validate_slug(&name)?;
    let doc = read_doc(&edit_path(&project, &name))?;
    let source_rel = doc
        .sources
        .first()
        .map(|s| s.rel.clone())
        .unwrap_or_default();
    let target = EditTarget {
        slug: slug.clone(),
        name: name.clone(),
        path: project.to_string_lossy().into_owned(),
        source_rel,
        scene_index,
    };
    *editor.0.lock().map_err(|_| "editor state poisoned")? = Some(target.clone());
    open_editor_window(&app, &target)?;
    Ok(name)
}

/// Recovery for a corrupt/incompatible `edit.json`: keep the broken file beside it as `<name>.json.bak`, recreate the default document from the source, return it.
#[tauri::command]
pub async fn reset_edit(
    app: AppHandle,
    settings: State<'_, SettingsState>,
    slug: String,
    name: String,
    source_rel: String,
) -> Result<EditDoc, String> {
    let project = workspace::project_dir_mut(&app, &settings, &slug)?;
    workspace::validate_slug(&name)?;
    backup_doc(&project, &name);
    let doc = create_default_doc(&project, &name, &source_rel).await?;
    write_doc_checked(&project, &name, &doc, None)?;
    Ok(doc)
}

/// Move the current document aside as `<name>.json.bak` (best effort), as a reset or a forced create does.
pub(crate) fn backup_doc(project: &Path, name: &str) {
    let path = edit_path(project, name);
    if path.is_file() {
        let _ = std::fs::rename(&path, path.with_extension("json.bak"));
    }
}

/// The pending editor target (read once by the editor window on boot).
#[tauri::command]
pub fn get_editor_target(editor: State<'_, EditorState>) -> Result<Option<EditTarget>, String> {
    Ok(editor
        .0
        .lock()
        .map_err(|_| "editor state poisoned")?
        .clone())
}

/// Load an edit document (schema-validated by serde; a corrupt file returns a readable error).
#[tauri::command]
pub fn load_edit(
    app: AppHandle,
    settings: State<'_, SettingsState>,
    slug: String,
    name: String,
) -> Result<EditDoc, String> {
    let project = workspace::project_dir(&app, &settings, &slug)?;
    workspace::validate_slug(&name)?;
    read_doc(&edit_path(&project, &name))
}

/// One landed document write: its content hash and file stamp, plus the stamp it replaced, so the editor's poll adopts only its own change.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditWrite {
    pub hash: String,
    pub stamp: String,
    pub before: Option<String>,
}

/// A save is refused when the document's own `name` differs from the file it targets (a rename can never write outside its file).
pub(crate) fn check_doc_name(doc: &EditDoc, name: &str) -> Result<(), String> {
    if doc.name == name {
        Ok(())
    } else {
        Err(format!(
            "this edit is named {:?} but would be saved as {}: names must match",
            doc.name,
            edit_rel(name)
        ))
    }
}

/// Persist an edit document (autosave); the name is fixed at creation and the doc's own `name` must match. `base_hash` is the content hash the editor last read (`absent` for a new file): a stale base is refused as a conflict, and none writes unconditionally (legacy callers).
#[tauri::command]
pub fn save_edit(
    app: AppHandle,
    settings: State<'_, SettingsState>,
    slug: String,
    name: String,
    doc: EditDoc,
    base_hash: Option<String>,
) -> Result<EditWrite, String> {
    let project = workspace::project_dir_mut(&app, &settings, &slug)?;
    workspace::validate_slug(&name)?;
    check_doc_name(&doc, &name)?;
    let landed = write_doc_checked(&project, &name, &doc, base_hash.as_deref())?;
    write_tap_prefs(&project, &doc);
    Ok(EditWrite {
        hash: landed.hash,
        stamp: landed.stamp,
        before: landed.before,
    })
}

/// The last render as the editor needs it: which document bytes it rendered, when, and how long it is.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderSummary {
    pub doc_hash: String,
    pub at_ms: u64,
    pub frames: u32,
}

/// A document with the hash and stamp of the exact bytes it was parsed from, and its last canonical render.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditEntry {
    pub doc: EditDoc,
    pub hash: String,
    pub stamp: String,
    pub render: Option<RenderSummary>,
}

/// Read a document so its stamp describes the bytes parsed: a write landing mid-read is retried.
pub(crate) fn read_edit_entry(project: &Path, name: &str) -> Result<EditEntry, String> {
    let path = edit_path(project, name);
    let mut attempt = 0;
    loop {
        let before = live_edits::file_stamp(&path);
        let (doc, _, hash) = load_doc_bytes(project, name)?;
        let after = live_edits::file_stamp(&path);
        attempt += 1;
        if before == after || attempt >= 3 {
            let render = read_render_record(project, name).map(|r| RenderSummary {
                doc_hash: r.doc_hash,
                at_ms: r.at_ms,
                frames: r.frames,
            });
            return Ok(EditEntry {
                doc,
                hash,
                stamp: after.unwrap_or_default(),
                render,
            });
        }
    }
}

/// Load an edit with its content hash, file stamp and render record, the base for checked saves and live reloads.
#[tauri::command]
pub fn load_edit_entry(
    app: AppHandle,
    settings: State<'_, SettingsState>,
    slug: String,
    name: String,
) -> Result<EditEntry, String> {
    let project = workspace::project_dir(&app, &settings, &slug)?;
    workspace::validate_slug(&name)?;
    read_edit_entry(&project, &name)
}

/// File stamps of a document and its render record (None = missing), the editor's cheap change poll.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EditStamps {
    pub doc: Option<String>,
    pub render: Option<String>,
}

pub(crate) fn stamps_of(project: &Path, name: &str) -> EditStamps {
    EditStamps {
        doc: live_edits::file_stamp(&edit_path(project, name)),
        render: live_edits::file_stamp(&render_record_path(project, name)),
    }
}

#[tauri::command]
pub fn edit_stamps(
    app: AppHandle,
    settings: State<'_, SettingsState>,
    slug: String,
    name: String,
) -> Result<EditStamps, String> {
    let project = workspace::project_dir(&app, &settings, &slug)?;
    workspace::validate_slug(&name)?;
    Ok(stamps_of(&project, &name))
}

/// Names of a project's saved edits.
#[tauri::command]
pub fn list_edits(
    app: AppHandle,
    settings: State<'_, SettingsState>,
    slug: String,
) -> Result<Vec<String>, String> {
    let project = workspace::project_dir(&app, &settings, &slug)?;
    let mut names = Vec::new();
    if let Ok(read) = std::fs::read_dir(edits_dir(&project)) {
        for entry in read.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("json") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    // Leading underscore = editor sidecar (_tap_prefs), not an edit.
                    if !stem.starts_with('_') {
                        names.push(stem.to_owned());
                    }
                }
            }
        }
    }
    names.sort();
    Ok(names)
}

/// How long an image clip sits on the timeline: its hold, falling back to the default beat for a document that somehow carries none (an image has no span to fall back on).
fn image_hold_ms(clip: &EditClip) -> u64 {
    clip.hold_ms.unwrap_or(DEFAULT_IMAGE_HOLD_MS)
}

/// A clip's span on the timeline in ms, mirroring editMath.ts `clipTimelineMs`: the retimed source span, or the hold of a freeze or image clip.
fn clip_timeline_ms(clip: &EditClip, image: bool) -> f64 {
    if image {
        return image_hold_ms(clip) as f64;
    }
    match clip.hold_ms {
        Some(hold) => hold as f64,
        None => {
            let speed = if clip.speed > 0.0 { clip.speed } else { 1.0 };
            clip.out_ms.saturating_sub(clip.in_ms) as f64 / speed
        }
    }
}

/// The output frame at timeline `ms`: the ms timeline snapped to the frame grid.
fn frame_at(ms: f64, fps: f64) -> u32 {
    ((ms / 1000.0) * fps).round().max(0.0) as u32
}

/// A crop in even source pixels `[x, y, w, h]` inside the frame: yuv420 cuts on even pixels, so the render and the editor preview cut the same ones (mirrored: editMath.ts `cropPixels`).
pub(crate) fn crop_px(crop: [f64; 4], source: &EditSource) -> [u32; 4] {
    let axis = |pos: f64, len: f64, size: u32| -> (u32, u32) {
        let max = f64::from(size - size % 2);
        let l = (2.0 * js_round(len * f64::from(size) / 2.0)).clamp(max.min(2.0), max);
        let p = (2.0 * js_round(pos * f64::from(size) / 2.0)).clamp(0.0, max - l);
        (p as u32, l as u32)
    };
    let (x, w) = axis(crop[0], crop[2], source.width);
    let (y, h) = axis(crop[1], crop[3], source.height);
    [x, y, w, h]
}

/// Whether a normalised `[x, y, w, h]` is a real box inside the frame.
fn rect_inside([x, y, w, h]: [f64; 4]) -> bool {
    [x, y, w, h].iter().all(|v| v.is_finite())
        && w > 0.0
        && h > 0.0
        && x >= 0.0
        && y >= 0.0
        && x + w <= 1.0 + 1e-9
        && y + h <= 1.0 + 1e-9
}

/// Why a clip's crop can't render as drawn (fail closed, like masks): `None` when it can, or when it has none.
fn crop_problem(clip: &EditClip, source: &EditSource) -> Option<String> {
    let crop = clip.crop?;
    if !rect_inside(crop) {
        Some(format!(
            "clip {} has a crop outside its source frame",
            clip.id
        ))
    } else if source.width < 2 || source.height < 2 {
        Some(format!(
            "clip {} crops a source with no pixel size",
            clip.id
        ))
    } else {
        None
    }
}

fn validate_crops(doc: &EditDoc) -> Result<(), String> {
    let fps = render_fps(doc);
    for clip in &doc.clips {
        if let Some(source) = doc.sources.iter().find(|s| s.id == clip.source_id) {
            if let Some(problem) =
                crop_problem(clip, source).or_else(|| zoom_problem(clip, source, fps))
            {
                return Err(problem);
            }
        }
    }
    Ok(())
}

/// Whether a normalised source point is inside a crop, edges included (mirrored: editMath.ts `posInCrop`).
fn pos_in_crop(pos: [f64; 2], crop: [f64; 4]) -> bool {
    pos[0] >= crop[0]
        && pos[0] <= crop[0] + crop[2]
        && pos[1] >= crop[1]
        && pos[1] <= crop[1] + crop[3]
}

/// The output frame a clip-local ms sits on (mirrored: editMath.ts `zoomFrame`).
fn zoom_frame(t_ms: f64, fps: f64) -> i64 {
    js_round(t_ms * fps / 1000.0) as i64
}

/// Why a clip's zoom can't render as drawn (fail closed, like crops): `None` when it can, or when it has none.
fn zoom_problem(clip: &EditClip, source: &EditSource, fps: f64) -> Option<String> {
    let zoom = clip.zoom.as_ref()?;
    let id = &clip.id;
    let frames: Vec<i64> = zoom
        .keys
        .iter()
        .map(|k| zoom_frame(k.t_ms as f64, fps))
        .collect();
    if clip.crop.is_some() {
        Some(format!("clip {id} has both a crop and zoom keys"))
    } else if zoom.keys.is_empty() {
        Some(format!("clip {id} has a zoom with no keys"))
    } else if !zoom.keys.iter().all(|k| rect_inside(k.rect)) {
        Some(format!("clip {id} has a zoom key outside its source frame"))
    } else if source.width < 2 || source.height < 2 {
        Some(format!("clip {id} zooms a source with no pixel size"))
    } else if frames.windows(2).any(|f| f[1] <= f[0]) {
        Some(format!(
            "clip {id} has zoom keys out of order or two on one output frame"
        ))
    } else {
        None
    }
}

/// One zoom key ready to glide: its output frame, its framing and whether it eases smoothly into the next key.
#[derive(Debug, Clone, Copy, PartialEq)]
struct GlideKey {
    frame: i64,
    rect: [f64; 4],
    smooth: bool,
}

/// The framing at (fractional) clip frame `f`: the first key plus each glide's share, saturating outside it (mirrored: editMath.ts `zoomRectAt`).
fn glide_at(keys: &[GlideKey], f: f64) -> [f64; 4] {
    let mut rect = keys[0].rect;
    for pair in keys.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let p = if b.frame > a.frame {
            ((f - a.frame as f64) / b.frame.saturating_sub(a.frame) as f64).clamp(0.0, 1.0)
        } else if f >= b.frame as f64 {
            1.0
        } else {
            0.0
        };
        let e = if a.smooth { p * p * (3.0 - 2.0 * p) } else { p };
        for (j, v) in rect.iter_mut().enumerate() {
            *v += (b.rect[j] - a.rect[j]) * e;
        }
    }
    rect
}

/// A zoom's keys as glide keys, normalised or (with a source) in its even pixels.
fn glide_keys(zoom: &EditZoom, fps: f64, source: Option<&EditSource>) -> Vec<GlideKey> {
    zoom.keys
        .iter()
        .map(|k| GlideKey {
            frame: zoom_frame(k.t_ms as f64, fps),
            rect: source.map_or(k.rect, |s| crop_px(k.rect, s).map(f64::from)),
            smooth: k.ease == Some(EditZoomEase::Smooth),
        })
        .collect()
}

/// How the render frames a clip: whole, one static rect on the crop path, or a moving zoom in even source pixels.
enum Framing {
    Whole,
    Static([f64; 4]),
    Moving(Vec<GlideKey>),
}

/// A zoom whose keys all cut the same pixels stays on today's crop path: cheaper, sharper, and byte-identical to a crop.
fn framing_of(clip: &EditClip, source: &EditSource, fps: f64) -> Framing {
    if let Some(crop) = clip.crop {
        return Framing::Static(crop);
    }
    let Some(zoom) = clip.zoom.as_ref().filter(|z| !z.keys.is_empty()) else {
        return Framing::Whole;
    };
    let keys = glide_keys(zoom, fps, Some(source));
    if keys.iter().all(|k| k.rect == keys[0].rect) {
        Framing::Static(zoom.keys[0].rect)
    } else {
        Framing::Moving(keys)
    }
}

/// An ffmpeg expression for one framing component `c` at frame `f` (mirrors `glide_at`).
fn glide_expr(keys: &[GlideKey], c: usize, f: &str) -> String {
    let mut out = format!("{}", keys[0].rect[c]);
    for pair in keys.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let delta = b.rect[c] - a.rect[c];
        if delta == 0.0 {
            continue;
        }
        let p = format!(
            "clip(({f}{:+})/{},0,1)",
            a.frame.saturating_neg(),
            b.frame.saturating_sub(a.frame).max(1)
        );
        let e = if a.smooth {
            format!("{p}*{p}*(3-2*{p})")
        } else {
            p
        };
        out.push_str(&format!("{delta:+}*{e}"));
    }
    format!("({out})")
}

/// The stage that glides a moving zoom over a clip's retimed frames: `perspective` maps the framing's corners (a half-pixel corrected `x + 0.5 * (w / W - 1)`) onto the whole frame in 4:4:4 (4:2:0 would shift chroma by half the zoom), then a plain scale fills the output. `frame` pins one literal frame with `eval=init` (the guard's static reference); otherwise F is `in-1`, as perspective counts frames from 1 in this ffmpeg build.
fn zoom_stage(
    keys: &[GlideKey],
    source: &EditSource,
    out_w: u32,
    out_h: u32,
    frame: Option<i64>,
) -> String {
    let f = frame.map_or_else(|| "(in-1)".to_string(), |k| format!("({k})"));
    let [x, y, w, h] = [0, 1, 2, 3].map(|c| glide_expr(keys, c, &f));
    let (sw, sh) = (source.width, source.height);
    let ox = format!("({x}+0.5*({w}/{sw}-1))");
    let oy = format!("({y}+0.5*({h}/{sh}-1))");
    let eval = if frame.is_some() { "init" } else { "frame" };
    format!(
        "format=yuv444p,perspective=x0='{ox}':y0='{oy}':x1='{ox}+{w}':y1='{oy}':\
         x2='{ox}':y2='{oy}+{h}':x3='{ox}+{w}':y3='{oy}+{h}':\
         sense=source:interpolation=cubic:eval={eval},scale={out_w}:{out_h},format=yuv420p,setsar=1"
    )
}

/// Tap-highlight constants, hand-mirrored from src/engine/tapCurve.ts and scripts/generate-tap-dot.mjs.
pub(crate) const TAP_ANIMATION_DURATION_MS: f64 = 550.0;
const TAP_DOT_SIZE_FRACTION: f64 = 0.07;
/// The baked frames leave pulse headroom around the scale-1 dot; the overlay scales up by the same factor so the dot lands at exactly TAP_DOT_SIZE_FRACTION of min(w, h).
const TAP_DOT_CANVAS_HEADROOM: f64 = 1.15;
/// Bump when the baked frames change to invalidate the materialised cache.
const TAP_DOT_FRAMES_VERSION: u32 = 3;

/// The doc's tap style (shape), falling back to the default (first) style when absent or unknown.
fn tap_style_id(doc: &EditDoc) -> &str {
    let styles = crate::tap_dot_frames::TAP_DOT_STYLES;
    match doc.tap_style.as_deref() {
        Some(id) if styles.iter().any(|(k, _)| *k == id) => id,
        _ => styles[0].0,
    }
}

/// The doc's tap colour as channel multipliers over the white frames, defaulting to the first colour.
fn tap_color_mult(doc: &EditDoc) -> [f64; 3] {
    let colors = crate::tap_dot_frames::TAP_DOT_COLORS;
    colors
        .iter()
        .find(|(k, _)| Some(*k) == doc.tap_color.as_deref())
        .unwrap_or(&colors[0])
        .1
}

/// Materialise the embedded glow-dot frames into `<app data>/cache/tapdot/<style>` once (versioned marker, the media-cache pattern) so ffmpeg's image2 reader can consume them; both encode lanes reference the same stable files. The app and the CLI can race here, so the tree is staged and published with one rename.
pub(crate) fn ensure_tap_dot_frames_in(app_data: &Path) -> Result<PathBuf, String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = app_data.join("cache").join("tapdot");
    let done = dir.join(format!(".done-v{TAP_DOT_FRAMES_VERSION}"));
    if done.is_file() {
        return Ok(dir);
    }
    let parent = dir.parent().ok_or("tap frame cache has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let staging = parent.join(format!(
        ".staging-tapdot-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&staging);
    let written = (|| -> Result<(), String> {
        for (style, frames) in crate::tap_dot_frames::TAP_DOT_STYLES {
            let style_dir = staging.join(style);
            std::fs::create_dir_all(&style_dir).map_err(|e| e.to_string())?;
            for (i, bytes) in frames.iter().enumerate() {
                std::fs::write(style_dir.join(format!("tapdot_{i:02}.png")), bytes)
                    .map_err(|e| e.to_string())?;
            }
        }
        let marker = format!(".done-v{TAP_DOT_FRAMES_VERSION}");
        std::fs::write(staging.join(marker), []).map_err(|e| e.to_string())?;
        // `commit_staged_dir` keeps a racing writer's tree when it carries `.done`.
        std::fs::write(staging.join(".done"), []).map_err(|e| e.to_string())
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    // An older version's tree lacks this marker; clear it so the commit cannot keep it as complete.
    if dir.exists() && !done.is_file() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    crate::commit_staged_dir(&staging, &dir)?;
    if done.is_file() {
        Ok(dir)
    } else {
        Err("the tap highlight frames could not be prepared".into())
    }
}

/// The tap's moment inside a clip, in clip-local output ms.
fn tap_local_ms(tap: &EditTap, clip: &EditClip) -> f64 {
    let speed = if clip.speed > 0.0 { clip.speed } else { 1.0 };
    tap.source_ms.saturating_sub(clip.in_ms) as f64 / speed
}

/// Mirror of editMath.ts `tapWindows`: one `(tap, clip, start_ms, end_ms)` per clip containing the tap's source point, so a duplicated segment shows it in each copy. Duration is fixed in output ms, clamped at the clip's end (a tap near a cut truncates); freezes are skipped (zero-length source span), and so is a clip whose crop, or whose zoom's framing as the tap lands, cuts the tap's point out.
pub(crate) fn tap_windows<'a>(
    clips_sorted: &[&'a EditClip],
    taps: &'a [EditTap],
    fps: f64,
) -> Vec<(&'a EditTap, &'a EditClip, f64, f64)> {
    let mut windows = Vec::new();
    for tap in taps {
        for clip in clips_sorted {
            if clip.hold_ms.is_some()
                || clip.source_id != tap.source_id
                || tap.source_ms < clip.in_ms
                || tap.source_ms >= clip.out_ms
                || clip.crop.is_some_and(|c| !pos_in_crop(tap.pos, c))
            {
                continue;
            }
            let local = tap_local_ms(tap, clip);
            let framed_out = clip
                .zoom
                .as_ref()
                .filter(|z| !z.keys.is_empty())
                .is_some_and(|z| {
                    let f = local * fps / 1000.0;
                    !pos_in_crop(tap.pos, glide_at(&glide_keys(z, fps, None), f))
                });
            if framed_out {
                continue;
            }
            let speed = if clip.speed > 0.0 { clip.speed } else { 1.0 };
            let start = clip.start_ms as f64 + local;
            let clip_end = clip.start_ms as f64 + (clip.out_ms - clip.in_ms) as f64 / speed;
            windows.push((
                tap,
                *clip,
                start,
                (start + TAP_ANIMATION_DURATION_MS).min(clip_end),
            ));
        }
    }
    windows
}

/// Build the ffmpeg args that flatten an edit into a single file: each source video is normalised to the output rate once and split per use, then one filter chain per clip (trim → retime → pad and cut to the clip's exact frame count → scale+pad to the output size; an image input loops for its hold instead of trimming) then `concat`, rendered in timeline (`startMs`) order; gaps are not yet materialised as black. Privacy masks bake into each normalised source before its split (edit_masks.rs); tap highlights overlay the concat output (one baked-frame input per visible window). The hardware lane decodes and encodes on the media engine; the output is an intermediate re-encoded at final export, so 0.25 bits/pixel is generous headroom (the old crf-18 lane measures ~0.09).
pub(crate) fn build_render_args(
    doc: &EditDoc,
    output: &str,
    hardware: bool,
    tap_dot_dir: Option<&Path>,
) -> Result<(Vec<String>, u32), String> {
    build_render_args_for(doc, output, hardware, tap_dot_dir, EncodeProfile::Canonical)
}

/// How the flattened stream is encoded: the editor's canonical lanes, or a quick software draft for review frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EncodeProfile {
    Canonical,
    /// Software libx264 `ultrafast`, crf 26, a keyframe every 30 frames; never hardware.
    Draft,
}

/// The render's output rate: the settings rate, 60 when unset.
pub(crate) fn render_fps(doc: &EditDoc) -> f64 {
    if doc.settings.fps > 0.0 {
        doc.settings.fps
    } else {
        60.0
    }
}

/// One clip's place on the render's output frame grid.
#[derive(Debug, Clone)]
pub(crate) struct ClipFrames<'a> {
    pub clip: &'a EditClip,
    pub image: bool,
    /// Timeline ms where the render places the clip (the cumulative span, not the stored `startMs`).
    pub start_ms: f64,
    pub end_ms: f64,
    pub start_frame: u32,
    pub frames: u32,
}

/// The clips in render order (stable by `startMs`), each cut to its frame count on the cumulative timeline grid, so no boundary sits more than half a frame from the editor's timeline and rounding cannot accumulate across cuts.
pub(crate) fn clip_frame_plan(doc: &EditDoc) -> Result<Vec<ClipFrames<'_>>, String> {
    let fps = render_fps(doc);
    let mut clips: Vec<&EditClip> = doc.clips.iter().collect();
    clips.sort_by_key(|clip| clip.start_ms);
    let mut cursor_ms = 0.0;
    clips
        .into_iter()
        .map(|clip| {
            let source = doc
                .sources
                .iter()
                .find(|s| s.id == clip.source_id)
                .ok_or_else(|| format!("clip references unknown source {}", clip.source_id))?;
            let image = source.kind == EditSourceKind::Image;
            let start_ms = cursor_ms;
            let start_frame = frame_at(cursor_ms, fps);
            cursor_ms += clip_timeline_ms(clip, image);
            let frames = frame_at(cursor_ms, fps).saturating_sub(start_frame).max(1);
            Ok(ClipFrames {
                clip,
                image,
                start_ms,
                end_ms: cursor_ms,
                start_frame,
                frames,
            })
        })
        .collect()
}

pub(crate) fn build_render_args_for(
    doc: &EditDoc,
    output: &str,
    hardware: bool,
    tap_dot_dir: Option<&Path>,
    profile: EncodeProfile,
) -> Result<(Vec<String>, u32), String> {
    if doc.clips.is_empty() {
        return Err("this edit has no clips to render".into());
    }
    edit_masks::validate_masks(doc)?;
    validate_crops(doc)?;
    let hardware = hardware && profile == EncodeProfile::Canonical;
    let (w, h) = (doc.settings.width, doc.settings.height);
    let fps = render_fps(doc);
    let plan = clip_frame_plan(doc)?;

    // Each source VIDEO used by a clip becomes ONE `-i` in stable order, decoded once and split per use below. A still is the exception: it takes one looped input PER clip, each with its own `-t`, so a reused image never leaves a split queueing thousands of duplicated frames.
    let mut input_order: Vec<&EditSource> = Vec::new();
    let mut input_hold_ms: Vec<u64> = Vec::new();
    let mut video_index = std::collections::HashMap::new();
    let clips_sorted: Vec<&EditClip> = plan.iter().map(|p| p.clip).collect();
    let mut clip_input = Vec::with_capacity(clips_sorted.len());
    for clip in &clips_sorted {
        let source = doc
            .sources
            .iter()
            .find(|s| s.id == clip.source_id)
            .ok_or_else(|| format!("clip references unknown source {}", clip.source_id))?;
        let image = source.kind == EditSourceKind::Image;
        let idx = match video_index.get(&clip.source_id) {
            Some(&idx) if !image => idx,
            _ => {
                input_order.push(source);
                input_hold_ms.push(if image { image_hold_ms(clip) } else { 0 });
                if !image {
                    video_index.insert(clip.source_id.clone(), input_order.len() - 1);
                }
                input_order.len() - 1
            }
        };
        clip_input.push(idx);
    }

    // Trimming a variable-frame-rate recording directly (the Simulator writes a frame per screen change, with holds of many seconds) drops the frame on screen at the in-point and passes the last kept frame with its whole hold; on a stream normalised to the output rate every slot carries the held frame for one slot.
    let mut uses = vec![0usize; input_order.len()];
    let clip_label: Vec<String> = clip_input
        .iter()
        .map(|&idx| {
            let label = format!("src{idx}_{}", uses[idx]);
            uses[idx] += 1;
            label
        })
        .collect();
    let mut filter = String::new();
    for (idx, source) in input_order.iter().enumerate() {
        if source.kind == EditSourceKind::Image {
            continue;
        }
        let outs: String = (0..uses[idx]).map(|j| format!("[src{idx}_{j}]")).collect();
        let split = if uses[idx] > 1 {
            format!(",split={}", uses[idx])
        } else {
            String::new()
        };
        let masks = edit_masks::masks_for(doc, source);
        if masks.is_empty() {
            filter.push_str(&format!("[{idx}:v]fps={fps}:start_time=0{split}{outs};"));
            continue;
        }
        // Masks bake into the normalised source before the split, so every clip cut from it is covered.
        let masked = if uses[idx] > 1 {
            format!("m{idx}")
        } else {
            format!("src{idx}_0")
        };
        filter.push_str(&format!("[{idx}:v]fps={fps}:start_time=0[n{idx}];"));
        filter.push_str(&edit_masks::video_chain(
            &masks,
            source,
            fps,
            &format!("n{idx}"),
            &masked,
            &format!("k{idx}"),
        )?);
        if uses[idx] > 1 {
            filter.push_str(&format!("[{masked}]split={}{outs};", uses[idx]));
        }
    }
    let mut labels = Vec::new();
    let mut total_frames = 0u32;
    for (i, clip) in clips_sorted.iter().enumerate() {
        let idx = clip_input[i];
        let (image, frames) = (plan[i].image, plan[i].frames);
        let in_s = clip.in_ms as f64 / 1000.0;
        let out_s = clip.out_ms as f64 / 1000.0;
        let speed = if clip.speed > 0.0 { clip.speed } else { 1.0 };
        let label = format!("v{i}");
        let still_masks = if image {
            edit_masks::masks_for(doc, input_order[idx])
        } else {
            Vec::new()
        };
        let head = if image && !still_masks.is_empty() {
            filter.push_str(&edit_masks::image_chain(
                &still_masks,
                input_order[idx],
                &format!("{idx}:v"),
                &format!("im{i}"),
                &format!("i{i}"),
            )?);
            format!("[im{i}]")
        } else if image {
            format!("[{idx}:v]")
        } else if clip.hold_ms.is_some() {
            // Freeze frame: the one slot at inMs, cloned for the hold.
            format!(
                "[{}]trim=start={in_s:.6}:duration=0.5,select=eq(n\\,0),setpts=PTS-STARTPTS,",
                clip_label[i]
            )
        } else {
            format!(
                "[{}]trim=start={in_s:.6}:end={out_s:.6},setpts=(PTS-STARTPTS)/{speed},",
                clip_label[i]
            )
        };
        // A static crop cuts the retimed frames before the letterbox and a moving zoom glides over them; masks baked in before the split, so they stay where they were drawn.
        let fit = match framing_of(clip, input_order[idx], fps) {
            Framing::Moving(keys) => zoom_stage(&keys, input_order[idx], w, h, None),
            framing => {
                let crop = match framing {
                    Framing::Static(c) => {
                        let [cx, cy, cw, ch] = crop_px(c, input_order[idx]);
                        format!("crop={cw}:{ch}:{cx}:{cy},")
                    }
                    _ => String::new(),
                };
                format!(
                    "{crop}scale={w}:{h}:force_original_aspect_ratio=decrease,\
                     pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1"
                )
            }
        };
        // `tpad` clones the last frame past a short cut, `fps` regrids the clones onto contiguous slots and `trim` drops any overrun, so the count is exact either way.
        filter.push_str(&format!(
            "{head}tpad=stop_mode=clone:stop={frames},fps={fps},trim=end_frame={frames},\
             setpts=PTS-STARTPTS,{fit}[{label}];"
        ));
        labels.push(label);
        total_frames = total_frames.saturating_add(frames);
    }
    for label in &labels {
        filter.push_str(&format!("[{label}]"));
    }
    filter.push_str(&format!("concat=n={}:v=1:a=0[outv]", labels.len()));

    // Tap highlights: one baked glow-dot input per visible window, overlaid AFTER concat on the output-resolution stream (windows are output-time; positions map through each clip's own scale+pad letterbox, multi-source safe).
    let windows = match tap_dot_dir {
        Some(_) => tap_windows(&clips_sorted, &doc.taps, fps),
        None => Vec::new(),
    };
    let mut out_label = "outv".to_string();
    if !windows.is_empty() {
        let tap_size = doc.tap_size.unwrap_or(1.25).clamp(0.25, 4.0);
        let dot_px = ((w.min(h) as f64)
            * TAP_DOT_SIZE_FRACTION
            * TAP_DOT_CANVAS_HEADROOM
            * tap_size)
            .round() as u32;
        let [cr, cg, cb] = tap_color_mult(doc);
        for (i, (tap, clip, start_ms, end_ms)) in windows.iter().enumerate() {
            let source = doc
                .sources
                .iter()
                .find(|s| s.id == clip.source_id)
                .ok_or_else(|| format!("tap references unknown source {}", clip.source_id))?;
            // A cropped clip letterboxes its crop, so the tap maps into the crop's pixels first; a moving zoom fills the output with its framing as the tap lands (its windows already dropped taps outside either).
            let (fit_w, fit_h, pos) = match framing_of(clip, source, fps) {
                Framing::Whole => (source.width, source.height, tap.pos),
                Framing::Static(c) => {
                    let [cx, cy, cw, ch] = crop_px(c, source);
                    let u = (tap.pos[0] * f64::from(source.width) - f64::from(cx)) / f64::from(cw);
                    let v = (tap.pos[1] * f64::from(source.height) - f64::from(cy)) / f64::from(ch);
                    (cw, ch, [u, v])
                }
                Framing::Moving(keys) => {
                    let [rx, ry, rw, rh] = glide_at(&keys, tap_local_ms(tap, clip) * fps / 1000.0);
                    let u = (tap.pos[0] * f64::from(source.width) - rx) / rw;
                    let v = (tap.pos[1] * f64::from(source.height) - ry) / rh;
                    (w, h, [u, v])
                }
            };
            // Mirror ffmpeg's integer geometry exactly: `scale=…:force_original_aspect_ratio=decrease` rounds the free dimension to the nearest integer (av_rescale) and `pad`'s (ow-iw)/2 truncates, so the overlay centre must come from those integer results, not raw floats.
            let scaled_w = (f64::from(h) * f64::from(fit_w) / f64::from(fit_h))
                .round()
                .min(f64::from(w));
            let scaled_h = (f64::from(w) * f64::from(fit_h) / f64::from(fit_w))
                .round()
                .min(f64::from(h));
            let px = ((f64::from(w) - scaled_w) / 2.0).floor() + pos[0].clamp(0.0, 1.0) * scaled_w;
            let py = ((f64::from(h) - scaled_h) / 2.0).floor() + pos[1].clamp(0.0, 1.0) * scaled_h;
            let idx = input_order.len() + i;
            let start_s = start_ms / 1000.0;
            let end_s = end_ms / 1000.0;
            let next = format!("tapv{i}");
            filter.push_str(&format!(
                ";[{idx}:v]format=rgba,colorchannelmixer=rr={cr:.6}:gg={cg:.6}:bb={cb:.6},\
                 scale={dot_px}:{dot_px}:flags=lanczos[dot{i}];\
                 [{out_label}][dot{i}]overlay=x={px:.3}-overlay_w/2:y={py:.3}-overlay_h/2:\
                 eof_action=pass:enable='between(t\\,{start_s:.6}\\,{end_s:.6})'[{next}]"
            ));
            out_label = next;
        }
    }

    let mut args: Vec<String> = vec![
        "-y".into(),
        "-nostdin".into(),
        "-loglevel".into(),
        "error".into(),
        "-progress".into(),
        "pipe:1".into(),
    ];
    for (i, source) in input_order.iter().enumerate() {
        if source.kind == EditSourceKind::Image {
            // Loop the still at the output rate for exactly its clip's hold; there is no codec here to hardware-decode.
            let duration_s = input_hold_ms[i] as f64 / 1000.0;
            args.extend([
                "-loop".into(),
                "1".into(),
                "-framerate".into(),
                format!("{fps}"),
                "-t".into(),
                format!("{duration_s:.6}"),
            ]);
        } else if hardware {
            args.push("-hwaccel".into());
            args.push("videotoolbox".into());
        }
        args.extend(crate::media_input::untrusted_input(Path::new(&source.abs)));
    }
    if let Some(dir) = tap_dot_dir {
        let seq = dir
            .join(tap_style_id(doc))
            .join("tapdot_%02d.png")
            .to_string_lossy()
            .into_owned();
        for (_, _, start_ms, _) in &windows {
            args.push("-itsoffset".into());
            args.push(format!("{:.6}", start_ms / 1000.0));
            args.push("-framerate".into());
            args.push("60".into());
            args.push("-i".into());
            args.push(seq.clone());
        }
    }
    args.extend([
        "-filter_complex".into(),
        filter,
        "-map".into(),
        format!("[{out_label}]"),
    ]);
    if hardware {
        let target_kbps = ((f64::from(w) * f64::from(h) * fps * 0.25) / 1000.0)
            .round()
            .max(8_000.0) as u32;
        args.extend([
            "-c:v".into(),
            "h264_videotoolbox".into(),
            "-b:v".into(),
            format!("{target_kbps}k"),
        ]);
    } else if profile == EncodeProfile::Draft {
        args.extend([
            "-c:v".into(),
            "libx264".into(),
            "-preset".into(),
            "ultrafast".into(),
            "-crf".into(),
            "26".into(),
            "-g".into(),
            "30".into(),
        ]);
    } else {
        args.extend([
            "-c:v".into(),
            "libx264".into(),
            "-preset".into(),
            "veryfast".into(),
            "-crf".into(),
            "18".into(),
        ]);
    }
    args.extend([
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-movflags".into(),
        "+faststart".into(),
        "-an".into(),
        output.into(),
    ]);
    Ok((args, total_frames.max(1)))
}

/// Where a render lands: the project's canonical `assets/<name>-edited.mp4` (which also writes the render record), or any other file (a review render).
#[derive(Debug, Clone)]
pub(crate) enum RenderTarget {
    Canonical(String),
    File(PathBuf),
}

/// The encode lane that produced (or is producing) a render.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Lane {
    Hardware,
    Software,
}

impl Lane {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Lane::Hardware => "hardware",
            Lane::Software => "software",
        }
    }
}

/// Everything one render needs, resolved by the caller: the Tauri command and the CLI build the same job.
#[derive(Debug, Clone)]
pub(crate) struct RenderJob {
    pub project: PathBuf,
    pub doc: EditDoc,
    /// SHA-256 hex of the document bytes being rendered.
    pub doc_hash: String,
    pub target: RenderTarget,
    pub ffmpeg: PathBuf,
    /// Counts the staged render's frames before it replaces anything; None skips the check.
    pub ffprobe: Option<PathBuf>,
    /// Holds the materialised tap frames (`cache/tapdot`).
    pub app_data: PathBuf,
    /// Try the VideoToolbox lane first; drafts always run software.
    pub hardware: bool,
    /// Output size factor in 0.1..=1, applied with even dimensions.
    pub scale: Option<f64>,
    pub draft: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RenderEvent {
    Start {
        lane: Lane,
        total: u32,
        out: PathBuf,
    },
    Progress {
        frame: u32,
        total: u32,
    },
    Retry {
        lane: Lane,
        error: String,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct RenderOutcome {
    /// Project-relative output for a canonical render, None for a review render.
    pub rel: Option<String>,
    pub path: PathBuf,
    pub lane: Lane,
    pub frames: u32,
    pub duration_ms: u64,
    pub bytes: u64,
    pub elapsed_ms: u64,
    pub doc_hash: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

/// The last canonical render of an edit (`edits/.renders/<name>.json`): which document bytes it rendered, so a stale output is detectable without decoding it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RenderRecord {
    pub doc_hash: String,
    pub output: String,
    pub lane: Lane,
    pub frames: u32,
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub at_ms: u64,
}

pub(crate) fn render_record_path(project: &Path, name: &str) -> PathBuf {
    edits_dir(project)
        .join(".renders")
        .join(format!("{name}.json"))
}

/// The render record, or None when missing or unreadable (a record is a hint, never a requirement).
pub(crate) fn read_render_record(project: &Path, name: &str) -> Option<RenderRecord> {
    let text = std::fs::read_to_string(render_record_path(project, name)).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_render_record(project: &Path, name: &str, record: &RenderRecord) -> Result<(), String> {
    let text = serde_json::to_string_pretty(record).map_err(|e| e.to_string())?;
    let rel = format!("edits/.renders/{name}.json");
    live_edits::write_bytes_checked(
        &render_record_path(project, name),
        &rel,
        (text + "\n").as_bytes(),
        None,
    )
    .map(|_| ())
}

/// The output geometry at `scale`: each side rounded, then floored to even (yuv420p) and at least 2.
pub(crate) fn scaled_settings(settings: &EditSettings, scale: f64) -> EditSettings {
    let side = |v: u32| {
        let px = (f64::from(v) * scale).round().max(0.0) as u32;
        (px - px % 2).max(2)
    };
    EditSettings {
        width: side(settings.width),
        height: side(settings.height),
        fps: settings.fps,
    }
}

/// The frame number in one ffmpeg `-progress` line (`frame=N`).
pub(crate) fn parse_progress_frame(line: &str) -> Option<u32> {
    line.trim().strip_prefix("frame=")?.trim().parse().ok()
}

/// Staged renders older than this are leftovers of a killed render.
const STALE_STAGING: Duration = Duration::from_secs(60 * 60);
const STAGING_DIR: &str = ".kc-render";

/// A render's output while ffmpeg writes it: `<output dir>/.kc-render/<pid>-<seq>-<file>`, a hidden FOLDER because hidden files would still list in the media library. Dropping it removes the file (and the folder once empty), so a failed or interrupted render never touches the previous good output.
pub(crate) struct Staging {
    dir: PathBuf,
    pub(crate) file: PathBuf,
}

impl Staging {
    pub(crate) fn create(out_dir: &Path, file_name: &str) -> Result<Self, String> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = out_dir.join(STAGING_DIR);
        sweep_stale_stagings(&dir);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let file = dir.join(format!("{}-{seq}-{file_name}", std::process::id()));
        // A concurrent render may remove the empty folder between our mkdir and create; retry.
        let mut last = String::new();
        for _ in 0..3 {
            crate::real_dir::real_dir(out_dir, STAGING_DIR)?;
            match std::fs::File::create(&file) {
                Ok(_) => return Ok(Self { dir, file }),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => last = e.to_string(),
                Err(e) => return Err(format!("staging {}: {e}", file.display())),
            }
        }
        Err(format!("staging {}: {last}", file.display()))
    }

    fn publish(&self, target: &Path) -> Result<(), String> {
        std::fs::rename(&self.file, target)
            .map_err(|e| format!("moving the render into place: {e}"))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
        let _ = std::fs::remove_dir(&self.dir);
    }
}

fn sweep_stale_stagings(dir: &Path) {
    if !crate::real_dir::is_real_dir(dir) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > STALE_STAGING);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

enum LaneFailure {
    Cancelled,
    Failed(String),
}

/// Run one ffmpeg lane to completion, streaming `-progress` frames; stderr drains on its own thread so a chatty failure can never block the pipe, and `cancel` is checked on every progress line (ffmpeg emits one at least every half second).
fn run_lane(
    ffmpeg: &Path,
    args: &[String],
    total: u32,
    on: &mut dyn FnMut(RenderEvent),
    cancel: &AtomicBool,
) -> Result<(), LaneFailure> {
    use std::process::Stdio;
    let mut child = crate::tools::sidecar_command(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| LaneFailure::Failed(format!("failed to start ffmpeg: {e}")))?;
    let stderr = child.stderr.take();
    let drain = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_string(&mut text);
        }
        text
    });
    let mut cancelled = false;
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines() {
            if cancel.load(Ordering::SeqCst) {
                cancelled = true;
                break;
            }
            let Ok(line) = line else { break };
            if let Some(frame) = parse_progress_frame(&line) {
                on(RenderEvent::Progress {
                    frame: frame.min(total),
                    total,
                });
            }
        }
    }
    cancelled |= cancel.load(Ordering::SeqCst);
    if cancelled {
        let _ = child.kill();
    }
    let status = child.wait();
    let stderr_text = drain.join().unwrap_or_default();
    if cancelled {
        return Err(LaneFailure::Cancelled);
    }
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => {
            let tail = stderr_tail(&stderr_text);
            Err(LaneFailure::Failed(if tail.is_empty() {
                format!("ffmpeg render exited with {:?}", status.code())
            } else {
                tail
            }))
        }
        Err(e) => Err(LaneFailure::Failed(format!("waiting for ffmpeg: {e}"))),
    }
}

/// The first video stream's packet count (one per frame), demuxed without decoding.
pub(crate) fn count_video_packets(ffprobe: &Path, file: &Path) -> Result<u64, String> {
    let out = crate::tools::sidecar_command(ffprobe)
        .args(["-v", "error"])
        .args(crate::media_input::untrusted_input_args(file))
        .args(["-select_streams", "v:0", "-count_packets"])
        .args(["-show_entries", "stream=nb_read_packets", "-of", "csv=p=0"])
        .arg(file)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("failed to start ffprobe: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "ffprobe could not count the frames of {}: {}",
            file.display(),
            stderr.trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let count = text.trim().trim_end_matches(',');
    count
        .parse()
        .map_err(|_| format!("ffprobe reported no frame count for {}", file.display()))
}

/// A staged render must hold exactly the planned frames before it is published.
fn check_frame_count(ffprobe: &Path, staged: &Path, lane: Lane, total: u32) -> Result<(), String> {
    let frames = count_video_packets(ffprobe, staged)?;
    if frames == u64::from(total) {
        Ok(())
    } else {
        Err(format!(
            "the {} render wrote {frames} frames but the edit plans {total}",
            lane.as_str()
        ))
    }
}

/// The last few lines of ffmpeg's error output (`-loglevel error` keeps it to genuine failure text).
fn stderr_tail(text: &str) -> String {
    let lines: Vec<&str> = text.trim().lines().collect();
    lines[lines.len().saturating_sub(8)..].join("\n")
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Flatten an edit: the one render path behind the editor's Render button and `edit render`. Sources resolve inside the project (a missing one fails up front); the hardware lane retries once in software; output is staged and renamed over the target only once ffmpeg succeeds and the staged file holds the planned frame count, so the previous good render survives any failure; a canonical render then writes its render record.
pub(crate) fn render_doc(
    job: RenderJob,
    on: &mut dyn FnMut(RenderEvent),
    cancel: &AtomicBool,
) -> Result<RenderOutcome, CoreError> {
    let started = Instant::now();
    let RenderJob {
        project,
        mut doc,
        doc_hash,
        target,
        ffmpeg,
        ffprobe,
        app_data,
        hardware,
        scale,
        draft,
    } = job;
    if matches!(target, RenderTarget::Canonical(_)) && (draft || scale.is_some()) {
        return Err(CoreError::new(
            "usage",
            "a draft or scaled render cannot replace the edit's output: render it to its own file",
        ));
    }
    let used: std::collections::HashSet<String> =
        doc.clips.iter().map(|c| c.source_id.clone()).collect();
    for source in &mut doc.sources {
        let abs = media::resolve_asset_in(&project, &source.rel)
            .map_err(|e| CoreError::new("invalid", e))?;
        if used.contains(&source.id) && !abs.is_file() {
            return Err(CoreError::new(
                "missing",
                format!("source not found: {}", source.rel),
            ));
        }
        source.abs = abs.to_string_lossy().into_owned();
    }
    if let Some(factor) = scale {
        doc.settings = scaled_settings(&doc.settings, factor);
    }
    let profile = if draft {
        EncodeProfile::Draft
    } else {
        EncodeProfile::Canonical
    };
    let lanes: &[Lane] = if draft || !hardware {
        &[Lane::Software]
    } else {
        &[Lane::Hardware, Lane::Software]
    };
    // Fail on a bad document before anything touches the disk.
    build_render_args_for(&doc, "", false, None, profile)
        .map_err(|e| CoreError::new("invalid", e))?;

    let (final_path, rel) = match &target {
        RenderTarget::Canonical(name) => (
            project.join("assets").join(format!("{name}-edited.mp4")),
            Some(format!("assets/{name}-edited.mp4")),
        ),
        RenderTarget::File(path) => (path.clone(), None),
    };
    let out_dir = final_path
        .parent()
        .ok_or_else(|| CoreError::new("usage", "the output has no folder"))?;
    let file_name = final_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| CoreError::new("usage", "the output has no file name"))?;
    std::fs::create_dir_all(out_dir)
        .map_err(|e| CoreError::new("invalid", format!("creating {}: {e}", out_dir.display())))?;
    // Resolved once, BEFORE the lane loop: both encode lanes must reference identical frame files.
    let tap_dot_dir = if doc.taps.is_empty() {
        None
    } else {
        Some(ensure_tap_dot_frames_in(&app_data).map_err(|e| CoreError::new("env", e))?)
    };
    let staging = Staging::create(out_dir, file_name).map_err(|e| CoreError::new("invalid", e))?;
    let staged = staging.file.to_string_lossy().into_owned();

    let mut rendered: Option<(Lane, u32)> = None;
    let mut last_error = String::new();
    for (i, &lane) in lanes.iter().enumerate() {
        let (args, total) = build_render_args_for(
            &doc,
            &staged,
            lane == Lane::Hardware,
            tap_dot_dir.as_deref(),
            profile,
        )
        .map_err(|e| CoreError::new("invalid", e))?;
        if i == 0 {
            on(RenderEvent::Start {
                lane,
                total,
                out: final_path.clone(),
            });
        }
        let landed = run_lane(&ffmpeg, &args, total, on, cancel).and_then(|()| match &ffprobe {
            Some(ffprobe) => {
                check_frame_count(ffprobe, &staging.file, lane, total).map_err(LaneFailure::Failed)
            }
            None => Ok(()),
        });
        match landed {
            Ok(()) => {
                on(RenderEvent::Progress {
                    frame: total,
                    total,
                });
                rendered = Some((lane, total));
                break;
            }
            Err(LaneFailure::Cancelled) => {
                return Err(CoreError::new("interrupted", "the render was interrupted"))
            }
            Err(LaneFailure::Failed(error)) => {
                last_error = error;
                if let Some(&next) = lanes.get(i + 1) {
                    on(RenderEvent::Retry {
                        lane: next,
                        error: last_error.clone(),
                    });
                }
            }
        }
    }
    let Some((lane, frames)) = rendered else {
        return Err(CoreError::new("ffmpeg", last_error));
    };
    if cancel.load(Ordering::SeqCst) {
        return Err(CoreError::new("interrupted", "the render was interrupted"));
    }
    staging
        .publish(&final_path)
        .map_err(|e| CoreError::new("ffmpeg", e))?;
    drop(staging);
    // A render is a user action; a re-render replaces the file, so stamp it or the output never resurfaces in the listings.
    workspace::touch_now(&final_path);
    let fps = render_fps(&doc);
    let duration_ms = (f64::from(frames) * 1000.0 / fps).round() as u64;
    let (width, height) = (doc.settings.width, doc.settings.height);
    if let (RenderTarget::Canonical(name), Some(output)) = (&target, &rel) {
        let record = RenderRecord {
            doc_hash: doc_hash.clone(),
            output: output.clone(),
            lane,
            frames,
            duration_ms,
            width,
            height,
            fps,
            at_ms: unix_ms(),
        };
        if let Err(e) = write_render_record(&project, name, &record) {
            eprintln!("[edit] render record for {name} not written: {e}");
        }
    }
    Ok(RenderOutcome {
        rel,
        bytes: std::fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0),
        path: final_path,
        lane,
        frames,
        duration_ms,
        elapsed_ms: started.elapsed().as_millis() as u64,
        doc_hash,
        width,
        height,
        fps,
    })
}

/// The edit the editor window is rendering right now, as `(slug, name)`.
#[derive(Default)]
pub struct EditRenderState(Mutex<Option<(String, String)>>);

/// `(slug, name)` of the edit the editor is rendering, if any; the bridge's `openEdit` busy rule reads it.
pub(crate) fn rendering_edit(app: &AppHandle) -> Option<(String, String)> {
    app.try_state::<EditRenderState>()?.0.lock().ok()?.clone()
}

/// Clears the rendering mark however the render ends.
struct RenderingMark(AppHandle);

impl RenderingMark {
    fn set(app: &AppHandle, slug: &str, name: &str) -> Self {
        if let Some(state) = app.try_state::<EditRenderState>() {
            if let Ok(mut guard) = state.0.lock() {
                *guard = Some((slug.to_owned(), name.to_owned()));
            }
        }
        Self(app.clone())
    }
}

impl Drop for RenderingMark {
    fn drop(&mut self) {
        if let Some(state) = self.0.try_state::<EditRenderState>() {
            if let Ok(mut guard) = state.0.lock() {
                *guard = None;
            }
        }
    }
}

/// What the editor's Render button gets back: the output and the hash of the document bytes it rendered (unequal to the editor's base = the doc changed during the render).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderedEdit {
    pub rel: String,
    pub doc_hash: String,
}

/// Render an edit to `assets/<name>-edited.mp4`. Progress is streamed over `on_progress` (parsed from ffmpeg `-progress`).
#[tauri::command]
pub async fn render_edit(
    app: AppHandle,
    settings: State<'_, SettingsState>,
    slug: String,
    name: String,
    on_progress: Channel<RenderProgress>,
) -> Result<RenderedEdit, String> {
    let project = workspace::project_dir_mut(&app, &settings, &slug)?;
    workspace::validate_slug(&name)?;
    let (doc, _, doc_hash) = load_doc_bytes(&project, &name)?;
    let job = RenderJob {
        project,
        doc,
        doc_hash,
        target: RenderTarget::Canonical(name.clone()),
        ffmpeg: tools::sidecar_path("ffmpeg")?,
        ffprobe: Some(tools::sidecar_path("ffprobe")?),
        app_data: app.path().app_data_dir().map_err(|e| e.to_string())?,
        // The Settings toggle drops the hardware attempt entirely.
        hardware: workspace::hardware_video_enabled(&app),
        scale: None,
        draft: false,
    };
    let _mark = RenderingMark::set(&app, &slug, &name);
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        let cancel = AtomicBool::new(false);
        let mut on = |event: RenderEvent| match event {
            RenderEvent::Progress { frame, total } => {
                let _ = on_progress.send(RenderProgress { frame, total });
            }
            RenderEvent::Retry { error, .. } => {
                eprintln!("[edit] hardware render failed, retrying with software: {error}");
            }
            RenderEvent::Start { .. } => {}
        };
        render_doc(job, &mut on, &cancel)
    })
    .await
    .map_err(|e| format!("render task failed: {e}"))?
    .map_err(String::from)?;
    let rel = outcome.rel.clone().unwrap_or_default();
    // Warm the media-preview cache for the output now: by the time the editor closes and the library refreshes, poster/scrub frames already exist, no stale card, no pop-in; failure is non-fatal (the library regenerates on view).
    if let Err(e) = media::ensure_media_cache(&app, &outcome.path, &rel).await {
        eprintln!("[edit] preview warm-up failed for {rel}: {e}");
    }
    Ok(RenderedEdit {
        rel,
        doc_hash: outcome.doc_hash,
    })
}

/// One validation finding, tied to the clip, tap or mask it is about.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Issue {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tap: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mask: Option<String>,
}

impl Issue {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            clip: None,
            tap: None,
            mask: None,
        }
    }
    fn clip(mut self, id: &str) -> Self {
        self.clip = Some(id.to_owned());
        self
    }
    fn tap(mut self, id: &str) -> Self {
        self.tap = Some(id.to_owned());
        self
    }
    fn mask(mut self, id: &str) -> Self {
        self.mask = Some(id.to_owned());
        self
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClipReport {
    pub id: String,
    pub start_ms: f64,
    pub end_ms: f64,
    pub start_frame: u32,
    pub frames: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TapWindow {
    pub start_ms: f64,
    pub end_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TapReport {
    pub id: String,
    pub windows: Vec<TapWindow>,
}

/// What `edit validate` reports: the render's frame plan plus every reason the render would fail (errors) or surprise (warnings).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Validation {
    pub ok: bool,
    pub version: u32,
    pub total_frames: u32,
    pub duration_ms: f64,
    pub fps: f64,
    pub width: u32,
    pub height: u32,
    pub clips: Vec<ClipReport>,
    pub taps: Vec<TapReport>,
    pub errors: Vec<Issue>,
    pub warnings: Vec<Issue>,
}

/// `Math.round` (half up), as editMath.ts lays clips out.
fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// Check a document against everything the render and the editor rely on, without running ffmpeg: names, sources on disk, spans, speeds, masks, then a dry run of the real argument builder.
pub(crate) fn validate_doc(project: &Path, doc: &EditDoc, expect_name: Option<&str>) -> Validation {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let fps = render_fps(doc);
    if let Some(name) = expect_name {
        if doc.name != name {
            errors.push(Issue::new(
                "name",
                format!(
                    "the document is named {:?} but lives at {}",
                    doc.name,
                    edit_rel(name)
                ),
            ));
        }
    }
    if doc.clips.is_empty() {
        errors.push(Issue::new("no-clips", "this edit has no clips to render"));
    }
    let used: std::collections::HashSet<&str> =
        doc.clips.iter().map(|c| c.source_id.as_str()).collect();
    for source in &doc.sources {
        match media::resolve_asset_in(project, &source.rel) {
            Err(e) => errors.push(Issue::new(
                "bad-source",
                format!("source {}: {e}", source.id),
            )),
            Ok(abs) if !abs.is_file() => {
                let issue = Issue::new(
                    "source-missing",
                    format!("source {} is missing: {}", source.id, source.rel),
                );
                if used.contains(source.id.as_str()) {
                    errors.push(issue);
                } else {
                    warnings.push(issue);
                }
            }
            Ok(_) => {}
        }
    }
    let mut cursor = 0.0;
    for clip in &doc.clips {
        let Some(source) = doc.sources.iter().find(|s| s.id == clip.source_id) else {
            errors.push(
                Issue::new(
                    "unknown-source",
                    format!("clip {} uses unknown source {}", clip.id, clip.source_id),
                )
                .clip(&clip.id),
            );
            continue;
        };
        let image = source.kind == EditSourceKind::Image;
        if let Some(problem) = crop_problem(clip, source) {
            errors.push(Issue::new("bad-crop", problem).clip(&clip.id));
        }
        if let Some(problem) = zoom_problem(clip, source, fps) {
            errors.push(Issue::new("bad-zoom", problem).clip(&clip.id));
        }
        if !clip.speed.is_finite() || clip.speed <= 0.0 {
            errors.push(
                Issue::new(
                    "bad-speed",
                    format!(
                        "clip {} has speed {}: use a positive speed",
                        clip.id, clip.speed
                    ),
                )
                .clip(&clip.id),
            );
        }
        if clip.in_ms > clip.out_ms {
            errors.push(
                Issue::new(
                    "bad-span",
                    format!("clip {} starts after it ends (inMs > outMs)", clip.id),
                )
                .clip(&clip.id),
            );
        }
        if !image {
            let source_fps = if source.fps > 0.0 { source.fps } else { fps };
            let limit = source.duration_ms as f64 + 1000.0 / source_fps;
            if clip.out_ms as f64 > limit || clip.in_ms as f64 > limit {
                errors.push(
                    Issue::new(
                        "past-source",
                        format!(
                            "clip {} reaches {} ms of a {} ms source",
                            clip.id,
                            clip.out_ms.max(clip.in_ms),
                            source.duration_ms
                        ),
                    )
                    .clip(&clip.id),
                );
            }
        }
        match clip.hold_ms {
            Some(hold) if hold < MIN_HOLD_MS => warnings.push(
                Issue::new(
                    "short-hold",
                    format!("clip {} holds for only {hold} ms", clip.id),
                )
                .clip(&clip.id),
            ),
            None if !image && clip.out_ms.saturating_sub(clip.in_ms) < MIN_CLIP_SOURCE_MS => {
                warnings.push(
                    Issue::new(
                        "short-clip",
                        format!(
                            "clip {} spans only {} ms of source",
                            clip.id,
                            clip.out_ms.saturating_sub(clip.in_ms)
                        ),
                    )
                    .clip(&clip.id),
                )
            }
            _ => {}
        }
        if clip.start_ms as f64 != js_round(cursor) {
            warnings.push(
                Issue::new(
                    "not-laid-out",
                    format!(
                        "clip {} has startMs {} but the timeline places it at {}",
                        clip.id,
                        clip.start_ms,
                        js_round(cursor)
                    ),
                )
                .clip(&clip.id),
            );
        }
        cursor += clip_timeline_ms(clip, image);
    }

    let plan = clip_frame_plan(doc).unwrap_or_default();
    let clips: Vec<ClipReport> = plan
        .iter()
        .map(|p| ClipReport {
            id: p.clip.id.clone(),
            start_ms: p.start_ms,
            end_ms: p.end_ms,
            start_frame: p.start_frame,
            frames: p.frames,
        })
        .collect();
    let total_frames = plan.iter().map(|p| p.frames).sum();
    let duration_ms = plan.last().map_or(0.0, |p| p.end_ms);

    let styles = crate::tap_dot_frames::TAP_DOT_STYLES;
    let colors = crate::tap_dot_frames::TAP_DOT_COLORS;
    if let Some(style) = doc.tap_style.as_deref() {
        if !styles.iter().any(|(id, _)| *id == style) {
            warnings.push(Issue::new(
                "tap-style",
                format!("unknown tap style {style:?}: renders as {}", styles[0].0),
            ));
        }
    }
    if let Some(color) = doc.tap_color.as_deref() {
        if !colors.iter().any(|(id, _)| *id == color) {
            warnings.push(Issue::new(
                "tap-color",
                format!("unknown tap colour {color:?}: renders as {}", colors[0].0),
            ));
        }
    }
    if let Some(size) = doc.tap_size {
        if !(0.25..=4.0).contains(&size) {
            warnings.push(Issue::new(
                "tap-size",
                format!("tapSize {size} is clamped to 0.25..4"),
            ));
        }
    }
    let sorted: Vec<&EditClip> = plan.iter().map(|p| p.clip).collect();
    let mut taps = Vec::new();
    for tap in &doc.taps {
        let windows: Vec<TapWindow> = tap_windows(&sorted, std::slice::from_ref(tap), fps)
            .into_iter()
            .map(|(_, _, start_ms, end_ms)| TapWindow { start_ms, end_ms })
            .collect();
        if windows.is_empty() {
            warnings.push(
                Issue::new(
                    "tap-hidden",
                    format!(
                        "tap {} at {} {} ms is in no clip (or outside its crop), so it never shows",
                        tap.id, tap.source_id, tap.source_ms
                    ),
                )
                .tap(&tap.id),
            );
        }
        if !tap.pos.iter().all(|v| (0.0..=1.0).contains(v)) {
            warnings.push(
                Issue::new(
                    "tap-pos",
                    format!("tap {} sits outside the frame and is clamped", tap.id),
                )
                .tap(&tap.id),
            );
        }
        taps.push(TapReport {
            id: tap.id.clone(),
            windows,
        });
    }
    for mask in &doc.masks {
        if let Err(e) = edit_masks::validate_mask(doc, mask) {
            errors.push(Issue::new("bad-mask", e).mask(&mask.id));
        }
        if !used.contains(mask.source_id.as_str()) {
            warnings.push(
                Issue::new(
                    "mask-unused-source",
                    format!(
                        "mask {} covers source {}, which no clip uses",
                        mask.id, mask.source_id
                    ),
                )
                .mask(&mask.id),
            );
        }
    }
    if errors.is_empty() {
        let placeholder = Path::new("/kc-validate/tapdot");
        if let Err(e) = build_render_args(doc, "/kc-validate/out.mp4", false, Some(placeholder)) {
            errors.push(Issue::new("render", e));
        }
    }
    Validation {
        ok: errors.is_empty(),
        version: doc_version(doc),
        total_frames,
        duration_ms,
        fps,
        width: doc.settings.width,
        height: doc.settings.height,
        clips,
        taps,
        errors,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> EditDoc {
        EditDoc {
            version: 1,
            name: "cut".into(),
            sources: vec![EditSource {
                id: "s1".into(),
                rel: "assets/a.mp4".into(),
                kind: EditSourceKind::Video,
                width: 1920,
                height: 1080,
                fps: 60.0,
                duration_ms: 10_000,
                abs: "/abs/a.mp4".into(),
            }],
            settings: EditSettings {
                width: 1920,
                height: 1080,
                fps: 60.0,
            },
            clips: vec![EditClip {
                id: "c1".into(),
                source_id: "s1".into(),
                in_ms: 0,
                out_ms: 1000,
                speed: 1.0,
                start_ms: 0,
                hold_ms: None,
                crop: None,
                zoom: None,
            }],
            taps: Vec::new(),
            tap_style: None,
            tap_color: None,
            tap_size: None,
            masks: Vec::new(),
            reference: None,
        }
    }

    /// A corrupt document's absurd rate or key times saturate the frame maths instead of overflowing it.
    #[test]
    fn absurd_rates_and_key_times_saturate_instead_of_overflowing() {
        let mut fast = doc();
        fast.settings.fps = 1e15;
        fast.clips.push(EditClip {
            id: "c2".into(),
            in_ms: 1000,
            out_ms: 2000,
            start_ms: 1000,
            ..fast.clips[0].clone()
        });
        let (_, total) = build_render_args(&fast, "/out/x.mp4", false, None).unwrap();
        assert_eq!(total, u32::MAX);

        let mut keyed = doc();
        keyed.settings.fps = 1e6;
        let key = |t_ms: i64, rect: [f64; 4]| EditZoomKey {
            t_ms,
            rect,
            ease: None,
        };
        keyed.clips[0].zoom = Some(EditZoom {
            keys: vec![
                key(i64::MIN / 2, [0.0, 0.0, 1.0, 1.0]),
                key(i64::MAX / 2, [0.25, 0.25, 0.5, 0.5]),
            ],
        });
        assert!(build_render_args(&keyed, "/out/x.mp4", false, None).is_ok());
    }

    #[test]
    fn hardware_lane_hwaccels_each_input_and_encodes_by_bitrate() {
        let (args, _) = build_render_args(&doc(), "/out/x.mp4", true, None).unwrap();
        for (i, a) in args.iter().enumerate() {
            if a == "-i" {
                assert_eq!(args[i - 8], "-hwaccel");
                assert_eq!(args[i - 7], "videotoolbox");
            }
        }
        assert!(args.windows(2).any(|w| w == ["-c:v", "h264_videotoolbox"]));
        assert!(args.windows(2).any(|w| w == ["-b:v", "31104k"]));
        assert!(!args.contains(&"-crf".to_string()));
        assert!(!args.contains(&"-preset".to_string()));
    }

    #[test]
    fn software_lane_normalises_the_source_and_cuts_exact_frames() {
        let (args, total) = build_render_args(&doc(), "/out/x.mp4", false, None).unwrap();
        assert_eq!(total, 60);
        let expected: Vec<String> = [
            "-y",
            "-nostdin",
            "-loglevel",
            "error",
            "-progress",
            "pipe:1",
            "-protocol_whitelist",
            "file,pipe",
            "-format_whitelist",
            crate::media_input::AV_DEMUXERS,
            "-codec_whitelist",
            crate::media_input::AV_DECODERS,
            "-i",
            "/abs/a.mp4",
            "-filter_complex",
            "[0:v]fps=60:start_time=0[src0_0];[src0_0]trim=start=0.000000:end=1.000000,setpts=(PTS-STARTPTS)/1,tpad=stop_mode=clone:stop=60,fps=60,trim=end_frame=60,setpts=PTS-STARTPTS,scale=1920:1080:force_original_aspect_ratio=decrease,pad=1920:1080:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1[v0];[v0]concat=n=1:v=1:a=0[outv]",
            "-map",
            "[outv]",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "18",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            "-an",
            "/out/x.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
    }

    #[test]
    fn freeze_clips_clone_one_frame_and_count_hold_frames() {
        let mut d = doc();
        d.clips.push(EditClip {
            id: "c2".into(),
            source_id: "s1".into(),
            in_ms: 500,
            out_ms: 500,
            speed: 1.0,
            start_ms: 1000,
            hold_ms: Some(2000),
            crop: None,
            zoom: None,
        });
        let (args, total) = build_render_args(&d, "/out/x.mp4", false, None).unwrap();
        assert_eq!(total, 60 + 120); // 1s of source + 2s hold at 60fps
        let filter = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        assert!(filter.contains("[0:v]fps=60:start_time=0,split=2[src0_0][src0_1];"));
        assert!(filter.contains(
            "[src0_1]trim=start=0.500000:duration=0.5,select=eq(n\\,0),setpts=PTS-STARTPTS,\
             tpad=stop_mode=clone:stop=120,fps=60,trim=end_frame=120,setpts=PTS-STARTPTS,"
        ));
        assert!(filter.contains("concat=n=2"));
    }

    #[test]
    fn clips_are_cut_on_the_cumulative_frame_grid() {
        // Two 508.5 ms halves round to 31 frames each on their own but to 61 together: the grid hands out 31 + 30, so the cut lands on the timeline instead of half a frame past it.
        let mut d = doc();
        d.clips[0].out_ms = 1017;
        d.clips[0].speed = 2.0;
        d.clips.push(EditClip {
            id: "c2".into(),
            source_id: "s1".into(),
            in_ms: 2000,
            out_ms: 3017,
            speed: 2.0,
            start_ms: 509,
            hold_ms: None,
            crop: None,
            zoom: None,
        });
        let (args, total) = build_render_args(&d, "/out/x.mp4", false, None).unwrap();
        assert_eq!(total, 61);
        let filter = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        assert!(filter.contains("[0:v]fps=60:start_time=0,split=2[src0_0][src0_1];"));
        assert!(filter.contains(
            "[src0_0]trim=start=0.000000:end=1.017000,setpts=(PTS-STARTPTS)/2,\
             tpad=stop_mode=clone:stop=31,fps=60,trim=end_frame=31,"
        ));
        assert!(filter.contains(
            "[src0_1]trim=start=2.000000:end=3.017000,setpts=(PTS-STARTPTS)/2,\
             tpad=stop_mode=clone:stop=30,fps=60,trim=end_frame=30,"
        ));
    }

    #[test]
    fn a_variable_frame_rate_source_seeds_a_sixty_fps_edit() {
        let probe = |fps: f64, vfr: bool| media::ProbeInfo {
            kind: "video".into(),
            width: 1206,
            height: 2622,
            fps,
            duration_ms: 264_472,
            vfr,
            ..Default::default()
        };
        assert_eq!(edit_fps(&probe(15.196, true)), 60.0);
        assert_eq!(edit_fps(&probe(30.0, false)), 30.0);
        assert_eq!(edit_fps(&probe(0.0, false)), 60.0);
    }

    /// An image source added to `doc()`, plus a clip holding it for `hold_ms`.
    fn with_image(hold_ms: u64) -> EditDoc {
        let mut d = doc();
        d.sources.push(EditSource {
            id: "s2".into(),
            rel: "assets/shot.png".into(),
            kind: EditSourceKind::Image,
            width: 1080,
            height: 1920,
            fps: 0.0,
            duration_ms: 0,
            abs: "/abs/shot.png".into(),
        });
        d.clips.push(EditClip {
            id: "c2".into(),
            source_id: "s2".into(),
            in_ms: 0,
            out_ms: 0,
            speed: 1.0,
            start_ms: 1000,
            hold_ms: Some(hold_ms),
            crop: None,
            zoom: None,
        });
        d
    }

    #[test]
    fn image_clips_loop_the_still_for_their_hold_and_concat_with_video() {
        let (args, total) =
            build_render_args(&with_image(2000), "/out/x.mp4", false, None).unwrap();
        assert_eq!(total, 60 + 120); // 1s of source + a 2s still at 60fps
        let i = args.iter().position(|a| a == "-loop").unwrap();
        let mut expected: Vec<String> = ["-loop", "1", "-framerate", "60", "-t", "2.000000"]
            .map(String::from)
            .to_vec();
        expected.extend(crate::media_input::untrusted_input(Path::new(
            "/abs/shot.png",
        )));
        assert_eq!(args[i..i + expected.len()], expected[..]);
        let filter = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        assert!(filter.contains(
            "[1:v]tpad=stop_mode=clone:stop=120,fps=60,trim=end_frame=120,setpts=PTS-STARTPTS,"
        ));
        // A still has no span, so nothing picks a frame out of it.
        assert!(!filter.contains("select=eq(n\\,0)"));
        assert!(filter.contains("concat=n=2"));
    }

    #[test]
    fn a_reused_still_takes_one_looped_input_per_clip_and_never_hardware_decodes() {
        let mut d = with_image(2000);
        d.clips.push(EditClip {
            id: "c3".into(),
            source_id: "s2".into(),
            in_ms: 0,
            out_ms: 0,
            speed: 1.0,
            start_ms: 3000,
            hold_ms: Some(5000),
            crop: None,
            zoom: None,
        });
        let (args, total) = build_render_args(&d, "/out/x.mp4", true, None).unwrap();
        assert_eq!(total, 60 + 120 + 300);
        // One looped input per still clip, each cut to its own hold: no split queues duplicated frames.
        assert_eq!(args.iter().filter(|a| *a == "-i").count(), 3);
        let holds: Vec<&str> = args
            .windows(2)
            .filter(|w| w[0] == "-t")
            .map(|w| w[1].as_str())
            .collect();
        assert_eq!(holds, ["2.000000", "5.000000"]);
        // Hardware decode rides the video input only.
        assert_eq!(args.iter().filter(|a| *a == "-hwaccel").count(), 1);
        let filter = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        assert!(filter.contains("[1:v]tpad=stop_mode=clone:stop=120,fps=60,trim=end_frame=120"));
        assert!(filter.contains("[2:v]tpad=stop_mode=clone:stop=300,fps=60,trim=end_frame=300"));
        assert!(filter.contains("concat=n=3"));
    }

    #[test]
    fn an_image_source_without_a_kind_loads_as_a_video() {
        let doc: EditDoc = serde_json::from_str(
            r#"{"version":1,"name":"cut","sources":[{"id":"s1","rel":"assets/a.mp4","width":1920,
             "height":1080,"fps":60,"durationMs":1000}],"settings":{"width":1920,"height":1080,
             "fps":60},"clips":[{"id":"c1","sourceId":"s1","inMs":0,"outMs":1000,"speed":1,
             "startMs":0}]}"#,
        )
        .unwrap();
        assert_eq!(doc.sources[0].kind, EditSourceKind::Video);
    }

    #[test]
    fn tap_overlay_adds_one_input_and_enable_window_per_visible_tap() {
        let mut d = doc();
        d.taps.push(EditTap {
            id: "t1".into(),
            source_id: "s1".into(),
            source_ms: 500,
            pos: [0.25, 0.75],
        });
        let (args, _) =
            build_render_args(&d, "/out/x.mp4", false, Some(Path::new("/cache/tapdot"))).unwrap();
        let its = args.iter().position(|a| a == "-itsoffset").unwrap();
        assert_eq!(
            args[its..its + 6],
            [
                "-itsoffset",
                "0.500000",
                "-framerate",
                "60",
                "-i",
                "/cache/tapdot/target/tapdot_%02d.png"
            ]
            .map(String::from)
        );
        let filter = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        // 109 = round(1080 * 0.07 * 1.15 * 1.25); the window clamps at the 1s clip end.
        assert!(filter.contains(
            ";[1:v]format=rgba,colorchannelmixer=rr=0.250980:gg=0.611765:bb=1.000000,\
             scale=109:109:flags=lanczos[dot0];"
        ));
        assert!(filter.contains("[outv][dot0]overlay=x=480.000-overlay_w/2:y=810.000-overlay_h/2:"));
        assert!(filter.contains("eof_action=pass:enable='between(t\\,0.500000\\,1.000000)'[tapv0]"));
        assert!(args.windows(2).any(|w| w == ["-map", "[tapv0]"]));
    }

    #[test]
    fn tap_overlay_on_a_padded_clip_uses_ffmpeg_rounded_geometry() {
        // A portrait source in the landscape canvas: ffmpeg scales it to 608x1080 (av_rescale
        // rounds 607.5 up) with a 656px pad offset; the overlay centre must match that geometry.
        let mut d = doc();
        d.sources.push(EditSource {
            id: "s2".into(),
            rel: "assets/b.mp4".into(),
            kind: EditSourceKind::Video,
            width: 1080,
            height: 1920,
            fps: 60.0,
            duration_ms: 10_000,
            abs: "/abs/b.mp4".into(),
        });
        d.clips.push(EditClip {
            id: "c2".into(),
            source_id: "s2".into(),
            in_ms: 0,
            out_ms: 1000,
            speed: 1.0,
            start_ms: 1000,
            hold_ms: None,
            crop: None,
            zoom: None,
        });
        d.taps.push(EditTap {
            id: "t1".into(),
            source_id: "s2".into(),
            source_ms: 500,
            pos: [0.25, 0.75],
        });
        let (args, _) =
            build_render_args(&d, "/out/x.mp4", false, Some(Path::new("/cache/tapdot"))).unwrap();
        let filter = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        // x = 656 + 0.25 * 608, y = 0 + 0.75 * 1080.
        assert!(filter.contains("[outv][dot0]overlay=x=808.000-overlay_w/2:y=810.000-overlay_h/2:"));
    }

    fn odd_source(width: u32, height: u32) -> EditSource {
        EditSource {
            width,
            height,
            ..doc().sources[0].clone()
        }
    }

    #[test]
    fn crops_cut_even_pixels_inside_the_frame_like_edit_math_ts() {
        let phone = odd_source(1179, 2556);
        assert_eq!(crop_px([0.0, 0.0, 1.0, 1.0], &phone), [0, 0, 1178, 2556]);
        assert_eq!(
            crop_px([0.99, 0.99, 0.5, 0.5], &phone),
            [588, 1278, 590, 1278]
        );
        assert_eq!(crop_px([-0.2, 0.5, 0.001, 2.0], &phone), [0, 0, 2, 2556]);
        assert_eq!(
            crop_px([0.1, 0.2, 0.5, 0.25], &odd_source(1170, 2532)),
            [118, 506, 586, 634]
        );
    }

    #[test]
    fn a_crop_cuts_after_the_retime_and_before_the_letterbox() {
        let mut d = doc();
        d.clips[0].crop = Some([0.25, 0.1, 0.3, 0.5]);
        d.clips.push(EditClip {
            id: "c2".into(),
            start_ms: 1000,
            crop: None,
            zoom: None,
            ..d.clips[0].clone()
        });
        let (args, total) = build_render_args(&d, "/out/x.mp4", false, None).unwrap();
        let filter = filter_of(&args);
        assert_eq!(total, 120);
        assert!(filter.contains(
            "[src0_0]trim=start=0.000000:end=1.000000,setpts=(PTS-STARTPTS)/1,tpad=stop_mode=clone:stop=60,\
             fps=60,trim=end_frame=60,setpts=PTS-STARTPTS,crop=576:540:480:108,\
             scale=1920:1080:force_original_aspect_ratio=decrease,"
        ));
        assert!(filter.contains("setpts=PTS-STARTPTS,scale=1920:1080:force_original_aspect_ratio=decrease,pad=1920:1080:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1[v1];"));
        assert_eq!(filter.matches("crop=").count(), 1);
    }

    #[test]
    fn taps_map_through_the_crop_then_the_letterbox_and_drop_outside_it() {
        let mut d = doc();
        // The middle half of the width: 960x1080 letterboxed to 960x1080 at x 480.
        d.clips[0].crop = Some([0.25, 0.0, 0.5, 1.0]);
        for (id, pos) in [
            ("t1", [0.5, 0.25]),
            ("t2", [0.1, 0.5]),
            ("t3", [0.625, 1.0]),
        ] {
            d.taps.push(EditTap {
                id: id.into(),
                source_id: "s1".into(),
                source_ms: 200,
                pos,
            });
        }
        let (args, _) =
            build_render_args(&d, "/out/x.mp4", false, Some(Path::new("/cache/tapdot"))).unwrap();
        let filter = filter_of(&args);
        assert_eq!(args.iter().filter(|a| *a == "-itsoffset").count(), 2);
        // u = (0.5 * 1920 - 480) / 960, so x = 480 + 0.5 * 960 and y = 0.25 * 1080.
        assert!(filter.contains("[outv][dot0]overlay=x=960.000-overlay_w/2:y=270.000-overlay_h/2:"));
        // u = (0.625 * 1920 - 480) / 960 = 0.75, so x = 480 + 720.
        assert!(
            filter.contains("[tapv0][dot1]overlay=x=1200.000-overlay_w/2:y=1080.000-overlay_h/2:")
        );
        let sorted: Vec<&EditClip> = d.clips.iter().collect();
        let ids: Vec<&str> = tap_windows(&sorted, &d.taps, 60.0)
            .iter()
            .map(|(t, ..)| t.id.as_str())
            .collect();
        assert_eq!(ids, ["t1", "t3"]);
    }

    #[test]
    fn a_crop_that_cannot_render_as_drawn_fails_validation_and_the_render() {
        let dir = temp_project("bad-crop");
        std::fs::write(dir.join("assets/a.mp4"), b"x").unwrap();
        let mut d = doc();
        d.clips[0].crop = Some([0.6, 0.0, 0.6, 1.0]);
        let report = validate_doc(&dir, &d, Some("cut"));
        assert_eq!(report.errors[0].code, "bad-crop");
        assert_eq!(report.version, 3);
        assert!(build_render_args(&d, "/out/x.mp4", false, None)
            .unwrap_err()
            .contains("outside its source frame"));
        d.clips[0].crop = Some([0.0, 0.0, 1.0, 1.0]);
        d.sources[0].width = 1;
        assert!(build_render_args(&d, "/out/x.mp4", false, None)
            .unwrap_err()
            .contains("no pixel size"));
        d.sources[0].width = 1920;
        assert!(validate_doc(&dir, &d, Some("cut")).ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    const FULL: [f64; 4] = [0.0, 0.0, 1.0, 1.0];
    const QUAD: [f64; 4] = [0.25, 0.25, 0.5, 0.5];
    const SMOOTH: Option<EditZoomEase> = Some(EditZoomEase::Smooth);

    fn key(t_ms: i64, rect: [f64; 4], ease: Option<EditZoomEase>) -> EditZoomKey {
        EditZoomKey { t_ms, rect, ease }
    }

    fn zoom(keys: Vec<EditZoomKey>) -> Option<EditZoom> {
        Some(EditZoom { keys })
    }

    #[test]
    fn a_zoom_that_never_moves_renders_exactly_like_its_crop() {
        let rect = [0.25, 0.1, 0.3, 0.5];
        let mut cropped = doc();
        cropped.clips[0].crop = Some(rect);
        let (crop_args, _) = build_render_args(&cropped, "/out/x.mp4", false, None).unwrap();
        for keys in [
            vec![key(300, rect, None)],
            vec![key(0, rect, SMOOTH), key(500, rect, None)],
        ] {
            let mut d = doc();
            d.clips[0].zoom = zoom(keys);
            let (args, _) = build_render_args(&d, "/out/x.mp4", false, None).unwrap();
            assert_eq!(filter_of(&args), filter_of(&crop_args));
        }
    }

    #[test]
    fn a_moving_zoom_glides_through_perspective_after_the_retime() {
        let mut d = doc();
        d.clips[0].zoom = zoom(vec![key(0, FULL, SMOOTH), key(500, QUAD, None)]);
        let (args, total) = build_render_args(&d, "/out/x.mp4", false, None).unwrap();
        let filter = filter_of(&args);
        assert_eq!(total, 60);
        let p = "clip(((in-1)+0)/30,0,1)";
        let s = format!("{p}*{p}*(3-2*{p})");
        let (x, y) = (format!("(0+480*{s})"), format!("(0+270*{s})"));
        let (w, h) = (format!("(1920-960*{s})"), format!("(1080-540*{s})"));
        let ox = format!("({x}+0.5*({w}/1920-1))");
        let oy = format!("({y}+0.5*({h}/1080-1))");
        assert!(
            filter.contains(&format!(
                "setpts=PTS-STARTPTS,format=yuv444p,perspective=x0='{ox}':y0='{oy}':\
                 x1='{ox}+{w}':y1='{oy}':x2='{ox}':y2='{oy}+{h}':x3='{ox}+{w}':y3='{oy}+{h}':\
                 sense=source:interpolation=cubic:eval=frame,scale=1920:1080,format=yuv420p,setsar=1[v0];"
            )),
            "{filter}"
        );
        assert!(!filter.contains("force_original_aspect_ratio"));
    }

    #[test]
    fn the_fixed_frame_stage_is_the_same_glide_with_a_literal_frame() {
        let source = &doc().sources[0];
        let keys = [
            GlideKey {
                frame: -3,
                rect: [0.0, 0.0, 1920.0, 1080.0],
                smooth: false,
            },
            GlideKey {
                frame: 57,
                rect: [480.0, 270.0, 960.0, 540.0],
                smooth: true,
            },
        ];
        let fixed = zoom_stage(&keys, source, 1920, 1080, Some(12));
        assert!(fixed.contains("clip(((12)+3)/60,0,1)") && fixed.contains("eval=init"));
        assert_eq!(
            fixed
                .replace("(12)", "(in-1)")
                .replace("eval=init", "eval=frame"),
            zoom_stage(&keys, source, 1920, 1080, None)
        );
    }

    #[test]
    fn zoom_framing_glides_on_output_frames_like_edit_math_ts() {
        let z = EditZoom {
            keys: vec![
                key(0, FULL, SMOOTH),
                key(1000, QUAD, None),
                key(2000, [0.5, 0.5, 0.25, 0.25], None),
            ],
        };
        let keys = glide_keys(&z, 60.0, None);
        // edit-vectors.json: zoomRectAt on this clip at 500 and 1500.5 ms.
        assert_eq!(
            glide_at(&keys, 500.0 * 60.0 / 1000.0),
            [0.125, 0.125, 0.75, 0.75]
        );
        assert_eq!(
            glide_at(&keys, 1500.5 * 60.0 / 1000.0),
            [
                0.37512500000000004,
                0.37512500000000004,
                0.37487499999999996,
                0.37487499999999996
            ]
        );
        assert_eq!(glide_at(&keys, -6.0), FULL);
        assert_eq!(glide_at(&keys, 540.0), [0.5, 0.5, 0.25, 0.25]);
    }

    #[test]
    fn taps_take_a_moving_zoom_s_framing_as_they_land_and_drop_outside_it() {
        let mut d = doc();
        d.clips[0].out_ms = 2000;
        d.clips[0].zoom = zoom(vec![key(0, FULL, None), key(1000, QUAD, None)]);
        for (id, source_ms, pos) in [("t1", 500, [0.5, 0.25]), ("t2", 1500, [0.2, 0.5])] {
            d.taps.push(EditTap {
                id: id.into(),
                source_id: "s1".into(),
                source_ms,
                pos,
            });
        }
        let (args, _) =
            build_render_args(&d, "/out/x.mp4", false, Some(Path::new("/cache/tapdot"))).unwrap();
        assert_eq!(args.iter().filter(|a| *a == "-itsoffset").count(), 1);
        // Half way in, the framing is [240, 135, 1440, 810]: u = (960 - 240) / 1440, v = (270 - 135) / 810.
        assert!(filter_of(&args)
            .contains("[outv][dot0]overlay=x=960.000-overlay_w/2:y=180.000-overlay_h/2:"));
    }

    #[test]
    fn a_zoom_that_cannot_render_as_drawn_fails_validation_and_the_render() {
        let dir = temp_project("bad-zoom");
        std::fs::write(dir.join("assets/a.mp4"), b"x").unwrap();
        let mut d = doc();
        let good = zoom(vec![key(0, FULL, None), key(500, QUAD, None)]);
        for (framing, crop, why) in [
            (
                zoom(vec![key(0, [0.6, 0.0, 0.6, 1.0], None)]),
                None,
                "outside its source frame",
            ),
            (
                zoom(vec![key(500, QUAD, None), key(504, FULL, None)]),
                None,
                "two on one output frame",
            ),
            (zoom(Vec::new()), None, "no keys"),
            (good.clone(), Some(FULL), "both a crop and zoom keys"),
        ] {
            (d.clips[0].zoom, d.clips[0].crop) = (framing, crop);
            let report = validate_doc(&dir, &d, Some("cut"));
            assert!(report.errors.iter().any(|e| e.code == "bad-zoom"), "{why}");
            assert!(build_render_args(&d, "/out/x.mp4", false, None)
                .unwrap_err()
                .contains(why));
        }
        (d.clips[0].zoom, d.clips[0].crop) = (good, None);
        assert!(validate_doc(&dir, &d, Some("cut")).ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_zoomed_doc_is_written_as_version_three_and_round_trips() {
        let mut d = doc();
        d.clips[0].zoom = zoom(vec![key(-17, QUAD, SMOOTH), key(500, FULL, None)]);
        assert_eq!(doc_version(&d), 3);
        let text = String::from_utf8(doc_bytes(&d).unwrap()).unwrap();
        assert!(text.contains("\"tMs\": -17") && text.contains("\"ease\": \"smooth\""));
        assert_eq!(text.matches("ease").count(), 1);
        let read = parse_doc(&text).unwrap();
        let keys = &read.clips[0].zoom.as_ref().unwrap().keys;
        assert_eq!(
            (keys[0].t_ms, keys[0].ease, keys[1].ease),
            (-17, SMOOTH, None)
        );
    }

    #[test]
    fn floats_read_exactly_so_writing_is_a_fixed_point() {
        let text = include_str!("../fuzz/seeds/edit_doc/float-drift.json");
        let read = parse_doc(text).unwrap();
        let rect = read.clips[0].zoom.as_ref().unwrap().keys[0].rect;
        assert_eq!(rect[0], "0.99634467830471407".parse::<f64>().unwrap());
        assert_eq!(rect[2], "1.17475978290269373e89".parse::<f64>().unwrap());
        let bytes = doc_bytes(&read).unwrap();
        let again = parse_doc(std::str::from_utf8(&bytes).unwrap()).unwrap();
        assert_eq!(doc_bytes(&again).unwrap(), bytes);
    }

    #[test]
    fn tap_style_picks_its_dir_and_colour_tints_the_frames() {
        let mut d = doc();
        d.taps.push(EditTap {
            id: "t1".into(),
            source_id: "s1".into(),
            source_ms: 500,
            pos: [0.5, 0.5],
        });
        d.tap_style = Some("target".into());
        d.tap_color = Some("terracotta".into());
        let (args, _) =
            build_render_args(&d, "/out/x.mp4", false, Some(Path::new("/cache/tapdot"))).unwrap();
        assert!(args.contains(&"/cache/tapdot/target/tapdot_%02d.png".to_string()));
        let filter = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        assert!(filter.contains("colorchannelmixer=rr=0.886275:gg=0.447059:bb=0.356863"));
        // Unknown ids fall back to the defaults (target, blue).
        d.tap_style = Some("not-a-style".into());
        d.tap_color = Some("not-a-colour".into());
        let (args, _) =
            build_render_args(&d, "/out/x.mp4", false, Some(Path::new("/cache/tapdot"))).unwrap();
        assert!(args.contains(&"/cache/tapdot/target/tapdot_%02d.png".to_string()));
        let filter = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        assert!(filter.contains("colorchannelmixer=rr=0.250980:gg=0.611765:bb=1.000000"));
    }

    #[test]
    fn tap_size_scales_the_overlay() {
        let mut d = doc();
        d.taps.push(EditTap {
            id: "t1".into(),
            source_id: "s1".into(),
            source_ms: 500,
            pos: [0.5, 0.5],
        });
        d.tap_size = Some(2.0);
        let (args, _) =
            build_render_args(&d, "/out/x.mp4", false, Some(Path::new("/cache/tapdot"))).unwrap();
        let filter = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        // 174 = round(1080 * 0.07 * 1.15 * 2)
        assert!(filter.contains("scale=174:174"));
    }

    #[test]
    fn taps_off_every_clip_or_without_a_dot_dir_change_nothing() {
        let mut d = doc();
        d.taps.push(EditTap {
            id: "t1".into(),
            source_id: "s1".into(),
            source_ms: 5000, // outside the clip's [0, 1000) span
            pos: [0.5, 0.5],
        });
        let (with_dir, _) =
            build_render_args(&d, "/out/x.mp4", false, Some(Path::new("/cache/tapdot"))).unwrap();
        let (baseline, _) = build_render_args(&doc(), "/out/x.mp4", false, None).unwrap();
        assert_eq!(with_dir, baseline);
    }

    fn solid_mask() -> EditMask {
        EditMask {
            id: "m1".into(),
            source_id: "s1".into(),
            style: EditMaskStyle::Solid,
            strength: None,
            color: None,
            start_ms: 0,
            end_ms: 1000,
            fade_in_ms: None,
            fade_out_ms: None,
            keys: vec![EditMaskKey {
                source_ms: 0,
                rect: [0.1, 0.2, 0.3, 0.4],
            }],
        }
    }

    #[test]
    fn an_unmasked_doc_stays_version_one_and_writes_no_masks_key() {
        let text = serde_json::to_string(&doc()).unwrap();
        assert!(!text.contains("masks"));
        assert_eq!(doc_version(&doc()), 1);
        assert_eq!(parse_doc(&text).unwrap().version, 1);
    }

    #[test]
    fn a_masked_doc_is_written_as_version_two_and_drops_back_without_masks() {
        let dir = std::env::temp_dir().join(format!("kc-edit-version-{}", std::process::id()));
        let path = dir.join("edits/cut.json");
        let mut d = doc();
        d.masks.push(solid_mask());
        write_doc_checked(&dir, "cut", &d, None).unwrap();
        let read = read_doc(&path).unwrap();
        assert_eq!(read.version, 2);
        assert_eq!(read.masks.len(), 1);
        assert_eq!(read.masks[0].style, EditMaskStyle::Solid);
        d.masks.clear();
        write_doc_checked(&dir, "cut", &d, None).unwrap();
        assert_eq!(read_doc(&path).unwrap().version, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_doc_accepts_version_three_and_refuses_four() {
        let mut d = doc();
        d.masks.push(solid_mask());
        d.version = 2;
        assert!(parse_doc(&serde_json::to_string(&d).unwrap()).is_ok());
        d.version = 3;
        assert!(parse_doc(&serde_json::to_string(&d).unwrap()).is_ok());
        d.version = 4;
        let err = parse_doc(&serde_json::to_string(&d).unwrap()).unwrap_err();
        assert!(err.contains("needs a newer Kookaburra Cut"));
    }

    #[test]
    fn a_cropped_doc_is_written_as_version_three_and_drops_back_without_a_crop() {
        let dir = temp_project("crop-version");
        let path = dir.join("edits/cut.json");
        let mut d = doc();
        d.masks.push(solid_mask());
        d.clips[0].crop = Some([0.25, 0.0, 0.5, 1.0]);
        write_doc_checked(&dir, "cut", &d, None).unwrap();
        let read = read_doc(&path).unwrap();
        assert_eq!(
            (read.version, read.clips[0].crop),
            (3, Some([0.25, 0.0, 0.5, 1.0]))
        );
        d.clips[0].crop = None;
        write_doc_checked(&dir, "cut", &d, None).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(read_doc(&path).unwrap().version, 2);
        assert!(!text.contains("crop") && !text.contains("fade"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mask_fades_stay_version_two_and_round_trip() {
        let mut d = doc();
        let mut m = solid_mask();
        m.fade_in_ms = Some(250);
        m.fade_out_ms = Some(400);
        d.masks.push(m);
        assert_eq!(doc_version(&d), 2);
        let text = String::from_utf8(doc_bytes(&d).unwrap()).unwrap();
        assert!(text.contains("\"fadeInMs\": 250") && text.contains("\"fadeOutMs\": 400"));
        let read = parse_doc(&text).unwrap();
        assert_eq!(
            (read.masks[0].fade_in_ms, read.masks[0].fade_out_ms),
            (Some(250), Some(400))
        );
    }

    fn filter_of(args: &[String]) -> &str {
        &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1]
    }

    #[test]
    fn a_masked_source_is_covered_before_the_split_so_freezes_inherit_it() {
        let mut d = doc();
        d.clips.push(EditClip {
            id: "c2".into(),
            source_id: "s1".into(),
            in_ms: 500,
            out_ms: 500,
            speed: 1.0,
            start_ms: 1000,
            hold_ms: Some(2000),
            crop: None,
            zoom: None,
        });
        d.masks.push(solid_mask());
        let (args, _) = build_render_args(&d, "/out/x.mp4", false, None).unwrap();
        let filter = filter_of(&args);
        assert!(filter.starts_with("[0:v]fps=60:start_time=0[n0];[n0]drawbox="));
        assert!(filter.contains("[m0];[m0]split=2[src0_0][src0_1];"));
        assert!(filter.contains("[src0_1]trim=start=0.500000:duration=0.5,select=eq(n\\,0)"));
    }

    #[test]
    fn a_single_use_masked_source_ends_its_chain_on_the_clip_label() {
        let mut d = doc();
        d.masks.push(solid_mask());
        let (args, _) = build_render_args(&d, "/out/x.mp4", false, None).unwrap();
        let filter = filter_of(&args);
        assert!(filter.contains(":t=fill:enable='gte(t\\,-0.016667)*lt(t\\,1.016667)'[src0_0];"));
        assert!(!filter.contains("split"));
    }

    #[test]
    fn every_clip_of_a_masked_still_is_chained() {
        let mut d = with_image(2000);
        d.clips.push(EditClip {
            id: "c3".into(),
            source_id: "s2".into(),
            in_ms: 0,
            out_ms: 0,
            speed: 1.0,
            start_ms: 3000,
            hold_ms: Some(1000),
            crop: None,
            zoom: None,
        });
        let mut m = solid_mask();
        m.source_id = "s2".into();
        d.masks.push(m);
        let (args, _) = build_render_args(&d, "/out/x.mp4", false, None).unwrap();
        let filter = filter_of(&args);
        assert!(filter.contains("[1:v]format=yuv444p[i1444];[i1444]drawbox="));
        assert!(filter.contains("[im1]tpad=stop_mode=clone:stop=120,"));
        assert!(filter.contains("[2:v]format=yuv444p[i2444];[i2444]drawbox="));
        assert!(filter.contains("[im2]tpad=stop_mode=clone:stop=60,"));
        // The video source carries no mask and keeps its plain normalisation.
        assert!(filter.starts_with("[0:v]fps=60:start_time=0[src0_0];"));
    }

    #[test]
    fn a_mask_on_a_source_no_clip_uses_changes_nothing() {
        let mut d = doc();
        d.sources.push(EditSource {
            id: "s2".into(),
            rel: "assets/b.mp4".into(),
            kind: EditSourceKind::Video,
            width: 1920,
            height: 1080,
            fps: 60.0,
            duration_ms: 10_000,
            abs: "/abs/b.mp4".into(),
        });
        let mut m = solid_mask();
        m.source_id = "s2".into();
        d.masks.push(m);
        let (masked, _) = build_render_args(&d, "/out/x.mp4", false, None).unwrap();
        let (baseline, _) = build_render_args(&doc(), "/out/x.mp4", false, None).unwrap();
        assert_eq!(masked, baseline);
    }

    #[test]
    fn both_encode_lanes_bake_the_same_masks() {
        let mut d = doc();
        d.masks.push(solid_mask());
        let (hw, _) = build_render_args(&d, "/out/x.mp4", true, None).unwrap();
        let (sw, _) = build_render_args(&d, "/out/x.mp4", false, None).unwrap();
        assert_eq!(filter_of(&hw), filter_of(&sw));
    }

    #[test]
    fn a_mask_that_cannot_render_exactly_fails_the_render() {
        let mut d = doc();
        let mut m = solid_mask();
        m.color = Some("#00000g".into());
        d.masks.push(m);
        assert!(build_render_args(&d, "/out/x.mp4", false, None).is_err());
        d.masks[0].color = None;
        d.masks[0].keys.clear();
        assert!(build_render_args(&d, "/out/x.mp4", false, None).is_err());
    }

    fn temp_project(tag: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "kc-edit-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("project.json"), "{}").unwrap();
        dir
    }

    #[test]
    fn doc_bytes_are_the_old_write_doc_bytes_with_the_version_stamped() {
        let legacy = |doc: &EditDoc| {
            let mut stamped = doc.clone();
            stamped.version = doc_version(doc);
            serde_json::to_string_pretty(&stamped).unwrap() + "\n"
        };
        let mut d = doc();
        d.version = 7;
        let bytes = doc_bytes(&d).unwrap();
        assert_eq!(bytes, legacy(&d).into_bytes());
        let text = String::from_utf8(bytes).unwrap();
        assert!(
            text.starts_with("{\n  \"version\": 1,\n  \"name\": \"cut\",\n"),
            "{text}"
        );
        assert!(text.ends_with("}\n") && !text.ends_with("\n\n"));
        d.masks.push(solid_mask());
        assert_eq!(doc_bytes(&d).unwrap(), legacy(&d).into_bytes());
        assert!(String::from_utf8(doc_bytes(&d).unwrap())
            .unwrap()
            .contains("\"version\": 2"));
        let dir = temp_project("bytes");
        let landed = write_doc_checked(&dir, "cut", &d, None).unwrap();
        let on_disk = std::fs::read(dir.join("edits/cut.json")).unwrap();
        assert_eq!(on_disk, doc_bytes(&d).unwrap());
        assert_eq!(landed.hash, live_edits::content_hash(&on_disk));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checked_writes_refuse_a_stale_base_and_create_only_when_absent() {
        let dir = temp_project("base");
        let d = doc();
        let first = write_doc_checked(&dir, "cut", &d, Some(live_edits::ABSENT_BASE)).unwrap();
        assert_eq!(first.before, None);
        let again = write_doc_checked(&dir, "cut", &d, Some(live_edits::ABSENT_BASE))
            .err()
            .unwrap();
        assert_eq!(again, "conflict: edits/cut.json changed outside the editor");
        let mut changed = d.clone();
        changed.clips[0].out_ms = 900;
        let second = write_doc_checked(&dir, "cut", &changed, Some(&first.hash)).unwrap();
        assert_eq!(second.before, Some(first.stamp.clone()));
        let stale = write_doc_checked(&dir, "cut", &d, Some(&first.hash))
            .err()
            .unwrap();
        assert!(stale.starts_with(live_edits::CONFLICT_PREFIX), "{stale}");
        assert_eq!(
            read_doc(&edit_path(&dir, "cut")).unwrap().clips[0].out_ms,
            900
        );
        // No base is the legacy unconditional autosave.
        write_doc_checked(&dir, "cut", &d, None).unwrap();
        assert_eq!(
            read_doc(&edit_path(&dir, "cut")).unwrap().clips[0].out_ms,
            1000
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_whose_doc_names_another_edit_is_refused() {
        assert!(check_doc_name(&doc(), "cut").is_ok());
        let err = check_doc_name(&doc(), "other").unwrap_err();
        assert!(err.contains("edits/other.json"), "{err}");
    }

    #[test]
    fn strict_parsing_codes_corrupt_and_newer_documents() {
        let mut d = doc();
        let text = serde_json::to_string(&d).unwrap();
        assert!(parse_doc_coded(&text).is_ok());
        let fractional = text.replace("\"outMs\":1000", "\"outMs\":1000.5");
        assert_eq!(parse_doc_coded(&fractional).unwrap_err().code, "corrupt");
        let negative = text.replace("\"inMs\":0", "\"inMs\":-1");
        assert_eq!(parse_doc_coded(&negative).unwrap_err().code, "corrupt");
        d.version = 4;
        let newer = serde_json::to_string(&d).unwrap();
        assert_eq!(parse_doc_coded(&newer).unwrap_err().code, "version");
    }

    #[test]
    fn entries_and_stamps_describe_the_bytes_on_disk() {
        let dir = temp_project("entry");
        let landed = write_doc_checked(&dir, "cut", &doc(), None).unwrap();
        let entry = read_edit_entry(&dir, "cut").unwrap();
        assert_eq!(entry.hash, landed.hash);
        assert_eq!(entry.stamp, landed.stamp);
        assert!(entry.render.is_none());
        let stamps = stamps_of(&dir, "cut");
        assert_eq!(stamps.doc, Some(landed.stamp));
        assert_eq!(stamps.render, None);
        assert_eq!(
            stamps_of(&dir, "nope"),
            EditStamps {
                doc: None,
                render: None
            }
        );
        assert!(read_edit_entry(&dir, "nope").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_edit_names_slugify_the_source_stem() {
        let name = |p: &str| default_edit_name(Path::new(p));
        assert_eq!(
            name("/p/assets/Screen Recording 2026-10-16 at 9.41.mov"),
            "screen-recording-2026-10-16-at-9-41"
        );
        assert_eq!(name("/p/assets/Demo.MP4"), "demo");
        assert_eq!(name("/p/assets/___.mp4"), "edit");
    }

    #[test]
    fn the_frame_plan_is_the_cumulative_grid_the_render_cuts() {
        let mut d = doc();
        d.clips[0].out_ms = 1017;
        d.clips[0].speed = 2.0;
        d.clips.push(EditClip {
            id: "c2".into(),
            source_id: "s1".into(),
            in_ms: 2000,
            out_ms: 3017,
            speed: 2.0,
            start_ms: 509,
            hold_ms: None,
            crop: None,
            zoom: None,
        });
        let plan = clip_frame_plan(&d).unwrap();
        let slots: Vec<(u32, u32)> = plan.iter().map(|p| (p.start_frame, p.frames)).collect();
        assert_eq!(slots, [(0, 31), (31, 30)]);
        assert_eq!((plan[1].start_ms, plan[1].end_ms), (508.5, 1017.0));
        // Render order follows startMs, not array order.
        d.clips.swap(0, 1);
        assert_eq!(clip_frame_plan(&d).unwrap()[0].clip.id, "c1");
        d.clips[0].source_id = "s9".into();
        assert!(clip_frame_plan(&d).is_err());
    }

    #[test]
    fn a_scaled_draft_keeps_the_frame_count_on_even_dimensions() {
        let mut d = doc();
        d.settings.width = 1179;
        d.settings.height = 2556;
        let scaled = scaled_settings(&d.settings, 0.5);
        assert_eq!((scaled.width, scaled.height, scaled.fps), (590, 1278, 60.0));
        let third = scaled_settings(&d.settings, 0.33);
        assert_eq!((third.width % 2, third.height % 2), (0, 0));
        let tiny = scaled_settings(
            &EditSettings {
                width: 3,
                height: 3,
                fps: 30.0,
            },
            0.1,
        );
        assert_eq!((tiny.width, tiny.height), (2, 2));
        let (canonical, total) = build_render_args(&d, "/out/x.mp4", false, None).unwrap();
        let mut small = d.clone();
        small.settings = scaled;
        let (draft, draft_total) =
            build_render_args_for(&small, "/out/x.mp4", true, None, EncodeProfile::Draft).unwrap();
        assert_eq!(draft_total, total);
        assert!(draft.windows(8).any(|w| w
            == [
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "26",
                "-g",
                "30"
            ]));
        assert!(!draft.contains(&"-hwaccel".to_string()));
        assert!(filter_of(&draft).contains("scale=590:1278:force_original_aspect_ratio=decrease"));
        assert!(canonical.windows(2).any(|w| w == ["-preset", "veryfast"]));
    }

    #[test]
    fn progress_lines_yield_their_frame() {
        assert_eq!(parse_progress_frame("frame=42"), Some(42));
        assert_eq!(parse_progress_frame("  frame= 7 \n"), Some(7));
        assert_eq!(parse_progress_frame("fps=60.00"), None);
        assert_eq!(parse_progress_frame("frame=N/A"), None);
        assert_eq!(parse_progress_frame("progress=end"), None);
    }

    #[test]
    fn tap_frames_materialise_once_and_replace_an_older_version() {
        let dir = temp_project("tapdot");
        let app_data = dir.join("appdata");
        let tapdot = app_data.join("cache/tapdot");
        std::fs::create_dir_all(tapdot.join("target")).unwrap();
        std::fs::write(tapdot.join("target/tapdot_00.png"), b"old").unwrap();
        std::fs::write(tapdot.join(".done-v2"), b"").unwrap();
        assert_eq!(ensure_tap_dot_frames_in(&app_data).unwrap(), tapdot);
        let (style, frames) = crate::tap_dot_frames::TAP_DOT_STYLES[0];
        assert_eq!(
            std::fs::read(tapdot.join(style).join("tapdot_00.png")).unwrap(),
            frames[0]
        );
        assert!(tapdot.join(".done-v3").is_file());
        assert!(!tapdot.join(".done-v2").exists());
        assert_eq!(ensure_tap_dot_frames_in(&app_data).unwrap(), tapdot);
        let fresh = dir.join("fresh");
        let racers: Vec<_> = (0..4)
            .map(|_| {
                let fresh = fresh.clone();
                std::thread::spawn(move || ensure_tap_dot_frames_in(&fresh))
            })
            .collect();
        for racer in racers {
            racer.join().unwrap().unwrap();
        }
        for cache in [app_data.join("cache"), fresh.join("cache")] {
            let staged = std::fs::read_dir(cache)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(".staging"))
                .count();
            assert_eq!(staged, 0);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A shell script standing in for a tool; `$out` is its last argument.
    fn fake_tool(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\nfor out; do :; done\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn fake_ffmpeg(dir: &Path, body: &str) -> PathBuf {
        fake_tool(dir, "fake-ffmpeg", body)
    }

    /// A project holding `edits/cut.json` (the 60-frame `doc()`), a placeholder source and an old good render.
    fn render_project(tag: &str) -> PathBuf {
        let dir = temp_project(tag);
        std::fs::write(dir.join("assets/a.mp4"), b"source").unwrap();
        std::fs::write(dir.join("assets/cut-edited.mp4"), b"OLD").unwrap();
        write_doc_checked(&dir, "cut", &doc(), None).unwrap();
        dir
    }

    fn canonical_job(dir: &Path, ffmpeg: PathBuf, hardware: bool) -> RenderJob {
        let (doc, _, doc_hash) = load_doc_bytes(dir, "cut").unwrap();
        RenderJob {
            project: dir.to_path_buf(),
            doc,
            doc_hash,
            target: RenderTarget::Canonical("cut".into()),
            ffmpeg,
            ffprobe: None,
            app_data: dir.join("appdata"),
            hardware,
            scale: None,
            draft: false,
        }
    }

    #[test]
    fn a_failed_hardware_lane_retries_in_software_and_lands_with_a_record() {
        let dir = render_project("retry");
        let ffmpeg = fake_ffmpeg(
            &dir,
            "case \"$*\" in *h264_videotoolbox*) echo 'VideoToolbox said no' >&2; exit 1;; esac\n\
             echo frame=12\necho progress=continue\nprintf NEW > \"$out\"",
        );
        let mut events = Vec::new();
        let outcome = render_doc(
            canonical_job(&dir, ffmpeg, true),
            &mut |e| events.push(e),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(outcome.lane, Lane::Software);
        assert_eq!(outcome.rel.as_deref(), Some("assets/cut-edited.mp4"));
        assert_eq!(outcome.path, dir.join("assets/cut-edited.mp4"));
        assert_eq!(
            (outcome.frames, outcome.duration_ms, outcome.bytes),
            (60, 1000, 3)
        );
        assert_eq!(std::fs::read(&outcome.path).unwrap(), b"NEW");
        assert!(matches!(
            &events[0],
            RenderEvent::Start { lane: Lane::Hardware, total: 60, out } if out == &outcome.path
        ));
        assert!(events.iter().any(|e| matches!(
            e,
            RenderEvent::Retry { lane: Lane::Software, error } if error.contains("VideoToolbox said no")
        )));
        assert!(events.contains(&RenderEvent::Progress {
            frame: 12,
            total: 60
        }));
        assert_eq!(
            events.last(),
            Some(&RenderEvent::Progress {
                frame: 60,
                total: 60
            })
        );
        let record = read_render_record(&dir, "cut").unwrap();
        assert_eq!(record.doc_hash, outcome.doc_hash);
        assert_eq!(
            (record.lane, record.frames, record.output.as_str()),
            (Lane::Software, 60, "assets/cut-edited.mp4")
        );
        assert_eq!(
            read_edit_entry(&dir, "cut")
                .unwrap()
                .render
                .unwrap()
                .doc_hash,
            outcome.doc_hash
        );
        assert!(!dir.join("assets/.kc-render").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_render_keeps_the_previous_output_and_leaves_no_staging() {
        let dir = render_project("fail");
        let ffmpeg = fake_ffmpeg(
            &dir,
            "printf PARTIAL > \"$out\"\necho 'Conversion failed!' >&2\nexit 1",
        );
        let err = render_doc(
            canonical_job(&dir, ffmpeg, true),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert_eq!(err.code, "ffmpeg");
        assert!(
            err.message.contains("Conversion failed!"),
            "{}",
            err.message
        );
        assert_eq!(
            std::fs::read(dir.join("assets/cut-edited.mp4")).unwrap(),
            b"OLD"
        );
        assert!(!dir.join("assets/.kc-render").exists());
        assert!(read_render_record(&dir, "cut").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_render_with_the_wrong_frame_count_is_a_lane_failure_and_never_published() {
        let dir = render_project("count");
        let ffmpeg = fake_ffmpeg(
            &dir,
            "case \"$*\" in *h264_videotoolbox*) printf HW > \"$out\";; *) printf SW > \"$out\";; esac",
        );
        let demux = "case \"$*\" in *-count_packets*stream=nb_read_packets*) ;; *) exit 1;; esac";
        let short = fake_tool(&dir, "fake-ffprobe", &format!("{demux}\necho 59"));
        let mut job = canonical_job(&dir, ffmpeg.clone(), true);
        job.ffprobe = Some(short);
        let mut events = Vec::new();
        let err = render_doc(job, &mut |e| events.push(e), &AtomicBool::new(false)).unwrap_err();
        assert_eq!(err.code, "ffmpeg");
        assert_eq!(
            err.message,
            "the software render wrote 59 frames but the edit plans 60"
        );
        assert!(events.iter().any(|e| matches!(
            e,
            RenderEvent::Retry { lane: Lane::Software, error } if error.contains("hardware render wrote 59")
        )));
        assert!(!events.contains(&RenderEvent::Progress {
            frame: 60,
            total: 60
        }));
        assert_eq!(
            std::fs::read(dir.join("assets/cut-edited.mp4")).unwrap(),
            b"OLD"
        );
        assert!(!dir.join("assets/.kc-render").exists());
        assert!(read_render_record(&dir, "cut").is_none());

        let hardware_short = fake_tool(
            &dir,
            "fake-ffprobe-hw",
            &format!("{demux}\ncase \"$(cat \"$out\")\" in HW) echo 59;; *) echo 60,;; esac"),
        );
        let mut job = canonical_job(&dir, ffmpeg, true);
        job.ffprobe = Some(hardware_short);
        let outcome = render_doc(job, &mut |_| {}, &AtomicBool::new(false)).unwrap();
        assert_eq!((outcome.lane, outcome.frames), (Lane::Software, 60));
        assert_eq!(std::fs::read(&outcome.path).unwrap(), b"SW");
        assert!(!dir.join("assets/.kc-render").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bad_document_or_missing_source_fails_before_staging() {
        let dir = render_project("bad");
        let ffmpeg = fake_ffmpeg(&dir, "printf NEW > \"$out\"");
        let mut job = canonical_job(&dir, ffmpeg.clone(), false);
        job.doc.clips.clear();
        let err = render_doc(job, &mut |_| {}, &AtomicBool::new(false)).unwrap_err();
        assert_eq!(err.code, "invalid");
        std::fs::remove_file(dir.join("assets/a.mp4")).unwrap();
        let err = render_doc(
            canonical_job(&dir, ffmpeg.clone(), false),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert_eq!(err.code, "missing");
        let mut job = canonical_job(&dir, ffmpeg, false);
        job.draft = true;
        assert_eq!(
            render_doc(job, &mut |_| {}, &AtomicBool::new(false))
                .unwrap_err()
                .code,
            "usage"
        );
        assert_eq!(
            std::fs::read(dir.join("assets/cut-edited.mp4")).unwrap(),
            b"OLD"
        );
        assert!(!dir.join("assets/.kc-render").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[allow(unsafe_code)]
    fn cancelling_kills_ffmpeg_and_keeps_the_previous_output() {
        let dir = render_project("cancel");
        let pid_file = dir.join("ffmpeg.pid");
        let ffmpeg = fake_ffmpeg(
            &dir,
            &format!(
                "echo $$ > '{}'\nprintf PARTIAL > \"$out\"\nwhile true; do echo frame=1; sleep 0.05; done",
                pid_file.display()
            ),
        );
        let cancel = AtomicBool::new(false);
        let err = render_doc(
            canonical_job(&dir, ffmpeg, false),
            &mut |e| {
                if matches!(e, RenderEvent::Progress { .. }) {
                    cancel.store(true, Ordering::SeqCst);
                }
            },
            &cancel,
        )
        .unwrap_err();
        assert_eq!(err.code, "interrupted");
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // SAFETY: signal 0 only checks that the process exists.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "ffmpeg {pid} still runs");
        assert_eq!(
            std::fs::read(dir.join("assets/cut-edited.mp4")).unwrap(),
            b"OLD"
        );
        assert!(!dir.join("assets/.kc-render").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_stagings_are_swept_while_live_ones_survive() {
        let dir = render_project("sweep");
        let stage = dir.join("assets/.kc-render");
        std::fs::create_dir_all(&stage).unwrap();
        let stale = stage.join("1-0-cut-edited.mp4");
        let live = stage.join("2-0-other-edited.mp4");
        std::fs::write(&stale, b"x").unwrap();
        std::fs::write(&live, b"x").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(2 * 60 * 60))
            .unwrap();
        let ffmpeg = fake_ffmpeg(&dir, "printf NEW > \"$out\"");
        render_doc(
            canonical_job(&dir, ffmpeg, false),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(!stale.exists());
        assert!(live.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_linked_staging_folder_is_refused_by_name_and_its_old_files_survive() {
        use crate::real_dir::hostile;
        let (dir, victim) = hostile::folder("edit-staging");
        std::fs::write(dir.join("assets/a.mp4"), b"source").unwrap();
        std::fs::write(dir.join("assets/cut-edited.mp4"), b"OLD").unwrap();
        write_doc_checked(&dir, "cut", &doc(), None).unwrap();
        hostile::plant(&dir, "assets/.kc-render", &victim);
        let ffmpeg = fake_ffmpeg(&dir, "printf NEW > \"$out\"");
        let e = render_doc(
            canonical_job(&dir, ffmpeg, false),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert_eq!(e.code, "invalid");
        assert!(e.message.contains(".kc-render is a link or a file"), "{}", e.message);
        hostile::assert_untouched(&victim);
        assert_eq!(std::fs::read(dir.join("assets/cut-edited.mp4")).unwrap(), b"OLD");
        assert!(std::fs::symlink_metadata(dir.join("assets/.kc-render")).unwrap().is_symlink());
        hostile::clean_up(&dir);
    }

    #[test]
    fn the_sweep_never_follows_a_link() {
        use crate::real_dir::hostile;
        let (dir, victim) = hostile::folder("edit-sweep");
        hostile::plant(&dir, "assets/.kc-render", &victim);
        sweep_stale_stagings(&dir.join("assets/.kc-render"));
        hostile::assert_untouched(&victim);
        hostile::clean_up(&dir);
    }

    #[test]
    fn a_review_render_lands_where_asked_without_a_record() {
        let dir = render_project("review");
        let ffmpeg = fake_ffmpeg(
            &dir,
            "case \"$*\" in *scale=960:540*ultrafast*) printf DRAFT > \"$out\";; *) exit 1;; esac",
        );
        let mut job = canonical_job(&dir, ffmpeg, true);
        let out = dir.join("review/drafts/cut.mp4");
        job.target = RenderTarget::File(out.clone());
        job.draft = true;
        job.scale = Some(0.5);
        let outcome = render_doc(job, &mut |_| {}, &AtomicBool::new(false)).unwrap();
        assert_eq!(outcome.rel, None);
        assert_eq!(
            (outcome.lane, outcome.width, outcome.height),
            (Lane::Software, 960, 540)
        );
        assert_eq!(std::fs::read(&out).unwrap(), b"DRAFT");
        assert!(read_render_record(&dir, "cut").is_none());
        assert_eq!(
            std::fs::read(dir.join("assets/cut-edited.mp4")).unwrap(),
            b"OLD"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validation_reports_render_blockers_as_errors_and_surprises_as_warnings() {
        let dir = temp_project("validate");
        std::fs::write(dir.join("assets/a.mp4"), b"x").unwrap();
        let mut d = doc();
        let clean = validate_doc(&dir, &d, Some("cut"));
        assert!(clean.ok && clean.warnings.is_empty(), "{clean:?}");
        assert_eq!(
            (clean.total_frames, clean.duration_ms, clean.version),
            (60, 1000.0, 1)
        );
        assert_eq!(clean.clips[0].frames, 60);

        d.clips.push(EditClip {
            id: "c2".into(),
            source_id: "s1".into(),
            in_ms: 500,
            out_ms: 500,
            speed: 1.0,
            start_ms: 999,
            hold_ms: Some(50),
            crop: None,
            zoom: None,
        });
        d.taps.push(EditTap {
            id: "t1".into(),
            source_id: "s1".into(),
            source_ms: 5000,
            pos: [0.5, 0.5],
        });
        d.tap_style = Some("sparkle".into());
        d.tap_size = Some(9.0);
        let mut m = solid_mask();
        m.source_id = "s9".into();
        d.masks.push(m);
        let warned = validate_doc(&dir, &d, Some("cut"));
        assert!(warned.ok, "{:?}", warned.errors);
        let codes: Vec<&str> = warned.warnings.iter().map(|w| w.code).collect();
        assert_eq!(
            codes,
            [
                "short-hold",
                "not-laid-out",
                "tap-style",
                "tap-size",
                "tap-hidden",
                "mask-unused-source"
            ]
        );
        assert_eq!(warned.warnings[0].clip.as_deref(), Some("c2"));
        assert_eq!(warned.warnings[4].tap.as_deref(), Some("t1"));
        assert!(warned.taps[0].windows.is_empty());
        assert_eq!(warned.total_frames, 60 + 3);

        d.clips[0].speed = 0.0;
        d.clips[0].out_ms = 20_000;
        d.clips.push(EditClip {
            id: "c3".into(),
            source_id: "s7".into(),
            in_ms: 0,
            out_ms: 500,
            speed: 1.0,
            start_ms: 0,
            hold_ms: None,
            crop: None,
            zoom: None,
        });
        d.sources.push(EditSource {
            id: "s2".into(),
            rel: "assets/gone.mp4".into(),
            kind: EditSourceKind::Video,
            width: 1920,
            height: 1080,
            fps: 60.0,
            duration_ms: 1000,
            abs: String::new(),
        });
        d.masks[0].source_id = "s1".into();
        d.masks[0].color = Some("red".into());
        let failed = validate_doc(&dir, &d, Some("other"));
        assert!(!failed.ok);
        let codes: Vec<&str> = failed.errors.iter().map(|e| e.code).collect();
        assert_eq!(
            codes,
            [
                "name",
                "bad-speed",
                "past-source",
                "unknown-source",
                "bad-mask"
            ]
        );
        assert_eq!(failed.errors[3].clip.as_deref(), Some("c3"));
        assert_eq!(failed.errors[4].mask.as_deref(), Some("m1"));
        // An unused missing source only warns; the render never reads it.
        assert!(failed.warnings.iter().any(|w| w.code == "source-missing"));
        assert_eq!(failed.version, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validation_surfaces_what_only_the_argument_builder_refuses() {
        let dir = temp_project("validate-dry");
        std::fs::write(dir.join("assets/a.mp4"), b"x").unwrap();
        let mut d = doc();
        d.clips.clear();
        let empty = validate_doc(&dir, &d, None);
        let codes: Vec<&str> = empty.errors.iter().map(|e| e.code).collect();
        assert_eq!(codes, ["no-clips"]);
        assert_eq!(empty.total_frames, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    const DEV_FFMPEG: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/bin/ffmpeg-aarch64-apple-darwin"
    );
    const DEV_FFPROBE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/bin/ffprobe-aarch64-apple-darwin"
    );

    fn ffmpeg_ok(args: &[&str]) {
        let out = std::process::Command::new(DEV_FFMPEG)
            .args(["-y", "-hide_banner", "-loglevel", "error"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn file_hash(path: &Path) -> String {
        live_edits::content_hash(&std::fs::read(path).unwrap())
    }

    #[test]
    #[ignore = "runs the dev ffmpeg sidecar and the app binary that `cargo test` builds"]
    fn edit_core_and_cli_software_renders_are_byte_identical() {
        let bin = tools::sidecar_path("kookaburra-cut").unwrap();
        assert!(
            bin.is_file(),
            "{} is missing: run `cargo test`, which builds the app binary",
            bin.display()
        );
        let dir = temp_project("identical");
        let rec = dir.join("assets/rec.mp4");
        ffmpeg_ok(&[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x240:r=30:d=3",
            "-pix_fmt",
            "yuv420p",
            rec.to_str().unwrap(),
        ]);
        let mut d =
            create_default_doc_at(Path::new(DEV_FFPROBE), &dir, "rec", "assets/rec.mp4").unwrap();
        d.clips[0].out_ms = 1200;
        d.clips[0].speed = 1.5;
        d.clips.push(EditClip {
            id: "c2".into(),
            source_id: "s1".into(),
            in_ms: 1500,
            out_ms: 1500,
            speed: 1.0,
            start_ms: 800,
            hold_ms: Some(700),
            crop: None,
            zoom: None,
        });
        d.taps.push(EditTap {
            id: "t1".into(),
            source_id: "s1".into(),
            source_ms: 300,
            pos: [0.4, 0.4],
        });
        write_doc_checked(&dir, "rec", &d, None).unwrap();
        let output = dir.join("assets/rec-edited.mp4");

        let (doc, _, doc_hash) = load_doc_bytes(&dir, "rec").unwrap();
        let job = RenderJob {
            project: dir.clone(),
            doc,
            doc_hash,
            target: RenderTarget::Canonical("rec".into()),
            ffmpeg: tools::sidecar_path("ffmpeg").unwrap(),
            ffprobe: Some(tools::sidecar_path("ffprobe").unwrap()),
            app_data: dir.join("appdata"),
            hardware: false,
            scale: None,
            draft: false,
        };
        let core = render_doc(job, &mut |_| {}, &AtomicBool::new(false)).unwrap();
        let core_hash = file_hash(&output);
        std::fs::remove_file(&output).unwrap();

        let run = std::process::Command::new(&bin)
            .args(["edit", "render", "--project", dir.to_str().unwrap()])
            .args(["--name", "rec", "--software"])
            .env("HOME", dir.join("home"))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert!(run.status.success(), "{stdout}");
        let done: serde_json::Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
        assert_eq!(done["frames"], core.frames);
        assert_eq!(done["docHash"], core.doc_hash);
        assert_eq!(file_hash(&output), core_hash);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One barcode-painted source: frame index `N` (or `value`) as 16 bits across the top 32 rows.
    fn barcode_source(out: &Path, fps: u32, seconds: u32, value: &str) {
        let graph = format!(
            "color=c=gray:s=320x240:r={fps}:d={seconds},format=yuv420p,\
             geq=lum='if(lt(Y,32),if(mod(floor(({value})/pow(2,floor(X/(W/16)))),2),235,16),lum(X,Y))':cb=128:cr=128"
        );
        ffmpeg_ok(&[
            "-f",
            "lavfi",
            "-i",
            &graph,
            "-c:v",
            "libx264",
            "-qp",
            "0",
            "-pix_fmt",
            "yuv420p",
            out.to_str().unwrap(),
        ]);
    }

    /// The zoom source: the top band barcode plus the same value as a 4x4 grid of 16 px cells at the frame's centre, inside every zoom key's framing.
    fn zoom_barcode_source(out: &Path) {
        let graph = "color=c=gray:s=320x240:r=60:d=4,format=yuv420p,\
             geq=lum='if(lt(Y,32),if(mod(floor(N/pow(2,floor(X/(W/16)))),2),235,16),\
             if(between(X,128,191)*between(Y,88,151),\
             if(mod(floor(N/pow(2,floor((X-128)/16)+4*floor((Y-88)/16))),2),235,16),lum(X,Y)))':cb=128:cr=128";
        ffmpeg_ok(&[
            "-f",
            "lavfi",
            "-i",
            graph,
            "-c:v",
            "libx264",
            "-qp",
            "0",
            "-pix_fmt",
            "yuv420p",
            out.to_str().unwrap(),
        ]);
    }

    /// The centre grid's value in every frame of a moving-zoom clip, read where its framing puts each cell.
    fn decode_zoom_grid(gray: &[Vec<u8>], p: &ClipFrames, source: &EditSource) -> Vec<(u32, u32)> {
        let Framing::Moving(keys) = framing_of(p.clip, source, 60.0) else {
            return Vec::new();
        };
        (0..p.frames)
            .map(|f| {
                let [rx, ry, rw, rh] = glide_at(&keys, f64::from(f));
                let frame = &gray[(p.start_frame + f) as usize];
                let value = (0..16u32)
                    .filter(|bit| {
                        let cx = 128.0 + 16.0 * f64::from(bit % 4) + 8.0;
                        let cy = 88.0 + 16.0 * f64::from(bit / 4) + 8.0;
                        let ox = ((cx - rx) * 320.0 / rw).round() as i64;
                        let oy = ((cy - ry) * 240.0 / rh).round() as i64;
                        let mut sum = 0u32;
                        for dy in -1..=1 {
                            for dx in -1..=1 {
                                sum += u32::from(frame[((oy + dy) * 320 + ox + dx) as usize]);
                            }
                        }
                        sum > 128 * 9
                    })
                    .map(|bit| 1u32 << bit)
                    .sum();
                (p.start_frame + f, value)
            })
            .collect()
    }

    /// The barcode value of every stored frame, in order (passthrough: a variable-rate file is not regridded).
    fn decode_barcodes(path: &Path) -> Vec<u32> {
        decode_barcodes_at(path, 0)
    }

    /// The barcode band read `row` pixels down (a cropped clip letterboxes it lower).
    fn decode_barcodes_at(path: &Path, row: u32) -> Vec<u32> {
        let band = format!("crop=iw:32:0:{row},scale=16:1:flags=area,format=gray");
        let out = std::process::Command::new(DEV_FFMPEG)
            .args(["-v", "error", "-i", path.to_str().unwrap()])
            .args(["-vf", band.as_str()])
            .args(["-fps_mode", "passthrough", "-f", "rawvideo", "-"])
            .output()
            .unwrap();
        assert!(out.status.success());
        out.stdout
            .chunks(16)
            .map(|blocks| {
                blocks
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| **b > 128)
                    .map(|(bit, _)| 1u32 << bit)
                    .sum()
            })
            .collect()
    }

    /// Every stored frame as 8-bit gray.
    fn gray_frames(path: &Path, w: u32, h: u32) -> Vec<Vec<u8>> {
        let out = std::process::Command::new(DEV_FFMPEG)
            .args(["-v", "error", "-i", path.to_str().unwrap()])
            .args([
                "-fps_mode",
                "passthrough",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "gray",
                "-",
            ])
            .output()
            .unwrap();
        assert!(out.status.success());
        out.stdout
            .chunks((w * h) as usize)
            .map(<[u8]>::to_vec)
            .collect()
    }

    /// Mean absolute difference of two gray frames over `[x0, y0, x1, y1)`.
    fn box_diff(a: &[u8], b: &[u8], w: u32, area: [u32; 4]) -> f64 {
        let mut sum = 0u64;
        for y in area[1]..area[3] {
            for x in area[0]..area[2] {
                let i = (y * w + x) as usize;
                sum += u64::from(a[i].abs_diff(b[i]));
            }
        }
        sum as f64 / f64::from((area[2] - area[0]) * (area[3] - area[1]))
    }

    /// editMasks.ts `maskOpacityAt` for a video mask.
    fn mask_opacity(m: &EditMask, s: f64) -> f64 {
        let (start, end) = (m.start_ms as f64, m.end_ms as f64);
        if s < start || s >= end {
            return 0.0;
        }
        let mut a: f64 = 1.0;
        if let Some(fi) = m.fade_in_ms.filter(|&f| f > 0) {
            a = a.min((s - start) / fi as f64);
        }
        if let Some(fo) = m.fade_out_ms.filter(|&f| f > 0) {
            a = a.min((end - s) / fo as f64);
        }
        a.clamp(0.0, 1.0)
    }

    fn render_to(doc: &EditDoc, out: &Path) -> u32 {
        let (args, total) = build_render_args(doc, out.to_str().unwrap(), false, None).unwrap();
        let run = std::process::Command::new(DEV_FFMPEG)
            .args(&args)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}: {}",
            doc.name,
            String::from_utf8_lossy(&run.stderr)
        );
        total
    }

    /// Image barcodes carry bit 15, so a decoded frame names its own source.
    const IMAGE_MARK: u32 = 1 << 15;

    struct BarcodeSource {
        id: &'static str,
        file: &'static str,
        kind: EditSourceKind,
        /// The rate `sourceFrame` indexes source time at (`sourceFrame / indexFps` = the frame's pts in seconds).
        index_fps: u32,
    }

    fn clip(
        id: &str,
        source: &str,
        in_ms: u64,
        out_ms: u64,
        speed: f64,
        hold: Option<u64>,
    ) -> EditClip {
        EditClip {
            id: id.into(),
            source_id: source.into(),
            in_ms,
            out_ms,
            speed,
            start_ms: 0,
            hold_ms: hold,
            crop: None,
            zoom: None,
        }
    }

    /// Lay clips out like editMath.ts `relayout`.
    fn laid_out(mut clips: Vec<EditClip>, images: &[&str]) -> Vec<EditClip> {
        let mut t = 0.0;
        for c in &mut clips {
            c.start_ms = js_round(t) as u64;
            t += clip_timeline_ms(c, images.contains(&c.source_id.as_str()));
        }
        clips
    }

    /// One JSON value on one line, spaced like Biome formats it.
    fn inline_json(value: &serde_json::Value) -> String {
        use serde_json::Value;
        match value {
            Value::Array(items) if items.is_empty() => "[]".into(),
            Value::Array(items) => format!(
                "[{}]",
                items.iter().map(inline_json).collect::<Vec<_>>().join(", ")
            ),
            Value::Object(map) if map.is_empty() => "{}".into(),
            Value::Object(map) => format!(
                "{{ {} }}",
                map.iter()
                    .map(|(k, v)| format!("{}: {}", Value::String(k.clone()), inline_json(v)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            other => other.to_string(),
        }
    }

    /// A case file: top-level keys one per line, arrays one element per line.
    fn fixture_text(value: &serde_json::Value) -> String {
        let map = value.as_object().unwrap();
        let mut lines = Vec::new();
        for (key, v) in map {
            let key = serde_json::Value::String(key.clone());
            match v {
                serde_json::Value::Array(items) if !items.is_empty() => {
                    let body: Vec<String> = items
                        .iter()
                        .map(|i| format!("    {}", inline_json(i)))
                        .collect();
                    lines.push(format!("  {key}: [\n{}\n  ]", body.join(",\n")));
                }
                other => lines.push(format!("  {key}: {}", inline_json(other))),
            }
        }
        format!("{{\n{}\n}}\n", lines.join(",\n"))
    }

    /// Render conformance vectors: barcode-painted sources rendered through the real argument builder, every output frame decoded back to the source frame it shows. `KB_WRITE_CONFORMANCE=1` rewrites the fixtures; otherwise they must match.
    #[test]
    #[ignore = "runs the dev ffmpeg sidecar (pnpm setup:ffmpeg)"]
    fn edit_barcode_conformance() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "../.agents/skills/kookaburra-scene-authoring/scripts/tests/fixtures/video-conformance",
        );
        let write = std::env::var("KB_WRITE_CONFORMANCE").as_deref() == Ok("1");
        let dir = temp_project("barcode");
        let assets = dir.join("assets");
        barcode_source(&assets.join("cfr60.mp4"), 60, 8, "N");
        barcode_source(&assets.join("cfr30.mp4"), 30, 4, "N");
        // Held stretches (60..179 hold for 10 frames) that mpdecimate drops into a variable-rate file.
        barcode_source(
            &assets.join("held60.mp4"),
            60,
            4,
            "if(lt(N,60),N,if(lt(N,180),floor(N/10)*10,N))",
        );
        ffmpeg_ok(&[
            "-i",
            assets.join("held60.mp4").to_str().unwrap(),
            "-vf",
            "mpdecimate=hi=1:lo=1:frac=0:max=0",
            "-fps_mode",
            "vfr",
            "-video_track_timescale",
            "600",
            "-c:v",
            "libx264",
            "-qp",
            "0",
            "-pix_fmt",
            "yuv420p",
            assets.join("vfr60.mp4").to_str().unwrap(),
        ]);
        zoom_barcode_source(&assets.join("zoom60.mp4"));
        let still = format!(
            "color=c=gray:s=320x240:r=1:d=1,format=yuv420p,\
             geq=lum='if(lt(Y,32),if(mod(floor({}/pow(2,floor(X/(W/16)))),2),235,16),lum(X,Y))':cb=128:cr=128",
            IMAGE_MARK + 7
        );
        ffmpeg_ok(&[
            "-f",
            "lavfi",
            "-i",
            &still,
            "-frames:v",
            "1",
            assets.join("still.png").to_str().unwrap(),
        ]);

        let sources = [
            BarcodeSource {
                id: "cfr60",
                file: "cfr60.mp4",
                kind: EditSourceKind::Video,
                index_fps: 60,
            },
            BarcodeSource {
                id: "cfr30",
                file: "cfr30.mp4",
                kind: EditSourceKind::Video,
                index_fps: 30,
            },
            BarcodeSource {
                id: "vfr60",
                file: "vfr60.mp4",
                kind: EditSourceKind::Video,
                index_fps: 60,
            },
            BarcodeSource {
                id: "still",
                file: "still.png",
                kind: EditSourceKind::Image,
                index_fps: 0,
            },
            BarcodeSource {
                id: "zoom60",
                file: "zoom60.mp4",
                kind: EditSourceKind::Video,
                index_fps: 60,
            },
        ];
        let probed: Vec<(EditSource, serde_json::Value)> = sources
            .iter()
            .map(|s| {
                let rel = format!("assets/{}", s.file);
                let abs = assets.join(s.file);
                let probe = media::probe_media_at(Path::new(DEV_FFPROBE), &abs).unwrap();
                let source = EditSource {
                    id: s.id.into(),
                    rel: rel.clone(),
                    kind: s.kind,
                    width: probe.width,
                    height: probe.height,
                    fps: probe.fps,
                    duration_ms: probe.duration_ms,
                    abs: abs.to_string_lossy().into_owned(),
                };
                let mut meta = serde_json::json!({
                    "id": s.id, "rel": rel, "kind": s.kind, "fps": probe.fps,
                    "durationMs": probe.duration_ms, "vfr": probe.vfr,
                });
                if s.kind == EditSourceKind::Video {
                    let frames = decode_barcodes(&abs);
                    meta["indexFps"] = s.index_fps.into();
                    meta["frames"] = frames.len().into();
                    if probe.vfr {
                        meta["kept"] = frames.into();
                    }
                }
                (source, meta)
            })
            .collect();

        // (case, source ids, clips, masks)
        type Case<'a> = (String, Vec<&'a str>, Vec<EditClip>, Vec<EditMask>);
        let mut cases: Vec<Case> = Vec::new();
        for speed in [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 4.0, 6.0] {
            let span = (speed * 1000.0) as u64 + 7;
            cases.push((
                format!("speed-{speed}"),
                vec!["cfr60"],
                vec![clip("c1", "cfr60", 1017, 1017 + span, speed, None)],
                Vec::new(),
            ));
        }
        cases.push((
            "freeze".into(),
            vec!["cfr60"],
            vec![
                clip("c1", "cfr60", 0, 500, 1.0, None),
                clip("c2", "cfr60", 500, 500, 1.0, Some(1000)),
                clip("c3", "cfr60", 500, 1000, 1.0, None),
            ],
            Vec::new(),
        ));
        cases.push((
            "two-halves-2x".into(),
            vec!["cfr60"],
            vec![
                clip("c1", "cfr60", 0, 1017, 2.0, None),
                clip("c2", "cfr60", 2000, 3017, 2.0, None),
            ],
            Vec::new(),
        ));
        cases.push((
            "vfr".into(),
            vec!["vfr60"],
            vec![
                clip("c1", "vfr60", 517, 2017, 1.0, None),
                clip("c2", "vfr60", 2017, 3517, 2.0, None),
            ],
            Vec::new(),
        ));
        cases.push((
            "image".into(),
            vec!["cfr60", "still"],
            vec![
                clip("c1", "cfr60", 0, 500, 1.0, None),
                clip("c2", "still", 0, 0, 1.0, Some(1000)),
                clip("c3", "cfr60", 500, 1000, 1.5, None),
            ],
            Vec::new(),
        ));
        cases.push((
            "rate-30-in-60".into(),
            vec!["cfr30"],
            vec![
                clip("c1", "cfr30", 0, 1000, 1.0, None),
                clip("c2", "cfr30", 1000, 2500, 1.5, None),
            ],
            Vec::new(),
        ));

        cases.push((
            "crop".into(),
            vec!["cfr60"],
            vec![
                EditClip {
                    crop: Some([0.0, 0.0, 1.0, 0.5]),
                    ..clip("c1", "cfr60", 1017, 2024, 1.0, None)
                },
                clip("c2", "cfr60", 3000, 3517, 1.5, None),
            ],
            Vec::new(),
        ));
        cases.push((
            "zoom".into(),
            vec!["zoom60"],
            vec![
                EditClip {
                    zoom: zoom(vec![
                        key(0, FULL, SMOOTH),
                        key(500, [0.3, 0.3, 0.4, 0.4], None),
                        key(1000, [0.2, 0.25, 0.5, 0.5], None),
                    ]),
                    ..clip("c1", "zoom60", 1017, 2524, 1.0, None)
                },
                EditClip {
                    zoom: zoom(vec![
                        key(0, [0.2, 0.25, 0.5, 0.5], SMOOTH),
                        key(400, [0.35, 1.0 / 3.0, 0.3, 0.3], None),
                    ]),
                    ..clip("c2", "zoom60", 2524, 2524, 1.0, Some(500))
                },
                EditClip {
                    zoom: zoom(vec![
                        key(0, FULL, None),
                        key(250, [0.3, 0.3, 0.4, 0.4], None),
                    ]),
                    ..clip("c3", "zoom60", 2600, 3200, 2.0, None)
                },
                clip("c4", "zoom60", 500, 1000, 1.0, None),
            ],
            Vec::new(),
        ));
        cases.push((
            "mask-fade".into(),
            vec!["cfr60"],
            vec![clip("c1", "cfr60", 0, 2000, 1.0, None)],
            vec![EditMask {
                id: "m1".into(),
                source_id: "cfr60".into(),
                style: EditMaskStyle::Solid,
                strength: None,
                color: Some("#ffffff".into()),
                start_ms: 500,
                end_ms: 1500,
                fade_in_ms: Some(250),
                fade_out_ms: Some(400),
                keys: vec![EditMaskKey {
                    source_ms: 500,
                    rect: [0.25, 0.5, 0.5, 0.25],
                }],
            }],
        ));

        if write {
            std::fs::create_dir_all(&fixtures).unwrap();
        }
        let mut stale = Vec::new();
        for (case, ids, clips, masks) in cases {
            let doc_sources: Vec<EditSource> = probed
                .iter()
                .filter(|(s, _)| ids.contains(&s.id.as_str()))
                .map(|(s, _)| s.clone())
                .collect();
            let images: Vec<&str> = doc_sources
                .iter()
                .filter(|s| s.kind == EditSourceKind::Image)
                .map(|s| s.id.as_str())
                .collect();
            let doc = EditDoc {
                version: 1,
                name: case.clone(),
                sources: doc_sources.clone(),
                settings: EditSettings {
                    width: 320,
                    height: 240,
                    fps: 60.0,
                },
                clips: laid_out(clips, &images),
                taps: Vec::new(),
                tap_style: None,
                tap_color: None,
                tap_size: None,
                masks,
                reference: None,
            };
            let out = dir.join(format!("{case}.mp4"));
            let total = render_to(&doc, &out);
            let mut shown = decode_barcodes(&out);
            assert_eq!(shown.len() as u32, total, "{case}: decoded frames vs plan");
            // A cropped clip's barcode lands below its letterbox pad: read it there, and the pad above must be black.
            for p in clip_frame_plan(&doc).unwrap() {
                let Some(c) = p.clip.crop else { continue };
                let source = doc
                    .sources
                    .iter()
                    .find(|s| s.id == p.clip.source_id)
                    .unwrap();
                let [_, _, cw, ch] = crop_px(c, source);
                let scaled_h = (320.0 * f64::from(ch) / f64::from(cw)).round().min(240.0);
                assert_eq!(
                    scaled_h,
                    f64::from(ch),
                    "{case}: the crop case keeps a 1:1 scale"
                );
                let row = ((240.0 - scaled_h) / 2.0).floor() as u32;
                let lower = decode_barcodes_at(&out, row);
                for k in p.start_frame..p.start_frame + p.frames {
                    assert_eq!(shown[k as usize], 0, "{case}: frame {k} pad is not black");
                    shown[k as usize] = lower[k as usize];
                }
            }
            // A moving zoom's frames carry the centre grid where its framing puts each cell.
            if doc.clips.iter().any(|c| c.zoom.is_some()) {
                let gray = gray_frames(&out, 320, 240);
                for p in clip_frame_plan(&doc).unwrap() {
                    let source = doc
                        .sources
                        .iter()
                        .find(|s| s.id == p.clip.source_id)
                        .unwrap();
                    for (k, value) in decode_zoom_grid(&gray, &p, source) {
                        shown[k as usize] = value;
                    }
                }
            }
            // A faded mask's box differs from the plain render by its opacity times the full mask's difference.
            let mut opacity = vec![None; shown.len()];
            if let Some(mask) = doc.masks.first() {
                let plain_doc = EditDoc {
                    masks: Vec::new(),
                    ..doc.clone()
                };
                let mut full = mask.clone();
                (full.fade_in_ms, full.fade_out_ms) = (None, None);
                let full_doc = EditDoc {
                    masks: vec![full],
                    ..doc.clone()
                };
                let (plain_out, full_out) = (
                    dir.join(format!("{case}-plain.mp4")),
                    dir.join(format!("{case}-full.mp4")),
                );
                render_to(&plain_doc, &plain_out);
                render_to(&full_doc, &full_out);
                let (got, plain, on) = (
                    gray_frames(&out, 320, 240),
                    gray_frames(&plain_out, 320, 240),
                    gray_frames(&full_out, 320, 240),
                );
                let r = mask.keys[0].rect;
                let inner = [
                    (r[0] * 320.0) as u32 + 4,
                    (r[1] * 240.0) as u32 + 4,
                    ((r[0] + r[2]) * 320.0) as u32 - 4,
                    ((r[1] + r[3]) * 240.0) as u32 - 4,
                ];
                let mut ramped = 0;
                for (k, &frame) in shown.iter().enumerate() {
                    let a = mask_opacity(mask, f64::from(frame) * 1000.0 / 60.0);
                    let want = a * box_diff(&on[k], &plain[k], 320, inner);
                    let diff = box_diff(&got[k], &plain[k], 320, inner);
                    assert!(
                        (diff - want).abs() <= 2.0 + 0.02 * want,
                        "{case}: frame {k} (alpha {a:.3}) differs by {diff:.2}, want {want:.2}"
                    );
                    ramped += usize::from(a > 0.0 && a < 1.0);
                    opacity[k] = Some((a * 10_000.0).round() / 10_000.0);
                }
                assert!(ramped >= 30, "{case}: only {ramped} ramp frames");
            }
            let multi = ids.len() > 1;
            let frames: Vec<serde_json::Value> = shown
                .iter()
                .enumerate()
                .map(|(k, &value)| {
                    let image = value & IMAGE_MARK != 0;
                    let mut entry = serde_json::json!({ "k": k });
                    if multi {
                        let id = if image { "still" } else { ids[0] };
                        entry["sourceId"] = id.into();
                    }
                    entry["sourceFrame"] = (if image { 0 } else { value }).into();
                    if let Some(a) = opacity[k] {
                        entry["opacity"] = a.into();
                    }
                    entry
                })
                .collect();
            let source_meta: Vec<serde_json::Value> = probed
                .iter()
                .filter(|(s, _)| ids.contains(&s.id.as_str()))
                .map(|(_, m)| m.clone())
                .collect();
            let mut vector = serde_json::json!({
                "case": case,
                "fps": 60,
                "width": 320,
                "height": 240,
                "sources": source_meta,
                "clips": doc.clips,
                "totalFrames": total,
                "outputFrames": frames,
            });
            if !doc.masks.is_empty() {
                vector["masks"] = serde_json::json!(doc.masks);
            }
            let path = fixtures.join(format!("{case}.json"));
            if write {
                std::fs::write(&path, fixture_text(&vector)).unwrap();
            } else {
                let saved: Option<serde_json::Value> = std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok());
                if saved.as_ref() != Some(&vector) {
                    stale.push(case);
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            stale.is_empty(),
            "stale conformance fixtures {stale:?}: rerun with KB_WRITE_CONFORMANCE=1 and review the diff"
        );
    }

    /// The filter graph's frames as raw yuv420p (its encoder swapped for a raw file), so filter output compares byte for byte.
    fn raw_frames(args: &[String], out: &Path, frame_bytes: usize) -> Vec<Vec<u8>> {
        let cut = args.iter().position(|a| a == "-c:v").unwrap();
        let mut raw = args[..cut].to_vec();
        raw.extend(["-f", "rawvideo", "-pix_fmt", "yuv420p"].map(String::from));
        raw.push(out.to_string_lossy().into_owned());
        let run = std::process::Command::new(DEV_FFMPEG)
            .args(&raw)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        std::fs::read(out)
            .unwrap()
            .chunks(frame_bytes)
            .map(<[u8]>::to_vec)
            .collect()
    }

    /// The spike's guard, kept: every sampled frame of a moving zoom, on both decode lanes, is byte-identical to one source frame run through the same stage with that frame index as a literal (`eval=init`), and differs from its neighbours' literals while the framing moves. It pins the stage's `in-1` (perspective counts from 1 in this ffmpeg build) and the per-clip counter reset; hashes are per ffmpeg build, so rerun it against the release sidecar before a release.
    #[test]
    #[ignore = "runs the dev ffmpeg sidecar (pnpm setup:ffmpeg)"]
    fn zoom_frames_match_a_fixed_frame_render_on_both_lanes() {
        let dir = temp_project("zoom-guard");
        let src = dir.join("assets/a.mp4");
        ffmpeg_ok(&[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=640x480:r=60:d=4",
            "-c:v",
            "libx264",
            "-qp",
            "0",
            "-pix_fmt",
            "yuv420p",
            src.to_str().unwrap(),
        ]);
        let mut d = doc();
        d.sources[0] = EditSource {
            width: 640,
            height: 480,
            duration_ms: 4000,
            abs: src.to_string_lossy().into_owned(),
            ..d.sources[0].clone()
        };
        d.settings = EditSettings {
            width: 320,
            height: 240,
            fps: 60.0,
        };
        d.clips = laid_out(
            vec![
                EditClip {
                    zoom: zoom(vec![
                        key(0, FULL, SMOOTH),
                        key(1000, [0.3, 0.2, 0.4, 0.4], None),
                        key(1500, [0.1, 0.4, 0.5, 0.5], None),
                    ]),
                    ..clip("c1", "s1", 200, 2200, 1.0, None)
                },
                EditClip {
                    zoom: zoom(vec![key(0, QUAD, SMOOTH), key(1000, FULL, None)]),
                    ..clip("c2", "s1", 1000, 1000, 1.0, Some(1000))
                },
            ],
            &[],
        );
        let source = d.sources[0].clone();
        let (out_bytes, src_bytes) = (320 * 240 * 3 / 2, 640 * 480 * 3 / 2);
        let plan: Vec<(u32, Vec<GlideKey>)> = clip_frame_plan(&d)
            .unwrap()
            .iter()
            .map(|p| match framing_of(p.clip, &source, 60.0) {
                Framing::Moving(keys) => (p.start_frame, keys),
                _ => panic!("{} should move", p.clip.id),
            })
            .collect();
        let mut lanes = Vec::new();
        for hardware in [false, true] {
            let lane = if hardware { "hw" } else { "sw" };
            let (args, total) = build_render_args(&d, "/unused.mp4", hardware, None).unwrap();
            assert_eq!(total, 180);
            let animated = raw_frames(&args, &dir.join(format!("{lane}.yuv")), out_bytes);
            assert_eq!(animated.len(), 180, "{lane}: frames");
            assert_eq!(
                raw_frames(&args, &dir.join(format!("{lane}-again.yuv")), out_bytes),
                animated,
                "{lane}: run to run"
            );
            // The same graph with each zoom stage taken out: the frames the stages read.
            let filter_at = args.iter().position(|a| a == "-filter_complex").unwrap() + 1;
            let mut bare = args.clone();
            for (_, keys) in &plan {
                bare[filter_at] =
                    bare[filter_at].replace(&zoom_stage(keys, &source, 320, 240, None), "null");
            }
            let inputs = raw_frames(&bare, &dir.join(format!("{lane}-in.yuv")), src_bytes);
            for (c, (start, keys)) in plan.iter().enumerate() {
                let samples: &[i64] = if c == 0 {
                    &[0, 1, 30, 59, 60, 61, 75, 89, 90, 91, 119]
                } else {
                    &[0, 1, 30, 59]
                };
                let reference = |f: i64, input: &[u8]| -> Vec<u8> {
                    let frame = dir.join(format!("{lane}-f.yuv"));
                    let out = dir.join(format!("{lane}-ref.yuv"));
                    std::fs::write(&frame, input).unwrap();
                    ffmpeg_ok(&[
                        "-f",
                        "rawvideo",
                        "-pix_fmt",
                        "yuv420p",
                        "-s",
                        "640x480",
                        "-framerate",
                        "60",
                        "-i",
                        frame.to_str().unwrap(),
                        "-vf",
                        &zoom_stage(keys, &source, 320, 240, Some(f)),
                        "-f",
                        "rawvideo",
                        "-pix_fmt",
                        "yuv420p",
                        out.to_str().unwrap(),
                    ]);
                    std::fs::read(&out).unwrap()
                };
                for &f in samples {
                    let k = *start as usize + f as usize;
                    assert_eq!(
                        animated[k],
                        reference(f, &inputs[k]),
                        "{lane}: clip {c} frame {f}"
                    );
                    for n in [f - 1, f + 1] {
                        if glide_at(keys, n as f64) != glide_at(keys, f as f64) {
                            assert_ne!(
                                animated[k],
                                reference(n, &inputs[k]),
                                "{lane}: clip {c} frame {f} matches frame {n}'s framing"
                            );
                        }
                    }
                }
            }
            lanes.push(animated);
        }
        eprintln!("zoom guard: decode lanes agree: {}", lanes[0] == lanes[1]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "runs the dev ffmpeg sidecar (pnpm setup:ffmpeg)"]
    fn a_masked_edit_renders_end_to_end_through_the_sidecar() {
        let ffmpeg = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/bin/ffmpeg-aarch64-apple-darwin"
        );
        let dir = std::env::temp_dir().join(format!("kc-edit-masks-e2e-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("a.mp4");
        let still = dir.join("b.png");
        let make = |args: &[&str]| {
            let out = std::process::Command::new(ffmpeg)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        make(
            &[
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x240:r=30:d=3",
            ]
            .iter()
            .copied()
            .chain(["-pix_fmt", "yuv420p", clip.to_str().unwrap()])
            .collect::<Vec<_>>(),
        );
        make(
            &[
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=200x300:r=1:d=1",
            ]
            .iter()
            .copied()
            .chain(["-frames:v", "1", still.to_str().unwrap()])
            .collect::<Vec<_>>(),
        );
        let mut d = doc();
        d.sources[0].width = 320;
        d.sources[0].height = 240;
        d.sources[0].duration_ms = 3000;
        d.sources[0].abs = clip.to_string_lossy().into_owned();
        d.sources.push(EditSource {
            id: "s2".into(),
            rel: "assets/b.png".into(),
            kind: EditSourceKind::Image,
            width: 200,
            height: 300,
            fps: 0.0,
            duration_ms: 0,
            abs: still.to_string_lossy().into_owned(),
        });
        d.settings = EditSettings {
            width: 320,
            height: 240,
            fps: 30.0,
        };
        let clip_at = |id: &str, source: &str, in_ms, out_ms, start_ms, hold_ms| EditClip {
            id: id.into(),
            source_id: source.into(),
            in_ms,
            out_ms,
            speed: 1.0,
            start_ms,
            hold_ms,
            crop: None,
            zoom: None,
        };
        d.clips = vec![
            clip_at("c1", "s1", 0, 1500, 0, None),
            clip_at("c2", "s1", 800, 800, 1500, Some(500)),
            clip_at("c3", "s2", 0, 0, 2000, Some(500)),
            clip_at("c4", "s1", 1500, 3000, 2500, None),
        ];
        let key = |source_ms, rect| EditMaskKey { source_ms, rect };
        let mask = |id: &str, source: &str, style, keys| EditMask {
            id: id.into(),
            source_id: source.into(),
            style,
            strength: None,
            color: Some("#ff8800".into()),
            start_ms: 200,
            end_ms: 2600,
            fade_in_ms: None,
            fade_out_ms: None,
            keys,
        };
        d.masks = vec![
            mask(
                "m1",
                "s1",
                EditMaskStyle::Blur,
                vec![
                    key(300, [0.1, 0.1, 0.3, 0.2]),
                    key(2400, [0.5, 0.6, 0.2, 0.3]),
                ],
            ),
            mask(
                "m2",
                "s1",
                EditMaskStyle::Solid,
                vec![key(0, [0.6, 0.05, 0.3, 0.1])],
            ),
            mask(
                "m3",
                "s2",
                EditMaskStyle::Pixelate,
                vec![key(0, [0.2, 0.2, 0.5, 0.3])],
            ),
        ];
        let out = dir.join("out.mp4");
        let (args, total) = build_render_args(&d, out.to_str().unwrap(), false, None).unwrap();
        let run = std::process::Command::new(ffmpeg)
            .args(&args)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let probe = std::process::Command::new(ffmpeg)
            .args([
                "-v",
                "error",
                "-i",
                out.to_str().unwrap(),
                "-map",
                "0:v",
                "-f",
                "null",
                "-",
            ])
            .args(["-progress", "pipe:1"])
            .output()
            .unwrap();
        let frames = String::from_utf8_lossy(&probe.stdout)
            .lines()
            .filter_map(|l| l.strip_prefix("frame="))
            .next_back()
            .and_then(|v| v.trim().parse::<u32>().ok());
        assert_eq!(frames, Some(total));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
