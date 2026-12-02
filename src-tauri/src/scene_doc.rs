//! Per-scene sidecar documents and scene copying; a scene document is scenes/<stem>.json beside its TSX (the composition), holding the machine-editable half of a scene (name, text map, devices, camera track, duration mode) owned jointly by the app UI and Claude, with both writers sharing one atomic tmp+rename path and version guard so the frontend never touches files directly (see docs/decisions.md, "Project format & authoring").

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, State};

use crate::live_edits::{self, FileWrite};
use crate::workspace::{self, SettingsState, TrustState, MANIFEST_FILENAME};

/// Newest sidecar schema this binary understands (`read`/`write` reject anything newer).
const SCENE_DOC_VERSION: u64 = 1;

/// Fallback for scene entries without a recorded duration.
const DEFAULT_SCENE_DURATION_MS: u64 = 4000;

fn transition_is_valid(spec: &Value) -> bool {
    spec.as_object()
        .and_then(|object| object.get("type"))
        .map(Value::is_string)
        .unwrap_or(false)
}

fn catalogue_default_transition() -> Value {
    json!({ "type": "crossfade", "durationMs": 600 })
}

fn project_default_transition(manifest: &Value) -> Option<Value> {
    match manifest.get("defaultTransition") {
        Some(Value::Null) => None,
        Some(spec) if transition_is_valid(spec) => Some(spec.clone()),
        _ => Some(catalogue_default_transition()),
    }
}

fn seed_inserted_scene_transitions(
    scenes: &mut [Value],
    at: usize,
    default_transition: Option<&Value>,
) {
    let Some(default_transition) = default_transition else {
        return;
    };
    let appended = at + 1 == scenes.len();
    if appended && at > 0 && scenes[at - 1].get("transition").is_none() {
        scenes[at - 1]["transition"] = default_transition.clone();
    }
    if !appended && scenes[at].get("transition").is_none() {
        scenes[at]["transition"] = default_transition.clone();
    }
}

/// Validate and resolve a `scenes/<stem>.json` path under the project, traversal-hardened: reject anything that isn't exactly one flat path segment under `scenes/` (the `resolve_asset` lesson).
fn scene_doc_path(project: &Path, file: &str) -> Result<PathBuf, String> {
    let rest = file
        .strip_prefix("scenes/")
        .ok_or_else(|| format!("scene doc path must live under scenes/: {file:?}"))?;
    let ok = rest.ends_with(".json")
        && !rest.contains('/')
        && !rest.contains("..")
        && !rest.starts_with('.');
    if !ok {
        return Err(format!("invalid scene doc path: {file:?}"));
    }
    Ok(project.join(file))
}

/// Atomic JSON write: tmp + rename so a crash mid-save can never corrupt a document (the `edit.rs::write_doc` pattern; `project.json` writes here go through this too).
fn atomic_write_json(path: &Path, value: &Value) -> Result<(), String> {
    atomic_write_json_stamped(path, value).map(|_| ())
}

/// `atomic_write_json`, returning the landed content hash and stamp.
fn atomic_write_json_stamped(path: &Path, value: &Value) -> Result<(String, String), String> {
    let rel = path.display().to_string();
    atomic_write_json_checked(path, &rel, value, None).map(|w| (w.hash, w.stamp))
}

/// `atomic_write_json`, refused when `base` no longer matches the disk (checked right before the rename).
fn atomic_write_json_checked(
    path: &Path,
    rel: &str,
    value: &Value,
    base: Option<&str>,
) -> Result<live_edits::LandedWrite, String> {
    if path
        .file_name()
        .is_some_and(|name| name == MANIFEST_FILENAME)
    {
        if let (Some(dir), Ok(bytes)) = (path.parent(), std::fs::read(path)) {
            if let Ok(before) = serde_json::from_slice::<Value>(&bytes) {
                if before.get("scenes") != value.get("scenes") {
                    crate::library_previews::bind_scene_files(dir, &before)?;
                }
            }
        }
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    live_edits::write_bytes_checked(path, rel, (text + "\n").as_bytes(), base)
}

/// One project file's tracked write: refused when `base` no longer matches the disk, and reported with its hash and stamps.
fn tracked_write_json(
    project: &Path,
    rel: &str,
    value: &Value,
    base: Option<&str>,
) -> Result<FileWrite, String> {
    let path = project.join(rel);
    let landed = atomic_write_json_checked(&path, rel, value, base)?;
    Ok(FileWrite {
        file: rel.to_string(),
        hash: landed.hash,
        before: landed.before,
        stamp: landed.stamp,
    })
}

/// The manifest as JSON, migrated to v2 so no scenes-array edit ever mixes transition models.
fn read_manifest(project: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(project.join(MANIFEST_FILENAME))
        .map_err(|e| format!("reading project.json: {e}"))?;
    let mut manifest: Value =
        serde_json::from_str(&text).map_err(|e| format!("project.json isn't valid JSON: {e}"))?;
    migrate_manifest_transitions(&mut manifest);
    Ok(manifest)
}

fn manifest_scenes(manifest: &mut Value) -> Result<&mut Vec<Value>, String> {
    manifest
        .get_mut("scenes")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| "project.json has no scenes array".to_string())
}

/// Atomic text write, the `atomic_write_json` guarantee for scene TSX and the settings file: the bytes land whole or not at all.
pub(crate) fn atomic_write_text(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Read a scene's sidecar text; `None` when the scene has no document, the normal case for older scenes without one (the frontend renders them with no editing affordances).
#[tauri::command]
pub fn read_scene_doc(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    file: String,
) -> Result<Option<String>, String> {
    let path = scene_doc_path(&workspace::project_dir(&app, &state, &slug)?, &file)?;
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("reading {slug}/{file}: {e}")),
    }
}

/// A sidecar's text with the content hash it was read at, the base the app's next write of it must carry; `None` when the scene has no document.
#[derive(Debug, Clone, Serialize)]
pub struct SceneDocEntry {
    pub text: String,
    pub hash: String,
}

/// `read_scene_doc` plus the content hash, so an edit can never be written over a version it never saw.
#[tauri::command]
pub fn read_scene_doc_entry(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    file: String,
) -> Result<Option<SceneDocEntry>, String> {
    let path = scene_doc_path(&workspace::project_dir(&app, &state, &slug)?, &file)?;
    match std::fs::read(&path) {
        Ok(bytes) => Ok(Some(SceneDocEntry {
            hash: live_edits::content_hash(&bytes),
            text: String::from_utf8(bytes).map_err(|e| format!("reading {slug}/{file}: {e}"))?,
        })),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("reading {slug}/{file}: {e}")),
    }
}

/// Write a scene document (atomic); the text must parse as JSON with a supported `version`, a doc from a newer Kookaburra Cut is refused rather than rewritten blind. With `base_hash` the write is refused (`conflict:`) when the file changed since the app read or wrote it, `absent` meaning it must not exist yet.
#[tauri::command]
pub fn write_scene_doc(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    file: String,
    text: String,
    base_hash: Option<String>,
) -> Result<FileWrite, String> {
    workspace::restamping_trust(&app, &state, &slug, || {
        write_scene_doc_at(
            &workspace::project_dir_mut(&app, &state, &slug)?,
            &file,
            &text,
            base_hash.as_deref(),
        )
    })
}

pub(crate) fn write_scene_doc_at(
    project: &Path,
    file: &str,
    text: &str,
    base: Option<&str>,
) -> Result<FileWrite, String> {
    let doc: Value =
        serde_json::from_str(text).map_err(|e| format!("scene doc isn't valid JSON: {e}"))?;
    let version = doc.get("version").and_then(Value::as_u64).unwrap_or(0);
    if version == 0 {
        return Err("scene doc needs a numeric \"version\"".into());
    }
    if version > SCENE_DOC_VERSION {
        return Err(format!(
            "this scene doc uses version {version} — it needs a newer Kookaburra Cut"
        ));
    }
    scene_doc_path(project, file)?;
    tracked_write_json(project, file, &doc, base)
}

/// Manifest v2: transitions live on the OUTGOING scene. Legacy files stored each one on the incoming scene; shifting every transition one scene earlier reproduces the same boundaries, so migration never changes rendered output. Runs before any scenes-array edit so a file can never mix the two models; history snapshots stay verbatim (undo of a legacy file restores the legacy file).
fn migrate_manifest_transitions(manifest: &mut Value) {
    let version = manifest.get("version").and_then(Value::as_u64).unwrap_or(1);
    if version >= 2 {
        return;
    }
    if let Some(scenes) = manifest.get_mut("scenes").and_then(Value::as_array_mut) {
        for i in 0..scenes.len() {
            let next = scenes.get(i + 1).and_then(|s| s.get("transition")).cloned();
            if let Some(obj) = scenes[i].as_object_mut() {
                match next {
                    Some(spec) => {
                        obj.insert("transition".into(), spec);
                    }
                    None => {
                        obj.remove("transition");
                    }
                }
            }
        }
    }
    manifest["version"] = json!(2);
}

/// Patch one scene's `durationMs` in `project.json` (atomic); project.json stays the sequencing source of truth, the sidecar's `duration.mode` only tells the app whether to keep it synced (duration-follow). An explicit length unpins the scene's cut (`cutAt`, `align`). `file` is the scene the caller saw at `index`; a mismatch is refused.
#[tauri::command]
pub fn update_project_scene(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    index: usize,
    duration_ms: u64,
    file: Option<String>,
) -> Result<FileWrite, String> {
    workspace::restamping_trust(&app, &state, &slug, || {
        update_scene_duration_at(
            &workspace::project_dir_mut(&app, &state, &slug)?,
            index,
            file.as_deref(),
            duration_ms,
        )
    })
}

pub(crate) fn update_scene_duration_at(
    project: &Path,
    index: usize,
    expected: Option<&str>,
    duration_ms: u64,
) -> Result<FileWrite, String> {
    let mut manifest = read_manifest(project)?;
    let scenes = manifest_scenes(&mut manifest)?;
    live_edits::expect_scene_file(scenes, index, expected)?;
    let scene = scenes
        .get_mut(index)
        .ok_or_else(|| format!("project.json has no scene at index {index}"))?;
    scene["durationMs"] = json!(duration_ms);
    if let Some(entry) = scene.as_object_mut() {
        entry.remove("cutAt");
        entry.remove("align");
    }
    tracked_write_json(project, MANIFEST_FILENAME, &manifest, None)
}

/// Set or remove one scene's outgoing `transition` in `project.json` (atomic, manifest v2), the transition picker's write surface; `None` removes the key (a hard cut, which also restores the overlap to the timeline), the last scene is rejected since it has nothing to exit into, and the spec is schema-light on shape (the `set_project_theme` precedent: the loader normalises and degrades unknown types) but must be an object carrying a string `type` so a garbage write can't land. `file` guards the index like `update_project_scene`.
#[tauri::command]
pub fn update_project_scene_transition(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    index: usize,
    transition: Option<Value>,
    file: Option<String>,
) -> Result<FileWrite, String> {
    workspace::restamping_trust(&app, &state, &slug, || {
        set_scene_transition_at(
            &workspace::project_dir_mut(&app, &state, &slug)?,
            index,
            file.as_deref(),
            transition,
        )
    })
}

pub(crate) fn set_scene_transition_at(
    project: &Path,
    index: usize,
    expected: Option<&str>,
    transition: Option<Value>,
) -> Result<FileWrite, String> {
    if let Some(spec) = &transition {
        if !transition_is_valid(spec) {
            return Err("transition must be an object with a string `type`".into());
        }
    }
    let mut manifest = read_manifest(project)?;
    let scenes = manifest_scenes(&mut manifest)?;
    live_edits::expect_scene_file(scenes, index, expected)?;
    if index + 1 >= scenes.len() {
        return Err("the last scene has no outgoing transition".into());
    }
    let scene = scenes
        .get_mut(index)
        .ok_or_else(|| format!("project.json has no scene at index {index}"))?;
    match transition {
        Some(spec) => {
            scene["transition"] = spec;
        }
        None => {
            if let Some(obj) = scene.as_object_mut() {
                obj.remove("transition");
            }
        }
    }
    tracked_write_json(project, MANIFEST_FILENAME, &manifest, None)
}

fn apply_transition_to_manifest(
    manifest: &mut Value,
    transition: Option<&Value>,
) -> Result<(), String> {
    if let Some(spec) = &transition {
        if !transition_is_valid(spec) {
            return Err("transition must be an object with a string `type`".into());
        }
    }
    migrate_manifest_transitions(manifest);
    {
        let scenes = manifest
            .get_mut("scenes")
            .and_then(Value::as_array_mut)
            .ok_or("project.json has no scenes array")?;
        let boundary_count = scenes.len().saturating_sub(1);
        for scene in scenes.iter_mut().take(boundary_count) {
            match transition {
                Some(spec) => scene["transition"] = spec.clone(),
                None => {
                    if let Some(object) = scene.as_object_mut() {
                        object.remove("transition");
                    }
                }
            }
        }
    }
    manifest["defaultTransition"] = transition.cloned().unwrap_or(Value::Null);
    Ok(())
}

/// Apply one transition to every boundary and store it as the default for new boundaries. A null transition is an explicit hard-cut default, distinct from an older manifest with no default key.
#[tauri::command]
pub fn apply_project_transition_to_all(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    transition: Option<Value>,
) -> Result<FileWrite, String> {
    workspace::restamping_trust(&app, &state, &slug, || {
        let project = workspace::project_dir_mut(&app, &state, &slug)?;
        let mut manifest = read_manifest(&project)?;
        apply_transition_to_manifest(&mut manifest, transition.as_ref())?;
        tracked_write_json(&project, MANIFEST_FILENAME, &manifest, None)
    })
}

/// The raw project.json text; undo/redo snapshots the whole manifest around an edit so any manifest op restores generically, named distinctly from `workspace::read_project_manifest` (the plain load-path read) to avoid registering two commands under the same name, this one is the undo/redo snapshot surface only.
#[tauri::command]
pub fn read_project_manifest_snapshot(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
) -> Result<String, String> {
    std::fs::read_to_string(workspace::project_dir(&app, &state, &slug)?.join(MANIFEST_FILENAME))
        .map_err(|e| e.to_string())
}

/// Restore a whole project.json snapshot, the undo/redo write surface only (feature edits keep their narrow commands); validated as JSON with a scenes array so a corrupt snapshot can never land, atomic tmp+rename. A whole snapshot can't merge, so `base_hash` refuses it when project.json changed outside the app.
#[tauri::command]
pub fn write_project_manifest_snapshot(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    text: String,
    base_hash: Option<String>,
) -> Result<FileWrite, String> {
    workspace::restamping_trust(&app, &state, &slug, || {
        write_manifest_snapshot_at(
            &workspace::project_dir_mut(&app, &state, &slug)?,
            &slug,
            &text,
            base_hash.as_deref(),
        )
    })
}

pub(crate) fn write_manifest_snapshot_at(
    project: &Path,
    slug: &str,
    text: &str,
    base: Option<&str>,
) -> Result<FileWrite, String> {
    let manifest: Value =
        serde_json::from_str(text).map_err(|e| format!("manifest isn't valid JSON: {e}"))?;
    let Some(scenes) = manifest.get("scenes").and_then(Value::as_array) else {
        return Err("manifest needs a scenes array".into());
    };
    workspace::validate_scene_count(slug, scenes.len())?;
    tracked_write_json(project, MANIFEST_FILENAME, &manifest, base)
}

/// Remove a scene from the project: the manifest entry goes, and the TSX + sidecar files move to the Trash (recoverable); the last scene is protected since a project needs at least one, the playhead clamp and module reload are the frontend's job. `file` is the scene the caller means; when the index now holds another scene nothing is removed.
#[tauri::command]
pub fn remove_project_scene(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    index: usize,
    file: Option<String>,
) -> Result<(), String> {
    workspace::restamping_trust(&app, &state, &slug, || {
        let project = workspace::project_dir_mut(&app, &state, &slug)?;
        let removed = remove_scene_entry_at(&project, index, file.as_deref())?;
        // Files ride to the Trash after the manifest write lands, a failed manifest write must never leave the project pointing at trashed files.
        if let Some(file) = removed {
            if file.starts_with("scenes/") && !file.contains("..") {
                let tsx = project.join(&file);
                if tsx.is_file() {
                    let _ = workspace::trash_path(&tsx);
                }
                let sidecar = project.join(file.replace(".tsx", ".json"));
                if sidecar.is_file() {
                    let _ = workspace::trash_path(&sidecar);
                }
            }
        }
        Ok(())
    })
}

/// The manifest half of `remove_project_scene`; returns the removed entry's module path.
pub(crate) fn remove_scene_entry_at(
    project: &Path,
    index: usize,
    expected: Option<&str>,
) -> Result<Option<String>, String> {
    let mut manifest = read_manifest(project)?;
    let scenes = manifest_scenes(&mut manifest)?;
    live_edits::expect_scene_file(scenes, index, expected)?;
    if scenes.len() <= 1 {
        return Err("a project needs at least one scene".into());
    }
    if index >= scenes.len() {
        return Err(format!("project.json has no scene at index {index}"));
    }
    let removed = scenes.remove(index);
    atomic_write_json(&project.join(MANIFEST_FILENAME), &manifest)?;
    Ok(removed
        .get("file")
        .and_then(Value::as_str)
        .map(str::to_string))
}

/// Move a scene within the project; each scene's outgoing `transition` travels with it, predictable and reversible by moving back. `file` is the scene the caller means to move.
#[tauri::command]
pub fn move_project_scene(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    from: usize,
    to: usize,
    file: Option<String>,
) -> Result<(), String> {
    workspace::restamping_trust(&app, &state, &slug, || {
        move_scene_at(
            &workspace::project_dir_mut(&app, &state, &slug)?,
            from,
            to,
            file.as_deref(),
        )
    })
}

pub(crate) fn move_scene_at(
    project: &Path,
    from: usize,
    to: usize,
    expected: Option<&str>,
) -> Result<(), String> {
    let mut manifest = read_manifest(project)?;
    let scenes = manifest_scenes(&mut manifest)?;
    live_edits::expect_scene_file(scenes, from, expected)?;
    if from >= scenes.len() || to >= scenes.len() {
        return Err("scene index out of range".into());
    }
    if from == to {
        return Ok(());
    }
    let entry = scenes.remove(from);
    scenes.insert(to, entry);
    atomic_write_json(&project.join(MANIFEST_FILENAME), &manifest)
}

// ── Copied-document id re-minting ─────────────────────────────────────────────

/// The `<textKey><Suffix>` override keys a sidecar's `textStyle` carries (`sceneDocSchema.ts`).
const TEXT_STYLE_SUFFIXES: [&str; 8] = [
    "Color",
    "Font",
    "Size",
    "OffsetX",
    "OffsetY",
    "LineHeight",
    "RotationDeg",
    "Emphasis",
];

/// Give one entry a fresh `<prefix><n>` id, recording old -> new; an entry with no string id is left alone and takes no number. Repeated ids map to their FIRST sighting, the normalisers' own duplicate rule.
fn mint_id(entry: &mut Value, prefix: &str, n: &mut usize, map: &mut HashMap<String, String>) {
    let Some(old) = entry.get("id").and_then(Value::as_str).map(str::to_string) else {
        return;
    };
    *n += 1;
    let new = format!("{prefix}{n}");
    entry["id"] = json!(&new);
    map.entry(old).or_insert(new);
}

/// Renumber every entry of an array from 1 (`<prefix>1`, `<prefix>2`, …), returning the old -> new map its references follow.
fn renumber_ids(array: Option<&mut Value>, prefix: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut n = 0usize;
    if let Some(entries) = array.and_then(Value::as_array_mut) {
        for entry in entries {
            mint_id(entry, prefix, &mut n, &mut map);
        }
    }
    map
}

/// Rewrite one string field through a map; an absent or unmapped value is left exactly as it is.
fn remap_field(value: Option<&mut Value>, field: &str, map: &HashMap<String, String>) {
    let Some(object) = value.and_then(Value::as_object_mut) else {
        return;
    };
    let new = object
        .get(field)
        .and_then(Value::as_str)
        .and_then(|id| map.get(id))
        .cloned();
    if let Some(new) = new {
        object.insert(field.into(), json!(new));
    }
}

/// Rewrite an id-keyed record's KEYS through a map (`deviceLayout.devices`, comparison device records, the `ls-` text keys); every mapped entry lifts out before any lands back, so a swap can't clobber.
fn remap_keys(value: Option<&mut Value>, map: &HashMap<String, String>) {
    let Some(object) = value.and_then(Value::as_object_mut) else {
        return;
    };
    let moved: Vec<String> = object
        .keys()
        .filter(|key| map.contains_key(*key))
        .cloned()
        .collect();
    let mut taken: Vec<(String, Value)> = Vec::with_capacity(moved.len());
    for key in moved {
        if let Some(entry) = object.remove(&key) {
            taken.push((map[&key].clone(), entry));
        }
    }
    for (new, entry) in taken {
        object.insert(new, entry);
    }
}

/// Renumber a keyed track's `keys` from `k1` and point its `segments` at them (the shared KeyedTrack model: camera, rig, device, lighting, compare, chart, screenshot animation).
fn renumber_track(track: Option<&mut Value>) {
    let Some(track) = track else {
        return;
    };
    let keys = renumber_ids(track.get_mut("keys"), "k");
    let Some(segments) = track.get_mut("segments").and_then(Value::as_array_mut) else {
        return;
    };
    for segment in segments {
        remap_field(Some(segment), "from", &keys);
        remap_field(Some(segment), "to", &keys);
    }
}

/// Renumber the screenshot stack's layers (`l1`, …) and its items (`i1`, …, numbered across every layer since one scene shares the item space), rewriting each item's `attach.to`; returns the item map the `ls-<id>` text keys follow.
fn renumber_layered_screenshot(block: Option<&mut Value>) -> HashMap<String, String> {
    let mut items = HashMap::new();
    let Some(block) = block else {
        return items;
    };
    renumber_ids(block.get_mut("layers"), "l");
    let Some(layers) = block.get_mut("layers").and_then(Value::as_array_mut) else {
        return items;
    };
    let mut n = 0usize;
    for layer in layers.iter_mut() {
        if let Some(list) = layer.get_mut("items").and_then(Value::as_array_mut) {
            for item in list {
                mint_id(item, "i", &mut n, &mut items);
            }
        }
    }
    for layer in layers {
        if let Some(list) = layer.get_mut("items").and_then(Value::as_array_mut) {
            for item in list {
                remap_field(item.get_mut("attach"), "to", &items);
            }
        }
    }
    items
}

/// Point the `ls-<itemId>` text and `textStyle` keys at the re-minted items (`LayeredScreenshot.tsx`'s textKey contract).
fn remap_layered_text_keys(doc: &mut Value, items: &HashMap<String, String>) {
    if items.is_empty() {
        return;
    }
    let mut text: HashMap<String, String> = HashMap::new();
    let mut style: HashMap<String, String> = HashMap::new();
    for (old, new) in items {
        let (old, new) = (format!("ls-{old}"), format!("ls-{new}"));
        for suffix in TEXT_STYLE_SUFFIXES {
            style.insert(format!("{old}{suffix}"), format!("{new}{suffix}"));
        }
        text.insert(old, new);
    }
    remap_keys(doc.get_mut("text"), &text);
    remap_keys(doc.get_mut("textStyle"), &style);
}

/// Re-mint every scene-local id in a COPIED sidecar so a duplicate is a genuinely new scene rather than a second document wearing the source's ids: each namespace renumbers from 1 in document order (stable and diffable, these files are committed) and every cross-reference follows its target in the same pass, so a rig aim still finds its device and a segment still finds its keys. Two things deliberately do NOT move: `assets/…` paths (references to files, not ids), and lighting light/fixture ids, which `resolveLighting` merges whole-field across theme, project and scene, so a scene's lighting keys may name ids this document doesn't own.
fn remint_scene_doc_ids(doc: &mut Value) {
    let devices = renumber_ids(doc.get_mut("devices"), "d");
    renumber_ids(doc.get_mut("images"), "img");
    // Nothing in the document references a staged object, so its map is dropped.
    renumber_ids(doc.get_mut("objects"), "o");
    remap_field(doc.get_mut("duration"), "sourceDeviceId", &devices);
    remap_keys(
        doc.get_mut("deviceLayout")
            .and_then(|l| l.get_mut("devices")),
        &devices,
    );
    for field in ["media", "coverMedia"] {
        remap_keys(
            doc.get_mut("compare")
                .and_then(|c| c.get_mut("b"))
                .and_then(|b| b.get_mut(field)),
            &devices,
        );
    }
    remap_keys(
        doc.get_mut("compare")
            .and_then(|c| c.get_mut("b"))
            .and_then(|b| b.get_mut("deviceAppearance")),
        &devices,
    );

    // Only DEVICE ids move here, so only device-bound aims are remapped; media entries keep their own ids (nothing renumbers them, so a `duration.sourceMediaId` or a media aim still finds its entry), and the videoWindow and layeredScreenshot sentinels aren't in the map and stay verbatim, as does an id that resolves to nothing.
    if let Some(keys) = doc
        .get_mut("cameraRig")
        .and_then(|rig| rig.get_mut("keys"))
        .and_then(Value::as_array_mut)
    {
        for key in keys {
            let Some(aim) = key
                .get_mut("pose")
                .and_then(|pose| pose.get_mut("aim"))
                .filter(|aim| aim.get("mode").and_then(Value::as_str) == Some("object"))
            else {
                continue;
            };
            let new = aim
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| devices.get(id))
                .cloned();
            if let Some(new) = new {
                aim["id"] = json!(new);
            }
        }
    }

    // A device key's pose is keyed by device id, so it follows the renumbered devices or the animation orphans.
    if let Some(keys) = doc
        .get_mut("deviceTrack")
        .and_then(|track| track.get_mut("keys"))
        .and_then(Value::as_array_mut)
    {
        for key in keys {
            remap_keys(key.get_mut("pose"), &devices);
        }
    }

    // A screen tap names the device it sits on.
    if let Some(taps) = doc.get_mut("taps").and_then(Value::as_array_mut) {
        for tap in taps {
            remap_field(Some(tap), "device", &devices);
        }
    }

    renumber_track(doc.get_mut("camera"));
    renumber_track(doc.get_mut("cameraRig"));
    renumber_track(doc.get_mut("deviceTrack"));
    renumber_track(doc.get_mut("lighting"));
    renumber_track(doc.get_mut("compare").and_then(|c| c.get_mut("track")));
    renumber_track(doc.get_mut("chart").and_then(|c| c.get_mut("track")));
    renumber_track(
        doc.get_mut("layeredScreenshot")
            .and_then(|ls| ls.get_mut("animation")),
    );
    renumber_ids(
        doc.get_mut("chart")
            .and_then(|c| c.get_mut("data"))
            .and_then(|d| d.get_mut("series")),
        "s",
    );
    renumber_ids(
        doc.get_mut("frame").and_then(|f| f.get_mut("decorations")),
        "dec",
    );

    let items = renumber_layered_screenshot(doc.get_mut("layeredScreenshot"));
    remap_layered_text_keys(doc, &items);
}

/// The index guards an inserting command takes: `file` is the scene the caller saw at `index`, `position_file` the one it saw at `position` (the scene the new one lands before).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsertGuard {
    pub file: Option<String>,
    pub position_file: Option<String>,
}

fn guard_insert(
    scenes: &[Value],
    index: usize,
    file: Option<&str>,
    position: Option<usize>,
    position_file: Option<&str>,
) -> Result<(), String> {
    live_edits::expect_scene_file(scenes, index, file)?;
    if let Some(position) = position {
        live_edits::expect_scene_file(scenes, position, position_file)?;
    }
    Ok(())
}

/// Duplicate a scene: the TSX + sidecar copy to a freshly numbered stem (files stay the identity, but the copy mints a fresh unique scene id so React keys and id-keyed UI stay one-to-one, and `remint_scene_doc_ids` renumbers every id INSIDE the sidecar), the manifest entry lands at `position` (omitted/out-of-range = append) with `durationMs` and `transition` riding along; files write before the manifest so a failed manifest write can never point at missing files.
#[tauri::command]
pub fn duplicate_scene(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    index: usize,
    position: Option<usize>,
    guard: Option<InsertGuard>,
) -> Result<SceneCopyResult, String> {
    workspace::restamping_trust(&app, &state, &slug, || {
        workspace::require_multiple_scenes(&slug)?;
        let project = workspace::project_dir_mut(&app, &state, &slug)?;
        let manifest_path = project.join(MANIFEST_FILENAME);
        let mut manifest = read_manifest(&project)?;
        let guard = guard.unwrap_or_default();
        guard_insert(
            manifest_scenes(&mut manifest)?,
            index,
            guard.file.as_deref(),
            position,
            guard.position_file.as_deref(),
        )?;
        let source = manifest
            .get("scenes")
            .and_then(Value::as_array)
            .ok_or("project.json has no scenes array")?
            .get(index)
            .cloned()
            .ok_or_else(|| format!("project.json has no scene at index {index}"))?;
        let file = source
            .get("file")
            .and_then(Value::as_str)
            .ok_or("scene entry has no file")?
            .to_string();
        if !file.starts_with("scenes/") || file.contains("..") {
            return Err(format!("invalid scene path: {file:?}"));
        }
        let tsx = std::fs::read_to_string(project.join(&file))
            .map_err(|e| format!("reading {file}: {e}"))?;
        let doc_file_src = file.replace(".tsx", ".json");
        let doc = match std::fs::read_to_string(project.join(&doc_file_src)) {
            Ok(text) => Some(
                serde_json::from_str::<Value>(&text)
                    .map_err(|e| format!("scene doc isn't valid JSON: {e}"))?,
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("reading {doc_file_src}: {e}")),
        };

        let scenes_dir = project.join("scenes");
        let stem_src = file.trim_start_matches("scenes/").trim_end_matches(".tsx");
        let source_name = doc
            .as_ref()
            .and_then(|d| d.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string);
        // Display-name fallback mirrors the frontend: sidecar name, else the stem minus its numeric prefix.
        let base_name = source_name.clone().unwrap_or_else(|| {
            stem_src
                .split_once('-')
                .map_or(stem_src, |(_, rest)| rest)
                .replace('-', " ")
        });
        let base = slugify(&format!("{base_name} copy"));
        let stem = format!("{:02}-{base}", next_prefix(&scenes_dir));
        let new_file = format!("scenes/{stem}.tsx");
        let new_doc_file = format!("scenes/{stem}.json");

        let scene_id = free_scene_id(&base, &collect_scene_ids(&scenes_dir));
        let tsx = match rewrite_define_scene_id(&tsx, &scene_id) {
            Some(minted) => minted,
            None => {
                log::warn!("{file} has no readable defineScene id, the copy keeps the source's");
                tsx
            }
        };
        atomic_write_text(&scenes_dir.join(format!("{stem}.tsx")), &tsx)?;

        if let Some(mut doc) = doc {
            if let Some(name) = &source_name {
                doc["name"] = json!(format!("{name} copy"));
            }
            remint_scene_doc_ids(&mut doc);
            atomic_write_json(&scene_doc_path(&project, &new_doc_file)?, &doc)?;
        }

        let scenes = manifest
            .get_mut("scenes")
            .and_then(Value::as_array_mut)
            .ok_or("project.json has no scenes array")?;
        let duration_ms = source
            .get("durationMs")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_SCENE_DURATION_MS);
        let mut entry = json!({ "file": new_file, "durationMs": duration_ms });
        // The source's outgoing transition always rides along (the move_project_scene convention): a copy that lands last carries it inert, and it comes alive if a later copy lands behind it, which is what duplicating a block of scenes needs.
        if let Some(transition) = source.get("transition") {
            entry["transition"] = transition.clone();
        }
        match position {
            Some(i) if i < scenes.len() => scenes.insert(i, entry),
            _ => scenes.push(entry),
        }
        atomic_write_json(&manifest_path, &manifest)?;

        Ok(SceneCopyResult {
            file: new_file,
            doc_file: new_doc_file,
            scene_id,
            duration_ms,
        })
    })
}

fn is_project_asset_ref(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("assets/") else {
        return false;
    };
    !rest.is_empty()
        && value
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

/// Every `assets/...` path a scene's TSX mentions; over-capture is harmless because callers gate on the file existing in the source project.
pub(crate) fn scan_asset_refs(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut found: Vec<String> = Vec::new();
    let mut from = 0;
    while let Some(pos) = text[from..].find("assets/") {
        let start = from + pos;
        let prev = if start == 0 {
            None
        } else {
            Some(bytes[start - 1])
        };
        let standalone = !matches!(prev, Some(p) if p.is_ascii_alphanumeric()
            || matches!(p, b'-' | b'_' | b'.' | b'/'));
        let mut end = start + "assets/".len();
        while end < bytes.len() {
            let c = bytes[end];
            if c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-' | b'/' | b' ') {
                end += 1;
            } else {
                break;
            }
        }
        let rel = text[start..end].trim_end_matches([' ', '.']);
        if standalone && is_project_asset_ref(rel) && !found.iter().any(|f| f == rel) {
            found.push(rel.to_string());
        }
        from = end.max(start + 1);
    }
    found
}

pub(crate) fn collect_json_asset_refs(value: &Value) -> Vec<String> {
    fn walk(value: &Value, found: &mut Vec<String>, seen: &mut HashSet<String>) {
        match value {
            Value::String(path) if is_project_asset_ref(path) => {
                if seen.insert(path.clone()) {
                    found.push(path.clone());
                }
            }
            Value::Array(values) => {
                for value in values {
                    walk(value, found, seen);
                }
            }
            Value::Object(values) => {
                for value in values.values() {
                    walk(value, found, seen);
                }
            }
            _ => {}
        }
    }

    let mut found = Vec::new();
    let mut seen = HashSet::new();
    walk(value, &mut found, &mut seen);
    found
}

fn rewrite_json_asset_refs(value: &mut Value, replacements: &[(String, String)]) {
    match value {
        Value::String(path) => {
            if let Some((_, replacement)) = replacements.iter().find(|(source, _)| source == path) {
                *path = replacement.clone();
            }
        }
        Value::Array(values) => {
            for value in values {
                rewrite_json_asset_refs(value, replacements);
            }
        }
        Value::Object(values) => {
            for value in values.values_mut() {
                rewrite_json_asset_refs(value, replacements);
            }
        }
        _ => {}
    }
}

fn rewrite_text_asset_refs(text: &str, replacements: &[(String, String)]) -> String {
    fn path_byte(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'/' | b' ')
    }

    fn find_standalone(text: &str, from: usize, source: &str) -> Option<usize> {
        let bytes = text.as_bytes();
        let mut search_from = from;
        while let Some(offset) = text[search_from..].find(source) {
            let start = search_from + offset;
            let end = start + source.len();
            let starts_clean = start == 0 || !path_byte(bytes[start - 1]);
            let ends_clean = end == bytes.len() || !path_byte(bytes[end]);
            if starts_clean && ends_clean {
                return Some(start);
            }
            search_from = end;
        }
        None
    }

    let mut rewritten = String::with_capacity(text.len());
    let mut from = 0;
    while from < text.len() {
        let next = replacements
            .iter()
            .filter_map(|(source, replacement)| {
                find_standalone(text, from, source).map(|start| (start, source, replacement))
            })
            .min_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.len().cmp(&a.1.len())));
        let Some((start, source, replacement)) = next else {
            rewritten.push_str(&text[from..]);
            break;
        };
        rewritten.push_str(&text[from..start]);
        rewritten.push_str(replacement);
        from = start + source.len();
    }
    rewritten
}

/// First free sibling name for `name` in `dir`: stem-2.ext, stem-3.ext, …
fn free_sibling_name(dir: &Path, name: &str) -> String {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_owned(), Some(e.to_owned())),
        _ => (name.to_owned(), None),
    };
    let mut n = 1u32;
    loop {
        n += 1;
        let candidate = match &ext {
            Some(e) => format!("{stem}-{n}.{e}"),
            None => format!("{stem}-{n}"),
        };
        if !dir.join(&candidate).exists() {
            return candidate;
        }
    }
}

fn copy_scene_assets(
    project: &Path,
    dest: &Path,
    tsx: &mut String,
    doc: &mut Option<Value>,
    entry: &mut Value,
    shared: &mut Value,
    sample_pool: Option<&Path>,
) -> Result<(), String> {
    let mut refs = scan_asset_refs(tsx);
    for rel in collect_json_asset_refs(entry)
        .into_iter()
        .chain(collect_json_asset_refs(shared))
    {
        if !refs.contains(&rel) {
            refs.push(rel);
        }
    }
    if let Some(doc) = doc.as_ref() {
        for rel in collect_json_asset_refs(doc) {
            if !refs.iter().any(|existing| existing == &rel) {
                refs.push(rel);
            }
        }
    }

    let mut sources = Vec::new();
    for rel in refs {
        let present = |root: &Path, rel: &str| std::fs::symlink_metadata(root.join(rel)).is_ok();
        let (root, src_rel) = if present(project, &rel) {
            (project, rel.as_str())
        } else {
            match sample_pool.zip(
                rel.strip_prefix("assets/")
                    .filter(|name| !name.contains('/')),
            ) {
                Some((pool, name)) if present(pool, name) => (pool, name),
                _ => continue,
            }
        };
        let src_path = require_inside(root, src_rel)
            .map_err(|_| format!("{rel} points outside its project"))?;
        if src_path.is_file() {
            sources.push((rel, src_path));
        }
    }

    let mut replacements = Vec::new();
    for (rel, src_path) in sources {
        let (dir_rel, name) = rel.rsplit_once('/').unwrap_or(("assets", rel.as_str()));
        let dest_dir = dest.join(dir_rel);
        let mut dest_path = dest_dir.join(name);
        if dest_path.is_file() {
            let same = std::fs::read(&src_path)
                .and_then(|a| std::fs::read(&dest_path).map(|b| a == b))
                .unwrap_or(false);
            if same {
                continue;
            }
            let free = free_sibling_name(&dest_dir, name);
            let new_rel = format!("{dir_rel}/{free}");
            dest_path = dest_dir.join(&free);
            replacements.push((rel.clone(), new_rel));
        }
        std::fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;
        std::fs::copy(&src_path, &dest_path).map_err(|e| format!("copying {rel}: {e}"))?;
        workspace::touch_now(&dest_path);
    }

    if !replacements.is_empty() {
        *tsx = rewrite_text_asset_refs(tsx, &replacements);
        if let Some(doc) = doc.as_mut() {
            rewrite_json_asset_refs(doc, &replacements);
        }
        rewrite_json_asset_refs(entry, &replacements);
        rewrite_json_asset_refs(shared, &replacements);
    }
    Ok(())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopiedSceneResult {
    #[serde(flatten)]
    pub scene: SceneCopyResult,
    pub index: usize,
    /// The copy's sidecar display name, when it has one.
    pub name: Option<String>,
    /// Source `shared` keys copied into the destination manifest, which lacked them.
    pub shared_keys: Vec<String>,
}

/// Copy scene content and assets, preserving effects and committing its final position in one manifest write. `name` renames the copy (sidecar name, stem and scene id follow it).
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn copy_scene_to_project(
    app: AppHandle,
    window: tauri::Window,
    state: State<'_, SettingsState>,
    trust: State<'_, TrustState>,
    slug: String,
    index: usize,
    dest_slug: String,
    position: Option<usize>,
    name: Option<String>,
    guard: Option<InsertGuard>,
) -> Result<CopiedSceneResult, String> {
    // The render window only copies for the agent's own `insertPreset`.
    let by_person = window.label() != "render";
    workspace::restamping_trust_as(&app, &state, &dest_slug, by_person, || {
        workspace::require_multiple_scenes(&dest_slug)?;
        if slug == dest_slug {
            return Err("pick a different project to copy into".into());
        }
        workspace::require_source_allowed(&app, &state, &trust, &slug)?;
        let project = workspace::project_dir(&app, &state, &slug)?;
        let dest = workspace::project_dir_mut(&app, &state, &dest_slug)?;
        let guard = guard.unwrap_or_default();
        if guard.file.is_some() {
            guard_insert(
                manifest_scenes(&mut read_manifest(&project)?)?,
                index,
                guard.file.as_deref(),
                None,
                None,
            )?;
        }
        if guard.position_file.is_some() {
            guard_insert(
                manifest_scenes(&mut read_manifest(&dest)?)?,
                0,
                None,
                position,
                guard.position_file.as_deref(),
            )?;
        }
        let sample_pool = matches!(
            workspace::parse_project_id(&slug)?.0,
            workspace::ProjectScope::BundledTemplate | workspace::ProjectScope::BundledPreset
        )
        .then(|| workspace::samples_root(&app));
        copy_named_scene_between(
            &project,
            &dest,
            index,
            &slug,
            &dest_slug,
            position,
            sample_pool.as_deref(),
            name.as_deref().map(str::trim).filter(|n| !n.is_empty()),
        )
    })
}

#[cfg(test)]
pub(crate) fn copy_scene_between(
    project: &Path,
    dest: &Path,
    index: usize,
    slug: &str,
    dest_slug: &str,
    position: Option<usize>,
    sample_pool: Option<&Path>,
) -> Result<CopiedSceneResult, String> {
    copy_named_scene_between(
        project,
        dest,
        index,
        slug,
        dest_slug,
        position,
        sample_pool,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn copy_named_scene_between(
    project: &Path,
    dest: &Path,
    index: usize,
    slug: &str,
    dest_slug: &str,
    position: Option<usize>,
    sample_pool: Option<&Path>,
    name: Option<&str>,
) -> Result<CopiedSceneResult, String> {
    workspace::require_multiple_scenes(dest_slug)?;
    let is_preset = workspace::is_preset_id(slug)?;
    let dest_manifest_path = dest.join(MANIFEST_FILENAME);
    if !dest_manifest_path.is_file() {
        return Err(format!("no project named {dest_slug} in the workspace"));
    }

    let text = std::fs::read_to_string(project.join(MANIFEST_FILENAME))
        .map_err(|e| format!("reading project.json: {e}"))?;
    let source_manifest: Value =
        serde_json::from_str(&text).map_err(|e| format!("project.json isn't valid JSON: {e}"))?;
    let source_count = source_manifest
        .get("scenes")
        .and_then(Value::as_array)
        .ok_or("project.json has no scenes array")?
        .len();
    workspace::validate_scene_count(slug, source_count)?;
    let mut source = source_manifest
        .get("scenes")
        .and_then(Value::as_array)
        .ok_or("project.json has no scenes array")?
        .get(index)
        .cloned()
        .ok_or_else(|| format!("project.json has no scene at index {index}"))?;
    let file = source
        .get("file")
        .and_then(Value::as_str)
        .ok_or("scene entry has no file")?
        .to_string();
    if !file.starts_with("scenes/") || file.contains("..") {
        return Err(format!("invalid scene path: {file:?}"));
    }
    let mut tsx = std::fs::read_to_string(require_inside(project, &file)?)
        .map_err(|e| format!("reading {file}: {e}"))?;
    let doc_file_src = file.replace(".tsx", ".json");
    let doc_path = project.join(&doc_file_src);
    if std::fs::symlink_metadata(&doc_path).is_ok() {
        require_inside(project, &doc_file_src)?;
    }
    let mut doc = match std::fs::read_to_string(&doc_path) {
        Ok(text) => Some(
            serde_json::from_str::<Value>(&text)
                .map_err(|e| format!("scene doc isn't valid JSON: {e}"))?,
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("reading {doc_file_src}: {e}")),
    };

    let dest_text = std::fs::read_to_string(&dest_manifest_path)
        .map_err(|e| format!("reading {dest_slug}/project.json: {e}"))?;
    let mut dest_manifest: Value = serde_json::from_str(&dest_text)
        .map_err(|e| format!("{dest_slug}/project.json isn't valid JSON: {e}"))?;
    let mut shared = Value::Object(missing_shared(&source_manifest, &dest_manifest));

    copy_scene_assets(
        project,
        dest,
        &mut tsx,
        &mut doc,
        &mut source,
        &mut shared,
        sample_pool,
    )?;

    migrate_manifest_transitions(&mut dest_manifest);
    if is_preset {
        inherit_preset_context(&mut doc, &dest_manifest);
    }
    let default_transition = is_preset
        .then(|| project_default_transition(&dest_manifest))
        .flatten();
    if let Some(name) = name {
        let doc = doc.get_or_insert_with(|| json!({ "version": SCENE_DOC_VERSION }));
        if let Some(fields) = doc.as_object_mut() {
            fields.insert("name".into(), Value::String(name.to_owned()));
        }
    }

    // Fresh stem in the destination, keeping the source's display name.
    let scenes_dir = dest.join("scenes");
    std::fs::create_dir_all(&scenes_dir).map_err(|e| e.to_string())?;
    let stem_src = file.trim_start_matches("scenes/").trim_end_matches(".tsx");
    let base_name = doc
        .as_ref()
        .and_then(|d| d.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            stem_src
                .split_once('-')
                .map_or(stem_src, |(_, rest)| rest)
                .replace('-', " ")
        });
    let base = slugify(&base_name);
    let stem = format!("{:02}-{base}", next_prefix(&scenes_dir));
    let new_file = format!("scenes/{stem}.tsx");
    let new_doc_file = format!("scenes/{stem}.json");

    // Minted against the DESTINATION's ids, and after the asset re-point so the splice is the last edit.
    let scene_id = free_scene_id(&base, &collect_scene_ids(&scenes_dir));
    match rewrite_define_scene_id(&tsx, &scene_id) {
        Some(minted) => tsx = minted,
        None => log::warn!("{file} has no readable defineScene id, the copy keeps the source's"),
    }
    atomic_write_text(&scenes_dir.join(format!("{stem}.tsx")), &tsx)?;
    if let Some(doc) = &mut doc {
        remint_scene_doc_ids(doc);
        atomic_write_json(&scene_doc_path(dest, &new_doc_file)?, doc)?;
    }

    let scenes = dest_manifest
        .get_mut("scenes")
        .and_then(Value::as_array_mut)
        .ok_or(format!("{dest_slug}/project.json has no scenes array"))?;
    let duration_ms = source
        .get("durationMs")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_SCENE_DURATION_MS);
    let mut entry = json!({ "file": new_file, "durationMs": duration_ms });
    if let Some(effects) = source.get("effects") {
        entry["effects"] = effects.clone();
    }
    let at = position.unwrap_or(scenes.len()).min(scenes.len());
    scenes.insert(at, entry);
    seed_inserted_scene_transitions(scenes, at, default_transition.as_ref());
    let shared_keys = inherit_shared(&mut dest_manifest, shared);
    atomic_write_json(&dest_manifest_path, &dest_manifest)?;

    let name = doc
        .as_ref()
        .and_then(|d| d.get("name"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(CopiedSceneResult {
        scene: SceneCopyResult {
            file: new_file,
            doc_file: new_doc_file,
            scene_id,
            duration_ms,
        },
        index: at,
        name,
        shared_keys,
    })
}

/// The source manifest's `shared` keys the destination lacks (never overwriting); none when the destination's `shared` isn't an object.
fn missing_shared(source: &Value, dest: &Value) -> serde_json::Map<String, Value> {
    let Some(from) = source.get("shared").and_then(Value::as_object) else {
        return serde_json::Map::new();
    };
    let have = match dest.get("shared") {
        None => None,
        Some(Value::Object(have)) => Some(have),
        Some(_) => return serde_json::Map::new(),
    };
    from.iter()
        .filter(|(key, _)| !have.is_some_and(|have| have.contains_key(*key)))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// Adds the inherited `shared` keys (their asset paths already copied and re-pointed) to the destination; returns their names.
fn inherit_shared(dest: &mut Value, inherited: Value) -> Vec<String> {
    let Value::Object(inherited) = inherited else {
        return Vec::new();
    };
    if inherited.is_empty() {
        return Vec::new();
    }
    let Some(into) = dest.as_object_mut().and_then(|manifest| {
        manifest
            .entry("shared")
            .or_insert_with(|| json!({}))
            .as_object_mut()
    }) else {
        return Vec::new();
    };
    let keys = inherited.keys().cloned().collect();
    into.extend(inherited);
    keys
}

fn inherit_preset_context(doc: &mut Option<Value>, manifest: &Value) {
    let stamp = manifest
        .get("appliedBackground")
        .filter(|value| value.is_object());
    if doc.is_none()
        && stamp.is_some_and(|stamp| {
            stamp.get("background").is_some() || stamp.get("backdrop").is_some()
        })
    {
        *doc = Some(json!({ "version": SCENE_DOC_VERSION }));
    }
    let Some(doc) = doc.as_mut().filter(|value| value.is_object()) else {
        return;
    };
    inherit_applied_background(doc, stamp);
    let Some(icon) = resolved_claimed_frame_icon(doc, manifest.get("frame")) else {
        return;
    };
    let Some(items) = doc
        .get_mut("managedText")
        .and_then(|managed| managed.get_mut("items"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    if !items
        .iter()
        .any(|item| item.get("key").and_then(Value::as_str) == Some("frameIcon"))
    {
        items.insert(
            0,
            json!({ "key": "frameIcon", "type": "icon", "icon": icon }),
        );
    }
}

/// One scene of a workspace project as listed to the copy-from picker.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneListing {
    pub index: usize,
    pub file: String,
    pub stem: String,
    pub name: String,
    pub duration_ms: u64,
    /// The sidecar's own theme, which a copy keeps whatever the destination's theme.
    pub theme_id: Option<String>,
    /// The cached picker thumb, when that project has one for this scene.
    pub thumb: Option<String>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSceneListing {
    pub theme_id: Option<String>,
    pub scenes: Vec<SceneListing>,
}

/// Refuses a source path that resolves outside its project folder (a link, or a missing file).
fn require_inside(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let path = root.join(rel);
    let inside = root
        .canonicalize()
        .ok()
        .zip(path.canonicalize().ok())
        .is_some_and(|(root, real)| real.starts_with(root));
    if inside {
        Ok(path)
    } else if path.exists() || std::fs::symlink_metadata(&path).is_ok() {
        Err(format!("{rel} points outside its project"))
    } else {
        Err(format!("{rel} is missing"))
    }
}

fn valid_scene_file(file: &str) -> Result<(), String> {
    let name = file.strip_prefix("scenes/").unwrap_or("");
    if name.is_empty() || name.contains('/') || name.contains("..") || !name.ends_with(".tsx") {
        return Err(format!("invalid scene path: {file:?}"));
    }
    Ok(())
}

fn list_scenes_in(project: &Path, thumbs: Option<&Path>) -> Result<ProjectSceneListing, String> {
    let text = std::fs::read_to_string(project.join(MANIFEST_FILENAME))
        .map_err(|e| format!("reading project.json: {e}"))?;
    let manifest: Value =
        serde_json::from_str(&text).map_err(|e| format!("project.json isn't valid JSON: {e}"))?;
    let scenes = manifest
        .get("scenes")
        .and_then(Value::as_array)
        .ok_or("project.json has no scenes array")?;
    let text_of = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let scenes = scenes
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let file = entry.get("file").and_then(Value::as_str).unwrap_or("");
            let stem = file
                .trim_start_matches("scenes/")
                .trim_end_matches(".tsx")
                .to_string();
            let checked = valid_scene_file(file).and_then(|()| require_inside(project, file));
            let doc_file = file.replace(".tsx", ".json");
            let checked =
                checked.and_then(
                    |path| match std::fs::symlink_metadata(project.join(&doc_file)) {
                        Ok(_) => require_inside(project, &doc_file).map(|_| path),
                        Err(_) => Ok(path),
                    },
                );
            let doc = checked.as_ref().ok().and_then(|_| {
                std::fs::read_to_string(project.join(&doc_file))
                    .ok()
                    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            });
            let thumb = checked
                .as_ref()
                .ok()
                .and(thumbs)
                .filter(|_| !stem.contains('/'))
                .map(|dir| dir.join(format!("{stem}.png")))
                .filter(|path| path.is_file())
                .map(|path| path.to_string_lossy().into_owned());
            SceneListing {
                index,
                file: file.to_string(),
                name: text_of(doc.as_ref().and_then(|d| d.get("name")))
                    .unwrap_or_else(|| stem.clone()),
                stem,
                duration_ms: entry
                    .get("durationMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_SCENE_DURATION_MS),
                theme_id: text_of(doc.as_ref().and_then(|d| d.get("themeId"))),
                thumb,
                problem: checked.err(),
            }
        })
        .collect();
    Ok(ProjectSceneListing {
        theme_id: text_of(manifest.get("themeId")),
        scenes,
    })
}

/// List another project's scenes without loading it: manifest order, sidecar display names with the file-stem fallback (the loaded-project derivation), and the thumbs its own pickers cached.
#[tauri::command]
pub fn list_project_scenes(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
) -> Result<ProjectSceneListing, String> {
    let project = workspace::project_dir(&app, &state, &slug)?;
    let thumbs = workspace::scene_thumbs_dir_for(&app, &state, &slug).ok();
    list_scenes_in(&project, thumbs.as_deref()).map_err(|e| format!("{slug}: {e}"))
}

/// Set a project's project-level theme (`project.json.themeId`, atomic), the New-project theme step and the main-window theme mode; the id is either a bundled `kookaburra-*` or a workspace `ws:<slug>`, the frontend resolves (and degrades) it on load.
#[tauri::command]
pub fn set_project_theme(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    theme_id: String,
) -> Result<FileWrite, String> {
    workspace::restamping_trust(&app, &state, &slug, || {
        let project = workspace::project_dir_mut(&app, &state, &slug)?;
        let text = std::fs::read_to_string(project.join(MANIFEST_FILENAME))
            .map_err(|e| format!("reading project.json: {e}"))?;
        let mut manifest: Value = serde_json::from_str(&text)
            .map_err(|e| format!("project.json isn't valid JSON: {e}"))?;
        manifest["themeId"] = json!(theme_id);
        tracked_write_json(&project, MANIFEST_FILENAME, &manifest, None)
    })
}

/// Set or remove the project soundtrack (`project.json.audio`, atomic), the media library's "Use as soundtrack" write surface; schema-light (the `set_project_theme` precedent): must be an object with a string `file` when present, the loader probes and degrades.
#[tauri::command]
pub fn set_project_audio(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
    audio: Option<Value>,
) -> Result<FileWrite, String> {
    workspace::restamping_trust(&app, &state, &slug, || {
        if let Some(spec) = &audio {
            let ok = spec
                .as_object()
                .and_then(|o| o.get("file"))
                .map(Value::is_string)
                .unwrap_or(false);
            if !ok {
                return Err("audio must be an object with a string `file`".into());
            }
        }
        let project = workspace::project_dir_mut(&app, &state, &slug)?;
        let text = std::fs::read_to_string(project.join(MANIFEST_FILENAME))
            .map_err(|e| format!("reading project.json: {e}"))?;
        let mut manifest: Value = serde_json::from_str(&text)
            .map_err(|e| format!("project.json isn't valid JSON: {e}"))?;
        match audio {
            Some(spec) => manifest["audio"] = spec,
            None => {
                if let Some(obj) = manifest.as_object_mut() {
                    obj.remove("audio");
                }
            }
        }
        tracked_write_json(&project, MANIFEST_FILENAME, &manifest, None)
    })
}

// ── Scene identity ────────────────────────────────────────────────────────────

/// How far past `defineScene({` the id scan reads; the id is the first key in every template, so a scene that buries it deeper simply keeps whatever id it has.
const SCENE_ID_SCAN_BUDGET: usize = 4096;

/// Bigger than any scene TSX (a few KiB): the id scan and the healer skip anything above it rather than read it into memory.
const SCENE_TSX_MAX_BYTES: u64 = 512 * 1024;

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$')
}

/// Index of the next non-whitespace byte at or after `i`.
fn skip_ws(bytes: &[u8], mut i: usize) -> Option<usize> {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i < bytes.len() {
        Some(i)
    } else {
        None
    }
}

/// Content span of the string literal opening at `q`; a template literal carrying `${` is refused because an interpolated id isn't a stable identity.
fn string_content(bytes: &[u8], q: usize) -> Option<(usize, usize)> {
    let quote = *bytes.get(q)?;
    if !matches!(quote, b'"' | b'\'' | b'`') {
        return None;
    }
    let mut i = q + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'$' if quote == b'`' && bytes.get(i + 1) == Some(&b'{') => return None,
            c if c == quote => return Some((q + 1, i)),
            _ => i += 1,
        }
    }
    None
}

/// Index just past the string literal opening at `q`.
fn skip_string(bytes: &[u8], q: usize, end: usize) -> Option<usize> {
    let quote = bytes[q];
    let mut i = q + 1;
    while i < end {
        match bytes[i] {
            b'\\' => i += 2,
            c if c == quote => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// Walk the object literal opening at `open` and return the span of its top-level `id` string; comments and strings are opaque, and the key must sit in key position at depth 1 so `key={d.id}` and a nested device's `id` can never match.
fn scan_scene_id(bytes: &[u8], open: usize) -> Option<(usize, usize)> {
    let end = bytes.len().min(open.saturating_add(SCENE_ID_SCAN_BUDGET));
    let mut i = open + 1;
    let mut depth = 1usize;
    let mut prev = b'{';
    while i < end {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < end && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < end && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = end.min(i + 2);
            continue;
        }
        if matches!(c, b'"' | b'\'' | b'`') {
            i = skip_string(bytes, i, end)?;
            prev = c;
            continue;
        }
        if depth == 1 && matches!(prev, b'{' | b',') && bytes[i..].starts_with(b"id") {
            if let Some(colon) = skip_ws(bytes, i + 2).filter(|&j| bytes[j] == b':') {
                return string_content(bytes, skip_ws(bytes, colon + 1)?);
            }
        }
        match c {
            b'{' | b'[' | b'(' => depth += 1,
            b'}' | b']' | b')' => {
                depth -= 1;
                if depth == 0 {
                    return None;
                }
            }
            _ => {}
        }
        prev = c;
        i += 1;
    }
    None
}

/// Byte span of a scene's `defineScene({ id: "…" })` literal CONTENT (quotes excluded); hand-rolled scanning in the `scan_asset_refs` style, since the shell carries no regex crate. The call is the token followed by `(` then `{`, which leaves the import line and a doc-comment mention behind.
fn find_define_scene_id(src: &str) -> Option<(usize, usize)> {
    let bytes = src.as_bytes();
    let mut from = 0usize;
    while from < src.len() {
        let token = from + src[from..].find("defineScene")?;
        from = token + "defineScene".len();
        if token > 0 && is_ident_byte(bytes[token - 1]) {
            continue;
        }
        let Some(paren) = skip_ws(bytes, from).filter(|&i| bytes[i] == b'(') else {
            continue;
        };
        let Some(brace) = skip_ws(bytes, paren + 1).filter(|&i| bytes[i] == b'{') else {
            continue;
        };
        if let Some(span) = scan_scene_id(bytes, brace) {
            return Some(span);
        }
    }
    None
}

/// Mint a new id into a scene's `defineScene` call: a pure byte splice, so every other byte of the file survives verbatim.
fn rewrite_define_scene_id(src: &str, new_id: &str) -> Option<String> {
    let (start, end) = find_define_scene_id(src)?;
    let mut out = String::with_capacity(src.len() + new_id.len());
    out.push_str(&src[..start]);
    out.push_str(new_id);
    out.push_str(&src[end..]);
    Some(out)
}

/// First free scene id for `base`: base, base-2, base-3, … (the `free_sibling_name` shape).
fn free_scene_id(base: &str, taken: &HashSet<String>) -> String {
    if !taken.contains(base) {
        return base.to_string();
    }
    let mut n = 1u32;
    loop {
        n += 1;
        let candidate = format!("{base}-{n}");
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
}

/// A scene's minted id and its text; `None` for a file that is missing, oversized, not UTF-8, or carries no `defineScene` id (persistent morph modules share `scenes/`).
fn read_scene_id(path: &Path) -> Option<(String, String)> {
    if std::fs::metadata(path).ok()?.len() > SCENE_TSX_MAX_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let (start, end) = find_define_scene_id(&text)?;
    Some((text[start..end].to_string(), text))
}

/// Every scene id currently minted under `scenes/`.
fn collect_scene_ids(scenes_dir: &Path) -> HashSet<String> {
    let mut ids = HashSet::new();
    let Ok(entries) = std::fs::read_dir(scenes_dir) else {
        return ids;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("tsx") {
            continue;
        }
        if let Some((id, _)) = read_scene_id(&path) {
            ids.insert(id);
        }
    }
    ids
}

/// A scene file's stem minus its numeric prefix, slugified: "09-panel-6-copy" gives "panel-6-copy".
fn stem_base_id(stem: &str) -> String {
    let base = match stem.split_once('-') {
        Some((prefix, rest))
            if !prefix.is_empty()
                && !rest.is_empty()
                && prefix.bytes().all(|b| b.is_ascii_digit()) =>
        {
            rest
        }
        _ => stem,
    };
    slugify(base)
}

/// One healed scene: the file, the id it shared and the id it now owns.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneIdRename {
    pub file: String,
    pub from: String,
    pub to: String,
}

/// What a heal pass did: the scenes it re-minted, and the ones it could not read or parse (left untouched).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneIdHeal {
    pub renamed: Vec<SceneIdRename>,
    pub unparsed: Vec<String>,
}

/// Heal a project's duplicate scene ids in place: first sighting keeps its id, every repeat gets a fresh one spliced into its own TSX, visiting the manifest's scenes in order and then any stray `scenes/*.tsx` by filename. Idempotent, writes only the files it changes, and never fails: a project.json it cannot read and a scene it cannot parse are both reported, not rewritten.
pub(crate) fn heal_scene_ids(project_dir: &Path) -> SceneIdHeal {
    let mut heal = SceneIdHeal::default();
    let Some(manifest) = std::fs::read_to_string(project_dir.join(MANIFEST_FILENAME))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    else {
        return heal;
    };

    let mut order: Vec<String> = Vec::new();
    if let Some(scenes) = manifest.get("scenes").and_then(Value::as_array) {
        for entry in scenes {
            let Some(file) = entry.get("file").and_then(Value::as_str) else {
                continue;
            };
            if !file.starts_with("scenes/") || file.contains("..") {
                continue;
            }
            if !order.iter().any(|f| f == file) {
                order.push(file.to_string());
            }
        }
    }
    let mut strays: Vec<String> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(project_dir.join("scenes")) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".tsx") {
                continue;
            }
            let file = format!("scenes/{name}");
            if !order.iter().any(|f| f == &file) {
                strays.push(file);
            }
        }
    }
    strays.sort();
    order.extend(strays);

    let mut taken: HashSet<String> = HashSet::new();
    let mut scanned: Vec<(String, Option<(String, String)>)> = Vec::new();
    for file in order {
        let found = read_scene_id(&project_dir.join(&file));
        match &found {
            Some((id, _)) => {
                taken.insert(id.clone());
            }
            None => log::warn!("no readable scene id in {file}, leaving it alone"),
        }
        scanned.push((file, found));
    }

    let mut seen: HashSet<String> = HashSet::new();
    for (file, found) in scanned {
        let Some((id, text)) = found else {
            heal.unparsed.push(file);
            continue;
        };
        if seen.insert(id.clone()) {
            continue;
        }
        let stem = file
            .rsplit_once('/')
            .map_or(file.as_str(), |(_, name)| name)
            .trim_end_matches(".tsx");
        let to = free_scene_id(&stem_base_id(stem), &taken);
        let Some(next) = rewrite_define_scene_id(&text, &to) else {
            continue;
        };
        if next == text {
            continue;
        }
        if let Err(e) = atomic_write_text(&project_dir.join(&file), &next) {
            log::warn!("healing {file}: {e}");
            continue;
        }
        seen.insert(to.clone());
        taken.insert(to.clone());
        heal.renamed.push(SceneIdRename { file, from: id, to });
    }
    heal
}

/// Give every scene in a project its own id, healing the collisions older duplicate/copy actions left behind (they copied the TSX verbatim); safe to call on load, it rewrites nothing when the ids are already unique.
#[tauri::command]
pub fn ensure_unique_scene_ids(
    app: AppHandle,
    state: State<'_, SettingsState>,
    slug: String,
) -> Result<SceneIdHeal, String> {
    workspace::restamping_trust(&app, &state, &slug, || {
        Ok(heal_scene_ids(&workspace::project_dir_mut(
            &app, &state, &slug,
        )?))
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneCopyResult {
    pub file: String,
    pub doc_file: String,
    pub scene_id: String,
    pub duration_ms: u64,
}

fn slugify(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if (c == ' ' || c == '-' || c == '_') && !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "scene".into()
    } else {
        trimmed
    }
}

/// Next zero-padded numeric prefix in `scenes/` (the `/new-scene` convention).
fn next_prefix(scenes_dir: &Path) -> u32 {
    let mut max = 0u32;
    if let Ok(read) = std::fs::read_dir(scenes_dir) {
        for entry in read.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if let Some(n) = name.split('-').next().and_then(|p| p.parse::<u32>().ok()) {
                max = max.max(n);
            }
        }
    }
    max + 1
}

/// Inherit the project background stamp only when the scene has no explicit background or backdrop.
fn inherit_applied_background(doc: &mut Value, stamp: Option<&Value>) {
    let Some(stamp) =
        stamp.filter(|_| doc.get("background").is_none() && doc.get("backdrop").is_none())
    else {
        return;
    };
    if let Some(background) = stamp.get("background") {
        doc["background"] = background.clone();
    }
    if let Some(backdrop) = stamp.get("backdrop") {
        doc["backdrop"] = backdrop.clone();
    }
}

fn resolved_claimed_frame_icon(doc: &Value, deck_frame: Option<&Value>) -> Option<String> {
    fn valid_frame(value: Option<&Value>) -> Option<&serde_json::Map<String, Value>> {
        value.and_then(Value::as_object).filter(|frame| {
            frame
                .get("cutout")
                .and_then(Value::as_object)
                .and_then(|cutout| cutout.get("shape"))
                .and_then(Value::as_str)
                .is_some_and(|shape| {
                    matches!(
                        shape,
                        "rect" | "rounded-rect" | "squircle" | "circle" | "capsule" | "none"
                    )
                })
        })
    }

    let deck = valid_frame(deck_frame);
    let scene = doc.get("frame").and_then(Value::as_object);
    if valid_frame(doc.get("frame")).is_none() && deck.is_none() {
        return None;
    }
    let enabled = scene
        .and_then(|frame| frame.get("enabled"))
        .and_then(Value::as_bool)
        .or_else(|| {
            deck.and_then(|frame| frame.get("enabled"))
                .and_then(Value::as_bool)
        })
        .unwrap_or(true);
    if !enabled {
        return None;
    }
    let claims_scene_text = scene
        .and_then(|frame| frame.get("claimsSceneText"))
        .and_then(Value::as_bool)
        .or_else(|| {
            deck.and_then(|frame| frame.get("claimsSceneText"))
                .and_then(Value::as_bool)
        })
        .unwrap_or(true);
    if !claims_scene_text {
        return None;
    }
    Some(
        scene
            .and_then(|frame| frame.get("icon"))
            .and_then(Value::as_str)
            .or_else(|| {
                deck.and_then(|frame| frame.get("icon"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("")
            .to_string(),
    )
}

#[cfg(test)]
mod preset_insertion_tests {
    use super::{
        atomic_write_json, collect_json_asset_refs, copy_named_scene_between, copy_scene_between,
        remint_scene_doc_ids, rewrite_define_scene_id, scan_asset_refs, CopiedSceneResult,
        SCENE_DOC_VERSION,
    };
    use serde_json::{json, Value};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Fixture {
        root: PathBuf,
        source: PathBuf,
        dest: PathBuf,
    }

    impl Fixture {
        fn new(doc: Option<&Value>, manifest: &Value) -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let root = std::env::temp_dir().join(format!(
                "kookaburra-preset-insertion-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let source = root.join("source");
            let dest = root.join("dest");
            for project in [&source, &dest] {
                std::fs::create_dir_all(project.join("scenes")).unwrap();
                std::fs::create_dir_all(project.join("assets")).unwrap();
            }
            std::fs::write(
                source.join("scenes/01-hero.tsx"),
                "export default defineScene({ id: 'hero', durationMs: 8765, Scene() { return null; } });",
            )
            .unwrap();
            atomic_write_json(
                &source.join("project.json"),
                &json!({ "version": 2, "scenes": [{
                    "file": "scenes/01-hero.tsx", "durationMs": 8765,
                    "effects": { "vignette": { "enabled": true } }
                }] }),
            )
            .unwrap();
            if let Some(doc) = doc {
                atomic_write_json(&source.join("scenes/01-hero.json"), doc).unwrap();
            }
            atomic_write_json(&dest.join("project.json"), manifest).unwrap();
            for (index, scene) in manifest["scenes"].as_array().unwrap().iter().enumerate() {
                std::fs::write(
                    dest.join(scene["file"].as_str().unwrap()),
                    format!("export default defineScene({{ id: 'hero-{index}' }});"),
                )
                .unwrap();
            }
            Self { root, source, dest }
        }

        fn insert(&self, slug: &str, position: Option<usize>) -> CopiedSceneResult {
            copy_scene_between(&self.source, &self.dest, 0, slug, "dest", position, None).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn a_named_copy_takes_the_name_for_its_sidecar_stem_and_id() {
        let fixture = Fixture::new(None, &destination());
        let copied = copy_named_scene_between(
            &fixture.source,
            &fixture.dest,
            0,
            "preset:hero",
            "dest",
            Some(1),
            None,
            Some("Feature Checks"),
        )
        .unwrap();
        assert!(copied.scene.file.ends_with("-feature-checks.tsx"));
        assert_eq!(copied.scene.scene_id, "feature-checks");
        assert_eq!(copied.index, 1);
        assert_eq!(copied.name.as_deref(), Some("Feature Checks"));
        let doc = read_json(&fixture.dest.join(&copied.scene.doc_file));
        assert_eq!(doc["name"], "Feature Checks");
        assert_eq!(doc["version"], SCENE_DOC_VERSION);
    }

    #[test]
    fn copies_bring_missing_shared_keys_and_never_overwrite() {
        let mut dest = destination();
        dest["shared"] = json!({ "palette": { "accent": "#000000" } });
        let fixture = Fixture::new(None, &dest);
        let mut source = read_json(&fixture.source.join("project.json"));
        source["shared"] = json!({
            "palette": { "accent": "#ff6a3d" },
            "timing": { "beatMs": 480 }
        });
        atomic_write_json(&fixture.source.join("project.json"), &source).unwrap();

        let copied = fixture.insert("hero", None);
        assert_eq!(copied.shared_keys, vec!["timing".to_string()]);
        let landed = read_json(&fixture.dest.join("project.json"));
        assert_eq!(landed["shared"]["palette"]["accent"], "#000000");
        assert_eq!(landed["shared"]["timing"]["beatMs"], 480);
        assert_eq!(
            fixture.insert("hero", None).shared_keys,
            Vec::<String>::new()
        );

        let bare = Fixture::new(None, &destination());
        atomic_write_json(&bare.source.join("project.json"), &source).unwrap();
        let mut keys = bare.insert("hero", None).shared_keys;
        keys.sort();
        assert_eq!(keys, vec!["palette".to_string(), "timing".to_string()]);
        let landed = read_json(&bare.dest.join("project.json"));
        assert_eq!(landed["shared"], source["shared"]);
        let json = serde_json::to_value(bare.insert("hero", None)).unwrap();
        assert_eq!(json["sharedKeys"], json!([]));
    }

    #[test]
    fn inherited_shared_asset_paths_copy_and_re_point() {
        let fixture = Fixture::new(None, &destination());
        let mut source = read_json(&fixture.source.join("project.json"));
        source["shared"] = json!({ "logo": "assets/logo.png", "badge": "assets/badge.png" });
        atomic_write_json(&fixture.source.join("project.json"), &source).unwrap();
        std::fs::write(fixture.source.join("assets/logo.png"), b"theirs").unwrap();
        std::fs::write(fixture.source.join("assets/badge.png"), b"badge").unwrap();
        std::fs::write(fixture.dest.join("assets/logo.png"), b"mine").unwrap();

        fixture.insert("hero", None);
        let landed = read_json(&fixture.dest.join("project.json"));
        assert_eq!(landed["shared"]["badge"], "assets/badge.png");
        assert_eq!(
            std::fs::read(fixture.dest.join("assets/badge.png")).unwrap(),
            b"badge"
        );
        let logo = landed["shared"]["logo"].as_str().unwrap();
        assert_ne!(logo, "assets/logo.png");
        assert_eq!(std::fs::read(fixture.dest.join(logo)).unwrap(), b"theirs");
        assert_eq!(
            std::fs::read(fixture.dest.join("assets/logo.png")).unwrap(),
            b"mine"
        );
    }

    #[test]
    fn copies_without_source_shared_leave_the_destination_alone() {
        let fixture = Fixture::new(None, &destination());
        assert!(fixture.insert("hero", None).shared_keys.is_empty());
        assert!(read_json(&fixture.dest.join("project.json"))
            .get("shared")
            .is_none());
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    fn destination() -> Value {
        json!({
            "version": 2,
            "themeId": "destination-theme",
            "render": { "exposure": 0.8 },
            "lighting": { "enabled": true },
            "camera": { "mode": "rig" },
            "persistent": { "logo": "assets/destination.png" },
            "appliedBackground": {
                "background": { "type": "image", "src": "assets/destination.png" },
                "backdrop": { "type": "floor" }
            },
            "frame": { "cutout": { "shape": "rounded-rect" }, "icon": "assets/destination.png" },
            "defaultTransition": { "type": "slide", "durationMs": 320 },
            "scenes": [
                { "file": "scenes/01-first.tsx", "durationMs": 4000, "transition": { "type": "wipe", "durationMs": 700 } },
                { "file": "scenes/02-last.tsx", "durationMs": 4000 }
            ]
        })
    }

    #[test]
    fn all_canonical_starters_copy_their_current_content_assets_duration_and_independent_ids() {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        for slug in [
            "device",
            "deviceonly",
            "comparison",
            "title",
            "titleicon",
            "appversion",
            "layeredscreenshot",
            "chart",
            "video",
            "image",
            "videowindow",
            "overlaystart",
            "overlayend",
            "overlaypanel",
            "blank",
        ] {
            let source = repository.join("presets").join(slug);
            let source_manifest = read_json(&source.join("project.json"));
            let entries = source_manifest["scenes"].as_array().unwrap();
            assert_eq!(entries.len(), 1, "{slug}");
            let file = entries[0]["file"].as_str().unwrap();
            let doc_file = file.replace(".tsx", ".json");
            let original_doc = std::fs::read(source.join(&doc_file)).unwrap();
            let source_doc: Value = serde_json::from_slice(&original_doc).unwrap();
            let tsx = std::fs::read_to_string(source.join(file)).unwrap();
            let fixture = Fixture::new(
                None,
                &json!({ "version": 2, "defaultTransition": null, "scenes": [] }),
            );
            let mut copies = Vec::new();
            for _ in 0..2 {
                let copied = copy_scene_between(
                    &source,
                    &fixture.dest,
                    0,
                    &format!("preset:{slug}"),
                    "dest",
                    None,
                    None,
                )
                .unwrap();
                assert_eq!(
                    copied.scene.duration_ms,
                    entries[0]["durationMs"].as_u64().unwrap(),
                    "{slug}"
                );
                assert_eq!(
                    std::fs::read_to_string(fixture.dest.join(&copied.scene.file)).unwrap(),
                    rewrite_define_scene_id(&tsx, &copied.scene.scene_id).unwrap(),
                    "{slug}",
                );
                let mut landed = read_json(&fixture.dest.join(&copied.scene.doc_file));
                if let Some(items) = landed
                    .get_mut("managedText")
                    .and_then(|managed| managed.get_mut("items"))
                    .and_then(Value::as_array_mut)
                {
                    if !source_doc["managedText"]["items"]
                        .as_array()
                        .is_some_and(|items| items.iter().any(|item| item["key"] == "frameIcon"))
                    {
                        items.retain(|item| item["key"] != "frameIcon");
                    }
                }
                let mut expected = source_doc.clone();
                remint_scene_doc_ids(&mut expected);
                assert_eq!(landed, expected, "{slug}");
                for asset in scan_asset_refs(&tsx)
                    .into_iter()
                    .chain(collect_json_asset_refs(&source_doc))
                {
                    assert_eq!(
                        std::fs::read(fixture.dest.join(&asset))
                            .unwrap_or_else(|error| panic!("{slug}/{asset}: {error}")),
                        std::fs::read(source.join(&asset)).unwrap(),
                        "{slug}/{asset}",
                    );
                }
                copies.push(copied);
            }
            assert_ne!(copies[0].scene.scene_id, copies[1].scene.scene_id, "{slug}");
            assert_ne!(copies[0].scene.file, copies[1].scene.file, "{slug}");
            let second_before =
                std::fs::read(fixture.dest.join(&copies[1].scene.doc_file)).unwrap();
            atomic_write_json(
                &fixture.dest.join(&copies[0].scene.doc_file),
                &json!({ "version": 1, "name": "Independent edit" }),
            )
            .unwrap();
            assert_eq!(
                std::fs::read(fixture.dest.join(&copies[1].scene.doc_file)).unwrap(),
                second_before
            );
            assert_eq!(std::fs::read(source.join(&doc_file)).unwrap(), original_doc);
            assert_eq!(std::fs::read_to_string(source.join(file)).unwrap(), tsx);
            assert_eq!(read_json(&source.join("project.json")), source_manifest);
        }
    }

    #[test]
    fn a_chart_or_video_window_with_a_cleared_stage_keeps_its_visual_choice() {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        for slug in ["chart", "videowindow"] {
            let source = repository.join("presets").join(slug);
            let mut doc = read_json(&source.join(format!("scenes/01-{slug}.json")));
            doc["backdrop"] = json!({ "type": "none" });
            let fixture = Fixture::new(Some(&doc), &destination());
            for asset in collect_json_asset_refs(&doc) {
                let target = fixture.source.join(&asset);
                std::fs::create_dir_all(target.parent().unwrap()).unwrap();
                std::fs::copy(source.join(&asset), target).unwrap();
            }
            let copied = fixture.insert("ws-preset:edited", None);
            let landed = read_json(&fixture.dest.join(copied.scene.doc_file));
            assert_eq!(landed["backdrop"], doc["backdrop"]);
            assert_eq!(landed.get("background"), doc.get("background"));
            assert_eq!(landed.get("chart"), doc.get("chart"));
            assert_eq!(landed.get("media"), doc.get("media"));
        }
    }

    #[test]
    fn only_preset_insertion_adopts_destination_context_and_preserves_authored_content() {
        let doc = json!({
            "version": 1,
            "name": "Hero",
            "duration": { "mode": "follow-media", "source": "media", "sourceMediaId": "vid1" },
            "media": [{ "id": "vid1", "kind": "video", "src": "assets/clip.mp4" }],
            "managedText": {
                "layout": "template",
                "items": [
                    { "key": "icon", "type": "icon", "icon": "rocket" },
                    { "key": "title", "type": "title", "text": "Authored title" }
                ],
                "groups": [{ "key": "heading", "itemKeys": ["title"], "align": "end" }]
            },
            "text": { "title": "Authored title" },
            "textStyle": { "titleColor": "accent" },
            "camera": { "position": [1, 2, 3] },
            "lighting": { "enabled": false },
            "futureSetting": { "keep": true }
        });
        for slug in ["preset:hero", "ws-preset:hero", "source"] {
            let manifest = destination();
            let fixture = Fixture::new(Some(&doc), &manifest);
            std::fs::write(fixture.source.join("assets/clip.mp4"), b"source clip").unwrap();
            std::fs::write(
                fixture.dest.join("assets/destination.png"),
                b"destination image",
            )
            .unwrap();
            let before = std::fs::read(fixture.source.join("scenes/01-hero.json")).unwrap();
            let copied = fixture.insert(slug, Some(1));
            let landed = read_json(&fixture.dest.join(&copied.scene.doc_file));
            let mut expected = doc.clone();
            let is_preset = slug != "source";
            if is_preset {
                expected["background"] = manifest["appliedBackground"]["background"].clone();
                expected["backdrop"] = manifest["appliedBackground"]["backdrop"].clone();
                expected["managedText"]["items"].as_array_mut().unwrap().insert(
                    0,
                    json!({ "key": "frameIcon", "type": "icon", "icon": "assets/destination.png" }),
                );
            }
            assert_eq!(landed, expected, "{slug}");
            assert_eq!(copied.scene.duration_ms, 8765);
            assert_eq!(copied.index, 1);
            assert_eq!(
                std::fs::read(fixture.dest.join("assets/clip.mp4")).unwrap(),
                b"source clip"
            );
            assert_eq!(
                std::fs::read(fixture.dest.join("assets/destination.png")).unwrap(),
                b"destination image"
            );
            assert_eq!(
                std::fs::read(fixture.source.join("scenes/01-hero.json")).unwrap(),
                before
            );
            let mut landed_manifest = read_json(&fixture.dest.join("project.json"));
            let entry = landed_manifest["scenes"].as_array_mut().unwrap().remove(1);
            assert_eq!(entry["durationMs"], 8765);
            assert_eq!(entry["effects"], json!({ "vignette": { "enabled": true } }));
            assert_eq!(
                entry.get("transition"),
                is_preset.then(|| &manifest["defaultTransition"])
            );
            assert_eq!(landed_manifest, manifest, "{slug}");
        }
    }

    #[test]
    fn preset_insertion_seeds_only_the_new_boundary_and_respects_hard_cuts() {
        for (position, default_transition, tail_transition) in [
            (
                Some(0),
                Some(json!({ "type": "slide", "durationMs": 320 })),
                None,
            ),
            (
                Some(1),
                Some(json!({ "type": "slide", "durationMs": 320 })),
                None,
            ),
            (
                None,
                Some(json!({ "type": "slide", "durationMs": 320 })),
                None,
            ),
            (Some(99), None, None),
            (Some(1), Some(Value::Null), None),
            (None, Some(Value::Null), None),
            (
                None,
                None,
                Some(json!({ "type": "wipe", "durationMs": 700 })),
            ),
            (None, None, Some(Value::Null)),
        ] {
            let mut manifest = json!({ "version": 2, "scenes": [
                { "file": "scenes/01-first.tsx", "durationMs": 4000 },
                { "file": "scenes/02-last.tsx", "durationMs": 4000 }
            ] });
            if let Some(transition) = &default_transition {
                manifest["defaultTransition"] = transition.clone();
            }
            if let Some(transition) = &tail_transition {
                manifest["scenes"][1]["transition"] = transition.clone();
            }
            let fixture = Fixture::new(None, &manifest);
            let copied = fixture.insert("preset:hero", position);
            let landed = read_json(&fixture.dest.join("project.json"));
            let at = position.unwrap_or(2).min(2);
            assert_eq!(copied.index, at);
            let default = default_transition
                .unwrap_or_else(|| json!({ "type": "crossfade", "durationMs": 600 }));
            let mut expected = manifest["scenes"].as_array().unwrap().clone();
            let mut inserted = json!({
                "file": copied.scene.file,
                "durationMs": 8765,
                "effects": { "vignette": { "enabled": true } }
            });
            if !default.is_null() {
                if at < 2 {
                    inserted["transition"] = default;
                } else if tail_transition.is_none() {
                    expected[1]["transition"] = default;
                }
            }
            expected.insert(at, inserted);
            assert_eq!(landed["scenes"], json!(expected));
            assert!(!fixture.dest.join(copied.scene.doc_file).exists());
        }
    }

    #[test]
    fn preset_insertion_keeps_explicit_background_and_backdrop_choices() {
        for choice in [
            json!({ "background": { "type": "color", "color": "#123456" } }),
            json!({ "background": null }),
            json!({ "backdrop": { "type": "none" } }),
            json!({ "backdrop": null }),
        ] {
            let mut doc = json!({ "version": 1, "name": "Authored", "text": { "title": "Keep" } });
            doc.as_object_mut()
                .unwrap()
                .extend(choice.as_object().unwrap().clone());
            let fixture = Fixture::new(Some(&doc), &destination());
            let copied = fixture.insert("ws-preset:hero", Some(1));
            assert_eq!(read_json(&fixture.dest.join(copied.scene.doc_file)), doc);
        }
    }

    #[test]
    fn preset_frame_icons_respect_existing_slots_and_scene_frame_overrides() {
        for (slot, frame, expected_icon) in [
            (
                Some(json!({ "key": "frameIcon", "type": "icon", "icon": "" })),
                None,
                None,
            ),
            (
                Some(json!({ "key": "frameIcon", "type": "icon", "icon": "star" })),
                None,
                None,
            ),
            (None, Some(json!({ "enabled": false })), None),
            (None, Some(json!({ "claimsSceneText": false })), None),
            (None, Some(json!({ "icon": "" })), Some("")),
            (None, Some(json!({ "icon": "star" })), Some("star")),
        ] {
            let mut doc = json!({ "version": 1, "managedText": { "items": [
                { "key": "title", "type": "title", "text": "Authored" }
            ] } });
            if let Some(slot) = slot {
                doc["managedText"]["items"]
                    .as_array_mut()
                    .unwrap()
                    .push(slot);
            }
            if let Some(frame) = frame {
                doc["frame"] = frame;
            }
            let mut manifest = destination();
            manifest
                .as_object_mut()
                .unwrap()
                .remove("appliedBackground");
            let fixture = Fixture::new(Some(&doc), &manifest);
            let copied = fixture.insert("preset:hero", None);
            if let Some(icon) = expected_icon {
                doc["managedText"]["items"].as_array_mut().unwrap().insert(
                    0,
                    json!({ "key": "frameIcon", "type": "icon", "icon": icon }),
                );
            }
            assert_eq!(read_json(&fixture.dest.join(copied.scene.doc_file)), doc);
        }
    }

    #[test]
    fn an_unmanaged_preset_keeps_text_ownership_when_inheriting_context() {
        for doc in [
            None,
            Some(json!({ "version": 1, "text": { "headline": "Legacy copy" } })),
        ] {
            let manifest = destination();
            let fixture = Fixture::new(doc.as_ref(), &manifest);
            let copied = fixture.insert("preset:hero", None);
            let mut expected = doc.unwrap_or_else(|| json!({ "version": 1 }));
            expected["background"] = manifest["appliedBackground"]["background"].clone();
            expected["backdrop"] = manifest["appliedBackground"]["backdrop"].clone();
            assert_eq!(
                read_json(&fixture.dest.join(copied.scene.doc_file)),
                expected
            );
        }
    }
}

#[cfg(test)]
mod transition_default_tests {
    use super::{
        apply_transition_to_manifest, project_default_transition, seed_inserted_scene_transitions,
        transition_is_valid,
    };
    use serde_json::{json, Value};

    #[test]
    fn transition_defaults_require_a_string_type() {
        assert!(transition_is_valid(&json!({ "type": "crossfade" })));
        assert!(!transition_is_valid(&json!({ "type": 2 })));
        assert!(!transition_is_valid(&json!(null)));
    }

    #[test]
    fn a_missing_default_keeps_crossfade_while_null_means_cut() {
        assert_eq!(
            project_default_transition(&json!({})),
            Some(json!({ "type": "crossfade", "durationMs": 600 }))
        );
        assert_eq!(
            project_default_transition(&json!({ "defaultTransition": null })),
            None
        );
    }

    #[test]
    fn apply_all_updates_every_boundary_and_the_object_default() {
        let mut manifest = json!({
            "version": 2,
            "scenes": [
                { "file": "scenes/a.tsx", "transition": { "type": "wipe" } },
                { "file": "scenes/b.tsx" },
                { "file": "scenes/c.tsx", "transition": { "type": "unused" } }
            ]
        });
        let spec = json!({ "type": "dip", "durationMs": 400 });
        apply_transition_to_manifest(&mut manifest, Some(&spec)).unwrap();
        assert_eq!(manifest["scenes"][0]["transition"], spec);
        assert_eq!(manifest["scenes"][1]["transition"], spec);
        assert_eq!(
            manifest["scenes"][2]["transition"],
            json!({ "type": "unused" })
        );
        assert_eq!(manifest["defaultTransition"], spec);
    }

    #[test]
    fn apply_all_hard_cut_removes_boundaries_and_saves_null() {
        let mut manifest = json!({
            "version": 2,
            "scenes": [
                { "file": "scenes/a.tsx", "transition": { "type": "wipe" } },
                { "file": "scenes/b.tsx", "transition": { "type": "dip" } },
                { "file": "scenes/c.tsx" }
            ]
        });
        apply_transition_to_manifest(&mut manifest, None).unwrap();
        assert!(manifest["scenes"][0].get("transition").is_none());
        assert!(manifest["scenes"][1].get("transition").is_none());
        assert_eq!(manifest["defaultTransition"], Value::Null);
    }

    #[test]
    fn inserting_between_scenes_preserves_a_local_cut_and_defaults_the_new_boundary() {
        let mut scenes = vec![
            json!({ "file": "scenes/a.tsx" }),
            json!({ "file": "scenes/new.tsx" }),
            json!({ "file": "scenes/b.tsx" }),
        ];
        let spec = json!({ "type": "dip", "durationMs": 400 });
        seed_inserted_scene_transitions(&mut scenes, 1, Some(&spec));
        assert!(scenes[0].get("transition").is_none());
        assert_eq!(scenes[1]["transition"], spec);
    }

    #[test]
    fn appending_seeds_the_previously_terminal_boundary() {
        let mut scenes = vec![
            json!({ "file": "scenes/a.tsx" }),
            json!({ "file": "scenes/new.tsx" }),
        ];
        let spec = json!({ "type": "crossfade", "durationMs": 600 });
        seed_inserted_scene_transitions(&mut scenes, 1, Some(&spec));
        assert_eq!(scenes[0]["transition"], spec);
        assert!(scenes[1].get("transition").is_none());
    }
}

#[cfg(test)]
mod applied_background_tests {
    use super::inherit_applied_background;
    use serde_json::json;

    fn stamp() -> serde_json::Value {
        json!({
            "background": { "type": "color", "color": "#101820" },
            "backdrop": { "type": "floor", "color": "#101820" },
        })
    }

    #[test]
    fn a_background_less_scene_takes_both_blocks() {
        let mut doc = json!({ "version": 1 });
        inherit_applied_background(&mut doc, Some(&stamp()));
        assert_eq!(doc["background"]["color"], json!("#101820"));
        assert_eq!(doc["backdrop"]["type"], json!("floor"));
    }

    #[test]
    fn a_kind_that_staged_its_own_background_keeps_it_and_takes_nothing() {
        let mut doc = json!({ "background": { "type": "video", "src": "assets/a.mp4" } });
        inherit_applied_background(&mut doc, Some(&stamp()));
        assert_eq!(doc["background"]["type"], json!("video"));
        assert!(doc.get("backdrop").is_none());
    }

    #[test]
    fn an_explicit_backdrop_keeps_the_entire_scene_background_choice() {
        let mut doc = json!({ "backdrop": { "type": "none" } });
        inherit_applied_background(&mut doc, Some(&stamp()));
        assert!(doc.get("background").is_none());
        assert_eq!(doc["backdrop"]["type"], json!("none"));
    }

    #[test]
    fn no_stamp_leaves_the_doc_alone() {
        let mut doc = json!({ "version": 1 });
        inherit_applied_background(&mut doc, None);
        assert_eq!(doc, json!({ "version": 1 }));
    }

    #[test]
    fn a_backdrop_only_stamp_writes_only_the_backdrop() {
        let mut doc = json!({ "version": 1 });
        inherit_applied_background(&mut doc, Some(&json!({ "backdrop": { "type": "none" } })));
        assert!(doc.get("background").is_none());
        assert_eq!(doc["backdrop"]["type"], json!("none"));
    }
}

#[cfg(test)]
mod asset_scan_tests {
    use super::{collect_json_asset_refs, copy_scene_assets, scan_asset_refs};
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicU32, Ordering};

    fn temp_dir(label: &str) -> std::path::PathBuf {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "kookaburra-scene-assets-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn keeps_valid_tsx_scanning_unchanged() {
        let tsx = r#"const clip = "assets/feature.mp4"; useTexture(`assets/logo dark.png`)"#;
        assert_eq!(
            scan_asset_refs(tsx),
            vec!["assets/feature.mp4", "assets/logo dark.png"]
        );
    }

    #[test]
    fn skips_traversal_dedupes_and_longer_segments() {
        let text = r#""assets/a.png" and again "assets/a.png"; "my-assets/no.png"; "assets/../x""#;
        assert_eq!(scan_asset_refs(text), vec!["assets/a.png"]);
    }

    #[test]
    fn sidecar_walk_keeps_exact_first_class_image_paths() {
        let doc = json!({
            "images": [
                { "id": "img1", "src": "assets/Kākāpō @2 (final).png" },
                { "id": "img2", "src": "assets/Kākāpō @2 (final).png" },
                { "id": "img3", "src": "assets/nested/画面 @home.webp" },
            ],
            "unsafe": [
                "assets/../outside.png",
                "assets/./same.png",
                "assets//empty.png",
                "prefix assets/not-a-path.png",
            ],
        });
        assert_eq!(
            collect_json_asset_refs(&doc),
            vec![
                "assets/Kākāpō @2 (final).png",
                "assets/nested/画面 @home.webp"
            ]
        );
    }

    #[test]
    fn sidecar_walk_includes_managed_project_image_icons() {
        let doc = json!({
            "managedText": {
                "items": [
                    { "key": "emoji", "type": "icon", "icon": "🪄" },
                    { "key": "mark", "type": "icon", "icon": "assets/managed-mark.png" },
                ],
            },
        });

        assert_eq!(
            collect_json_asset_refs(&doc),
            vec!["assets/managed-mark.png"]
        );
    }

    #[test]
    fn a_sidecar_image_collision_copies_and_rewrites_the_exact_path() {
        let root = temp_dir("collision");
        let project = root.join("source");
        let dest = root.join("destination");
        std::fs::create_dir_all(project.join("assets")).unwrap();
        std::fs::create_dir_all(dest.join("assets")).unwrap();
        let name = "Kākāpō @2 (final).png";
        std::fs::write(project.join("assets").join(name), b"source bytes").unwrap();
        std::fs::write(dest.join("assets").join(name), b"destination bytes").unwrap();
        let mut tsx = "export default defineScene({ id: 'image' })".to_string();
        let mut doc = Some(json!({
            "version": 1,
            "images": [{ "id": "img1", "src": format!("assets/{name}") }],
            "note": format!("Preview assets/{name} here"),
        }));

        copy_scene_assets(
            &project,
            &dest,
            &mut tsx,
            &mut doc,
            &mut Value::Null,
            &mut Value::Null,
            None,
        )
        .unwrap();

        let rewritten = "assets/Kākāpō @2 (final)-2.png";
        assert_eq!(doc.as_ref().unwrap()["images"][0]["src"], json!(rewritten));
        assert_eq!(
            doc.as_ref().unwrap()["note"],
            json!(format!("Preview assets/{name} here"))
        );
        assert_eq!(
            std::fs::read(dest.join("assets/Kākāpō @2 (final)-2.png")).unwrap(),
            b"source bytes"
        );
        assert_eq!(
            std::fs::read(dest.join("assets").join(name)).unwrap(),
            b"destination bytes"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_collision_does_not_rewrite_an_embedded_tsx_substring() {
        let root = temp_dir("tsx-boundary");
        let project = root.join("source");
        let dest = root.join("destination");
        std::fs::create_dir_all(project.join("assets")).unwrap();
        std::fs::create_dir_all(dest.join("assets")).unwrap();
        std::fs::write(project.join("assets/foo.png"), b"source bytes").unwrap();
        std::fs::write(dest.join("assets/foo.png"), b"destination bytes").unwrap();
        let mut tsx =
            r#"const image = "assets/foo.png"; const unrelated = "my-assets/foo.png";"#.to_string();
        let mut doc = None;

        copy_scene_assets(
            &project,
            &dest,
            &mut tsx,
            &mut doc,
            &mut Value::Null,
            &mut Value::Null,
            None,
        )
        .unwrap();

        assert_eq!(
            tsx,
            r#"const image = "assets/foo-2.png"; const unrelated = "my-assets/foo.png";"#
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod remint_tests {
    use super::remint_scene_doc_ids;
    use serde_json::{json, Value};

    /// One scene carrying every id-bearing block, ids deliberately out of order and gappy so a renumber is visible.
    fn scene() -> Value {
        json!({
            "version": 1,
            "name": "Spike",
            "duration": { "mode": "follow-media", "sourceDeviceId": "d7" },
            "text": { "title": "Hi", "ls-i9": "Label", "ls-i4": "Other" },
            "textStyle": { "titleSize": 1.2, "ls-i9Color": "#ffffff", "ls-i4OffsetY": 0.1 },
            "managedText": {
                "items": [
                    { "key": "mark", "type": "icon", "icon": "assets/managed-mark.png" },
                ],
            },
            "devices": [
                { "id": "d7", "model": "iphone-17-pro", "media": { "src": "assets/a.mp4", "kind": "video" } },
                { "id": "d3", "model": "iphone-17-pro" },
            ],
            "images": [
                { "id": "hero-7", "src": "assets/hero.png", "host": "stage" },
                { "id": "logo-2", "src": "assets/logo-mark.webp", "host": "overlay" },
            ],
            "deviceLayout": {
                "preset": "row",
                "devices": { "d3": { "scale": 1.2 }, "d7": { "scale": 0.9 } },
            },
            "objects": [
                { "id": "o5", "objectId": "lantern" },
                { "id": "o2", "objectId": "plant" },
            ],
            "camera": {
                "keys": [{ "id": "k4", "tMs": 0 }, { "id": "k9", "tMs": 800 }],
                "segments": [{ "from": "k4", "to": "k9", "ease": "linear" }],
            },
            "cameraMode": "rig",
            "cameraRig": {
                "keys": [
                    { "id": "r2", "tMs": 0, "pose": { "aim": { "mode": "object", "id": "d3", "at": [0, 0, 0] } } },
                    { "id": "r5", "tMs": 500, "pose": { "aim": { "mode": "object", "id": "o5", "at": [0, 0, 0] } } },
                    { "id": "r8", "tMs": 900, "pose": { "aim": { "mode": "object", "id": "videoWindow", "at": [0, 0, 0] } } },
                ],
                "segments": [
                    { "from": "r2", "to": "r5", "ease": "linear" },
                    { "from": "r5", "to": "r8", "ease": "linear" },
                ],
            },
            "frame": {
                "decorations": [
                    { "id": "logo", "src": "assets/logo.png", "position": [0, 0], "size": 0.1 },
                    { "id": "text-2", "text": "Beta", "position": [0.2, 0], "size": 0.05 },
                ],
            },
            "layeredScreenshot": {
                "layers": [
                    { "id": "l4", "visible": true, "z": 0, "items": [
                        { "id": "i9", "kind": "text", "attach": null },
                        { "id": "i4", "kind": "screen", "src": "assets/screen.png", "media": "image", "attach": { "to": "i9", "side": "right" } },
                    ] },
                    { "id": "l2", "visible": true, "z": 1, "items": [
                        { "id": "i7", "kind": "screen", "src": "assets/screen.png", "media": "image", "attach": null },
                    ] },
                ],
                "pose": { "spread": 0, "azimuthDeg": 0, "elevationDeg": 0, "zoom": 1, "pan": [0, 0] },
                "animation": {
                    "keys": [{ "id": "a1", "tMs": 0 }, { "id": "a2", "tMs": 600 }],
                    "segments": [{ "from": "a1", "to": "a2", "ease": "linear" }],
                },
            },
            "compare": {
                "b": {
                    "media": { "d3": { "src": "assets/b.png", "kind": "image" } },
                    "deviceAppearance": {
                        "d7": { "colour": "silver", "shadow": "long" },
                        "d3": { "colour": "graphite", "shadow": "soft" },
                        "missing": { "colour": "white" },
                    },
                },
                "track": {
                    "keys": [
                        { "id": "c1", "tMs": 0, "pose": { "value": 0 } },
                        { "id": "c2", "tMs": 900, "pose": { "value": 1 } },
                    ],
                    "segments": [{ "from": "c1", "to": "c2", "ease": "linear" }],
                },
            },
            "chart": {
                "type": "column",
                "palette": "ocean",
                "data": {
                    "categories": ["A"],
                    "series": [{ "id": "s4", "values": [1] }, { "id": "s2", "values": [2] }],
                },
                "track": {
                    "keys": [{ "id": "t1", "tMs": 0, "pose": { "values": [[1], [2]] } }],
                    "segments": [],
                },
            },
            "lighting": {
                "lights": [{ "id": "rim-left", "intensity": 2, "placement": {} }],
                "fixtures": [{ "id": "tubes", "form": "tube", "size": [1, 0.1], "emissive": 2, "lightIntensity": 1, "placement": {} }],
                "keys": [
                    { "id": "lk1", "tMs": 0, "pose": { "lights": { "rim-left": { "intensity": 1 } }, "fixtures": { "tubes": { "emissive": 1 } } } },
                    { "id": "lk2", "tMs": 700, "pose": { "lights": { "rim-left": { "intensity": 3 } } } },
                ],
                "segments": [{ "from": "lk1", "to": "lk2", "ease": "linear" }],
            },
        })
    }

    fn minted(doc: &Value) -> Value {
        let mut doc = doc.clone();
        remint_scene_doc_ids(&mut doc);
        doc
    }

    /// The `id` of every entry in an array, in document order.
    fn ids(array: &Value) -> Vec<String> {
        array
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap().to_string())
            .collect()
    }

    /// Every `assets/…` string anywhere in the document, sorted.
    fn asset_paths(value: &Value) -> Vec<String> {
        let mut found = Vec::new();
        fn walk(value: &Value, found: &mut Vec<String>) {
            match value {
                Value::String(s) if s.starts_with("assets/") => found.push(s.clone()),
                Value::Array(list) => list.iter().for_each(|v| walk(v, found)),
                Value::Object(map) => map.values().for_each(|v| walk(v, found)),
                _ => {}
            }
        }
        walk(value, &mut found);
        found.sort();
        found
    }

    #[test]
    fn every_namespace_renumbers_from_one_in_document_order() {
        let doc = minted(&scene());
        assert_eq!(ids(&doc["devices"]), ["d1", "d2"]);
        assert_eq!(ids(&doc["images"]), ["img1", "img2"]);
        assert_eq!(ids(&doc["objects"]), ["o1", "o2"]);
        assert_eq!(ids(&doc["camera"]["keys"]), ["k1", "k2"]);
        assert_eq!(ids(&doc["cameraRig"]["keys"]), ["k1", "k2", "k3"]);
        assert_eq!(ids(&doc["chart"]["data"]["series"]), ["s1", "s2"]);
        assert_eq!(ids(&doc["chart"]["track"]["keys"]), ["k1"]);
        assert_eq!(ids(&doc["compare"]["track"]["keys"]), ["k1", "k2"]);
        assert_eq!(ids(&doc["frame"]["decorations"]), ["dec1", "dec2"]);
        assert_eq!(ids(&doc["layeredScreenshot"]["layers"]), ["l1", "l2"]);
        assert_eq!(
            ids(&doc["layeredScreenshot"]["animation"]["keys"]),
            ["k1", "k2"]
        );
        assert_eq!(ids(&doc["lighting"]["keys"]), ["k1", "k2"]);
        // Items number across every layer, since one scene shares the item space.
        assert_eq!(
            ids(&doc["layeredScreenshot"]["layers"][0]["items"]),
            ["i1", "i2"]
        );
        assert_eq!(ids(&doc["layeredScreenshot"]["layers"][1]["items"]), ["i3"]);
    }

    #[test]
    fn cross_references_follow_their_targets() {
        let doc = minted(&scene());
        assert_eq!(doc["duration"]["sourceDeviceId"], json!("d1"));
        assert_eq!(doc["deviceLayout"]["devices"]["d1"]["scale"], json!(0.9));
        assert_eq!(doc["deviceLayout"]["devices"]["d2"]["scale"], json!(1.2));
        assert_eq!(
            doc["compare"]["b"]["media"]["d2"]["src"],
            json!("assets/b.png")
        );
        assert_eq!(
            doc["compare"]["b"]["deviceAppearance"]["d1"]["colour"],
            json!("silver")
        );
        assert_eq!(
            doc["compare"]["b"]["deviceAppearance"]["d2"]["shadow"],
            json!("soft")
        );
        assert_eq!(
            doc["compare"]["b"]["deviceAppearance"]["missing"]["colour"],
            json!("white")
        );
        assert_eq!(
            doc["cameraRig"]["keys"][0]["pose"]["aim"]["id"],
            json!("d2")
        );
        assert_eq!(
            doc["layeredScreenshot"]["layers"][0]["items"][1]["attach"]["to"],
            json!("i1")
        );
        assert_eq!(doc["text"]["ls-i1"], json!("Label"));
        assert_eq!(doc["text"]["ls-i2"], json!("Other"));
        assert_eq!(doc["textStyle"]["ls-i1Color"], json!("#ffffff"));
        assert_eq!(doc["textStyle"]["ls-i2OffsetY"], json!(0.1));
        assert_eq!(doc["textStyle"]["titleSize"], json!(1.2));
        for (track, count) in [
            (&doc["camera"], 1),
            (&doc["cameraRig"], 2),
            (&doc["compare"]["track"], 1),
            (&doc["layeredScreenshot"]["animation"], 1),
            (&doc["lighting"], 1),
        ] {
            let segments = track["segments"].as_array().unwrap();
            assert_eq!(segments.len(), count);
            let keys = ids(&track["keys"]);
            for segment in segments {
                assert!(keys.iter().any(|k| k == segment["from"].as_str().unwrap()));
                assert!(keys.iter().any(|k| k == segment["to"].as_str().unwrap()));
            }
        }
        assert_eq!(doc["cameraRig"]["segments"][0]["from"], json!("k1"));
        assert_eq!(doc["cameraRig"]["segments"][1]["to"], json!("k3"));
    }

    #[test]
    fn asset_paths_and_library_ids_never_move() {
        let source = scene();
        let doc = minted(&source);
        assert_eq!(asset_paths(&doc), asset_paths(&source));
        assert_eq!(doc["images"][0]["src"], json!("assets/hero.png"));
        assert_eq!(doc["images"][1]["src"], json!("assets/logo-mark.webp"));
        assert_eq!(
            doc["managedText"]["items"][0]["icon"],
            json!("assets/managed-mark.png")
        );
        assert_eq!(doc["objects"][0]["objectId"], json!("lantern"));
        assert_eq!(doc["objects"][1]["objectId"], json!("plant"));
        assert_eq!(doc["chart"]["palette"], json!("ocean"));
        // Only devices are bindable, so the sentinel and the unresolvable object id both stay verbatim.
        assert_eq!(
            doc["cameraRig"]["keys"][1]["pose"]["aim"]["id"],
            json!("o5")
        );
        assert_eq!(
            doc["cameraRig"]["keys"][2]["pose"]["aim"]["id"],
            json!("videoWindow")
        );
    }

    #[test]
    fn lighting_light_and_fixture_ids_stay_put() {
        let doc = minted(&scene());
        assert_eq!(doc["lighting"]["lights"][0]["id"], json!("rim-left"));
        assert_eq!(doc["lighting"]["fixtures"][0]["id"], json!("tubes"));
        assert_eq!(
            doc["lighting"]["keys"][0]["pose"]["lights"]["rim-left"]["intensity"],
            json!(1)
        );
        assert_eq!(
            doc["lighting"]["keys"][0]["pose"]["fixtures"]["tubes"]["emissive"],
            json!(1)
        );
    }

    #[test]
    fn a_swapped_pair_keeps_each_record_with_its_own_device() {
        let mut doc = json!({
            "version": 1,
            "devices": [{ "id": "d2", "model": "a" }, { "id": "d1", "model": "b" }],
            "deviceLayout": { "preset": "row", "devices": { "d1": { "scale": 1.0 }, "d2": { "scale": 2.0 } } },
            "compare": { "b": { "deviceAppearance": { "d1": { "colour": "silver" }, "d2": { "colour": "black" } } } },
        });
        remint_scene_doc_ids(&mut doc);
        assert_eq!(ids(&doc["devices"]), ["d1", "d2"]);
        assert_eq!(doc["devices"][0]["model"], json!("a"));
        assert_eq!(doc["deviceLayout"]["devices"]["d1"]["scale"], json!(2.0));
        assert_eq!(doc["deviceLayout"]["devices"]["d2"]["scale"], json!(1.0));
        assert_eq!(
            doc["compare"]["b"]["deviceAppearance"]["d1"]["colour"],
            json!("black")
        );
        assert_eq!(
            doc["compare"]["b"]["deviceAppearance"]["d2"]["colour"],
            json!("silver")
        );
    }

    #[test]
    fn device_keyframes_and_both_screens_follow_their_renumbered_device() {
        let mut doc = json!({
            "version": 1,
            "devices": [{ "id": "d7", "model": "iphone-duo" }, { "id": "d3", "model": "a" }],
            "compare": { "b": {
                "media": { "d7": { "src": "assets/in.mp4", "kind": "video" } },
                "coverMedia": { "d7": { "src": "assets/out.mp4", "kind": "video" } },
            } },
            "deviceTrack": {
                "keys": [
                    { "id": "k9", "tMs": 0, "pose": { "d7": { "foldDeg": 0 }, "d3": { "scale": 2.0 } } },
                    { "id": "k4", "tMs": 900, "pose": { "d7": { "foldDeg": 180 } } },
                ],
                "segments": [{ "from": "k9", "to": "k4", "ease": "outCubic" }],
            },
        });
        remint_scene_doc_ids(&mut doc);
        assert_eq!(ids(&doc["devices"]), ["d1", "d2"]);
        assert_eq!(
            doc["compare"]["b"]["media"]["d1"]["src"],
            json!("assets/in.mp4")
        );
        assert_eq!(
            doc["compare"]["b"]["coverMedia"]["d1"]["src"],
            json!("assets/out.mp4")
        );
        let keys = &doc["deviceTrack"]["keys"];
        assert_eq!(ids(keys), ["k1", "k2"]);
        assert_eq!(keys[0]["pose"]["d1"]["foldDeg"], json!(0));
        assert_eq!(keys[0]["pose"]["d2"]["scale"], json!(2.0));
        assert_eq!(keys[1]["pose"]["d1"]["foldDeg"], json!(180));
        assert_eq!(doc["deviceTrack"]["segments"][0]["from"], json!("k1"));
        assert_eq!(doc["deviceTrack"]["segments"][0]["to"], json!("k2"));
    }

    #[test]
    fn screen_taps_follow_their_renumbered_device() {
        let mut doc = json!({
            "version": 1,
            "devices": [{ "id": "d7", "model": "android" }, { "id": "d3", "model": "android" }],
            "taps": [
                { "at": 400, "screenUv": [0.5, 0.6], "device": "d3" },
                { "at": 900, "position": [0, 0, 0] },
                { "at": 1200, "screenUv": [0.2, 0.3], "device": "d7" },
                { "at": 1500, "screenUv": [0.2, 0.3], "device": "gone" },
            ],
        });
        remint_scene_doc_ids(&mut doc);
        assert_eq!(ids(&doc["devices"]), ["d1", "d2"]);
        assert_eq!(doc["taps"][0]["device"], json!("d2"));
        assert_eq!(doc["taps"][1], json!({ "at": 900, "position": [0, 0, 0] }));
        assert_eq!(doc["taps"][2]["device"], json!("d1"));
        assert_eq!(doc["taps"][3]["device"], json!("gone"));
    }

    #[test]
    fn malformed_comparison_device_appearance_is_left_untouched() {
        let source = json!({
            "version": 1,
            "devices": [{ "id": "d7", "model": "a" }],
            "compare": { "b": { "deviceAppearance": ["d7", null] } },
        });
        let doc = minted(&source);
        assert_eq!(doc["devices"][0]["id"], json!("d1"));
        assert_eq!(
            doc["compare"]["b"]["deviceAppearance"],
            source["compare"]["b"]["deviceAppearance"]
        );
    }

    #[test]
    fn a_second_pass_changes_nothing() {
        let once = minted(&scene());
        assert_eq!(minted(&once), once);
    }

    #[test]
    fn a_document_with_no_ids_is_untouched() {
        let source = json!({
            "version": 1,
            "name": "Title",
            "text": { "title": "Hi" },
            "background": { "type": "video", "src": "assets/loop.mp4" },
        });
        assert_eq!(minted(&source), source);
    }
}

#[cfg(test)]
mod scene_id_tests {
    use super::{find_define_scene_id, free_scene_id, rewrite_define_scene_id};
    use std::collections::HashSet;

    fn id_of(src: &str) -> Option<String> {
        find_define_scene_id(src).map(|(start, end)| src[start..end].to_string())
    }

    #[test]
    fn reads_every_quote_style() {
        assert_eq!(
            id_of(r#"defineScene({ id: "hero", durationMs: 4000 })"#).as_deref(),
            Some("hero")
        );
        assert_eq!(
            id_of("defineScene({ id: 'hero', durationMs: 4000 })").as_deref(),
            Some("hero")
        );
        assert_eq!(
            id_of("defineScene({ id: `hero`, durationMs: 4000 })").as_deref(),
            Some("hero")
        );
        assert_eq!(
            id_of(r#"defineScene({id:"hero"})"#).as_deref(),
            Some("hero")
        );
    }

    #[test]
    fn only_the_call_s_own_key_position_matches() {
        let src = r#"
const devices = [{ id: "d1" }];
export default defineScene({
  id: "panel-6",
  Scene() {
    return <>{devices.map((d) => <Device key={d.id} id={d.id} />)}</>;
  },
});
"#;
        assert_eq!(id_of(src).as_deref(), Some("panel-6"));
    }

    #[test]
    fn a_member_expression_id_is_never_a_key() {
        let src =
            r#"defineScene({ durationMs: 4000, Scene() { return <A key={d.id} x={d.id} />; } })"#;
        assert_eq!(id_of(src), None);
    }

    #[test]
    fn a_doc_comment_mention_skips_to_the_real_call() {
        let src = r#"
/** Every scene is one defineScene call, see the authoring skill. */
export default defineScene({ id: "hero" });
"#;
        assert_eq!(id_of(src).as_deref(), Some("hero"));
    }

    #[test]
    fn an_import_line_alone_has_no_id() {
        let src = "import { defineScene } from \"@kookaburra/toolkit\";\n";
        assert_eq!(id_of(src), None);
    }

    #[test]
    fn a_const_id_is_not_a_literal() {
        assert_eq!(id_of("defineScene({ id: SCENE_ID, durationMs: 10 })"), None);
    }

    #[test]
    fn an_interpolated_template_is_refused() {
        assert_eq!(id_of("defineScene({ id: `hero-${n}` })"), None);
    }

    #[test]
    fn the_splice_keeps_every_other_byte() {
        let src = "import { defineScene } from \"@kookaburra/toolkit\";\n\nexport default defineScene({\n  id: \"old-id\",\n  durationMs: 4000,\n});\n";
        assert_eq!(
            rewrite_define_scene_id(src, "new-id-2").as_deref(),
            Some("import { defineScene } from \"@kookaburra/toolkit\";\n\nexport default defineScene({\n  id: \"new-id-2\",\n  durationMs: 4000,\n});\n")
        );
    }

    #[test]
    fn rewriting_to_the_same_id_still_returns_some() {
        let src = r#"defineScene({ id: "hero" })"#;
        assert_eq!(rewrite_define_scene_id(src, "hero").as_deref(), Some(src));
    }

    #[test]
    fn free_ids_count_up_from_the_base() {
        let mut taken = HashSet::new();
        assert_eq!(free_scene_id("panel", &taken), "panel");
        taken.insert("panel".to_string());
        assert_eq!(free_scene_id("panel", &taken), "panel-2");
        taken.insert("panel-2".to_string());
        assert_eq!(free_scene_id("panel", &taken), "panel-3");
    }
}

#[cfg(test)]
mod scene_id_heal_tests {
    use super::{find_define_scene_id, heal_scene_ids, SceneIdHeal, MANIFEST_FILENAME};
    use serde_json::{json, Value};
    use std::path::{Path, PathBuf};

    // A unique scratch dir under the OS temp root (avoids a tempfile dev-dependency).
    fn scratch_dir() -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "kc-scene-id-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("scenes")).unwrap();
        dir
    }

    fn scene_tsx(id: &str) -> String {
        format!(
            "import {{ defineScene, SceneStage }} from \"@kookaburra/toolkit\";\n\nexport default defineScene({{\n  id: \"{id}\",\n  durationMs: 4000,\n  Scene() {{\n    return <SceneStage />;\n  }},\n}});\n"
        )
    }

    fn write_scene(project: &Path, stem: &str, id: &str) {
        std::fs::write(
            project.join("scenes").join(format!("{stem}.tsx")),
            scene_tsx(id),
        )
        .unwrap();
        std::fs::write(
            project.join("scenes").join(format!("{stem}.json")),
            format!("{{\n  \"version\": 1,\n  \"name\": \"{stem}\"\n}}\n"),
        )
        .unwrap();
    }

    fn write_manifest(project: &Path, stems: &[&str]) {
        let scenes: Vec<Value> = stems
            .iter()
            .map(|stem| json!({ "file": format!("scenes/{stem}.tsx"), "durationMs": 4000 }))
            .collect();
        let manifest = json!({ "version": 2, "name": "Spike", "scenes": scenes });
        std::fs::write(
            project.join(MANIFEST_FILENAME),
            serde_json::to_string_pretty(&manifest).unwrap() + "\n",
        )
        .unwrap();
    }

    fn id_on_disk(project: &Path, stem: &str) -> Option<String> {
        let text =
            std::fs::read_to_string(project.join("scenes").join(format!("{stem}.tsx"))).ok()?;
        find_define_scene_id(&text).map(|(start, end)| text[start..end].to_string())
    }

    fn renames(heal: &SceneIdHeal) -> Vec<(String, String, String)> {
        heal.renamed
            .iter()
            .map(|r| (r.file.clone(), r.from.clone(), r.to.clone()))
            .collect()
    }

    fn stamps(project: &Path, stems: &[&str]) -> Vec<(std::time::SystemTime, u64)> {
        stems
            .iter()
            .map(|stem| {
                let meta =
                    std::fs::metadata(project.join("scenes").join(format!("{stem}.tsx"))).unwrap();
                (meta.modified().unwrap(), meta.len())
            })
            .collect()
    }

    // The duplicate spike: two title scenes and four panel scenes minted from the same two ids, registered out of lexical order.
    const SPIKE_ORDER: [&str; 6] = [
        "08-panel-6",
        "04-title-2",
        "09-panel-6-copy",
        "11-panel-6-copy-3",
        "07-title-2-copy",
        "10-panel-6-copy-2",
    ];

    fn write_spike(project: &Path, creation_order: &[&str]) {
        for stem in creation_order {
            let id = if stem.contains("title") {
                "starter-title-2"
            } else {
                "panel-6"
            };
            write_scene(project, stem, id);
        }
        write_manifest(project, &SPIKE_ORDER);
    }

    #[test]
    fn the_duplicate_spike_heals_first_wins() {
        let project = scratch_dir();
        write_spike(&project, &SPIKE_ORDER);

        let heal = heal_scene_ids(&project);
        assert!(heal.unparsed.is_empty());
        assert_eq!(
            renames(&heal),
            vec![
                (
                    "scenes/09-panel-6-copy.tsx".into(),
                    "panel-6".into(),
                    "panel-6-copy".into()
                ),
                (
                    "scenes/11-panel-6-copy-3.tsx".into(),
                    "panel-6".into(),
                    "panel-6-copy-3".into()
                ),
                (
                    "scenes/07-title-2-copy.tsx".into(),
                    "starter-title-2".into(),
                    "title-2-copy".into()
                ),
                (
                    "scenes/10-panel-6-copy-2.tsx".into(),
                    "panel-6".into(),
                    "panel-6-copy-2".into()
                ),
            ]
        );
        assert_eq!(
            id_on_disk(&project, "08-panel-6").as_deref(),
            Some("panel-6")
        );
        assert_eq!(
            id_on_disk(&project, "04-title-2").as_deref(),
            Some("starter-title-2")
        );
        assert_eq!(
            id_on_disk(&project, "09-panel-6-copy").as_deref(),
            Some("panel-6-copy")
        );
        assert_eq!(
            id_on_disk(&project, "07-title-2-copy").as_deref(),
            Some("title-2-copy")
        );

        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn the_heal_is_machine_independent() {
        let a = scratch_dir();
        write_spike(&a, &SPIKE_ORDER);
        let b = scratch_dir();
        let mut reversed = SPIKE_ORDER;
        reversed.reverse();
        write_spike(&b, &reversed);

        assert_eq!(renames(&heal_scene_ids(&a)), renames(&heal_scene_ids(&b)));

        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn a_second_pass_rewrites_nothing() {
        let project = scratch_dir();
        write_spike(&project, &SPIKE_ORDER);
        assert_eq!(heal_scene_ids(&project).renamed.len(), 4);

        let before = stamps(&project, &SPIKE_ORDER);
        let heal = heal_scene_ids(&project);
        assert!(heal.renamed.is_empty());
        assert_eq!(stamps(&project, &SPIKE_ORDER), before);

        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn a_duplicate_free_project_is_never_written() {
        let project = scratch_dir();
        write_scene(&project, "01-hero", "hero");
        write_scene(&project, "02-panel", "panel");
        write_manifest(&project, &["01-hero", "02-panel"]);

        let before = stamps(&project, &["01-hero", "02-panel"]);
        let heal = heal_scene_ids(&project);
        assert!(heal.renamed.is_empty() && heal.unparsed.is_empty());
        assert_eq!(stamps(&project, &["01-hero", "02-panel"]), before);

        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn an_unparseable_scene_is_reported_not_rewritten() {
        let project = scratch_dir();
        write_scene(&project, "01-hero", "hero");
        write_scene(&project, "02-hero-copy", "hero");
        let odd = "export default defineScene({ id: SCENE_ID, durationMs: 4000 });\n";
        std::fs::write(project.join("scenes").join("03-odd.tsx"), odd).unwrap();
        write_manifest(&project, &["01-hero", "02-hero-copy", "03-odd"]);

        let heal = heal_scene_ids(&project);
        assert_eq!(heal.unparsed, vec!["scenes/03-odd.tsx".to_string()]);
        assert_eq!(heal.renamed.len(), 1);
        assert_eq!(
            id_on_disk(&project, "02-hero-copy").as_deref(),
            Some("hero-copy")
        );
        assert_eq!(
            std::fs::read_to_string(project.join("scenes").join("03-odd.tsx")).unwrap(),
            odd
        );

        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn a_stray_scene_never_steals_a_registered_id() {
        let project = scratch_dir();
        write_scene(&project, "01-hero", "hero");
        write_scene(&project, "99-stray", "hero");
        write_manifest(&project, &["01-hero"]);

        let heal = heal_scene_ids(&project);
        assert_eq!(
            renames(&heal),
            vec![("scenes/99-stray.tsx".into(), "hero".into(), "stray".into())]
        );
        assert_eq!(id_on_disk(&project, "01-hero").as_deref(), Some("hero"));

        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn only_scene_tsx_bytes_ever_move() {
        let project = scratch_dir();
        write_spike(&project, &SPIKE_ORDER);
        let manifest = std::fs::read(project.join(MANIFEST_FILENAME)).unwrap();
        let sidecar = std::fs::read(project.join("scenes").join("09-panel-6-copy.json")).unwrap();

        assert_eq!(heal_scene_ids(&project).renamed.len(), 4);
        assert_eq!(
            std::fs::read(project.join(MANIFEST_FILENAME)).unwrap(),
            manifest
        );
        assert_eq!(
            std::fs::read(project.join("scenes").join("09-panel-6-copy.json")).unwrap(),
            sidecar
        );

        let _ = std::fs::remove_dir_all(&project);
    }
}

#[cfg(test)]
mod live_edit_tests {
    use super::{
        guard_insert, move_scene_at, remove_scene_entry_at, set_scene_transition_at,
        update_scene_duration_at, write_manifest_snapshot_at, write_scene_doc_at,
    };
    use crate::live_edits::{content_hash, file_stamp, ABSENT_BASE, CONFLICT_PREFIX};
    use serde_json::{json, Value};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Project(PathBuf);

    impl Project {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "kookaburra-live-edit-scenes-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(dir.join("scenes")).unwrap();
            let manifest = json!({ "version": 2, "id": "demo", "scenes": [
                { "file": "scenes/01-a.tsx", "durationMs": 4000 },
                { "file": "scenes/02-b.tsx", "durationMs": 4000 },
                { "file": "scenes/03-c.tsx", "durationMs": 4000 }
            ] });
            std::fs::write(dir.join("project.json"), manifest.to_string()).unwrap();
            Self(dir)
        }

        fn read(&self, rel: &str) -> String {
            std::fs::read_to_string(self.0.join(rel)).unwrap()
        }

        fn manifest(&self) -> Value {
            serde_json::from_str(&self.read("project.json")).unwrap()
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sidecar_write_reports_the_hash_and_stamp_of_what_landed() {
        let p = Project::new();
        let written = write_scene_doc_at(
            &p.0,
            "scenes/01-a.json",
            r#"{"version":1,"name":"A"}"#,
            Some(ABSENT_BASE),
        )
        .unwrap();
        assert_eq!(written.file, "scenes/01-a.json");
        assert_eq!(written.before, None);
        assert_eq!(
            written.hash,
            content_hash(p.read("scenes/01-a.json").as_bytes())
        );
        assert_eq!(
            Some(written.stamp.clone()),
            file_stamp(&p.0.join("scenes/01-a.json"))
        );

        let next = write_scene_doc_at(
            &p.0,
            "scenes/01-a.json",
            r#"{"version":1,"name":"A2"}"#,
            Some(&written.hash),
        )
        .unwrap();
        assert_eq!(next.before, Some(written.stamp));
    }

    #[test]
    fn sidecar_write_over_an_outside_change_is_refused_and_writes_nothing() {
        let p = Project::new();
        let first = write_scene_doc_at(
            &p.0,
            "scenes/01-a.json",
            r#"{"version":1,"name":"App"}"#,
            None,
        )
        .unwrap();
        let claude = "{\n  \"version\": 1,\n  \"name\": \"Claude\"\n}\n";
        std::fs::write(p.0.join("scenes/01-a.json"), claude).unwrap();

        let err = write_scene_doc_at(
            &p.0,
            "scenes/01-a.json",
            r#"{"version":1,"name":"Stale"}"#,
            Some(&first.hash),
        )
        .unwrap_err();
        assert!(err.starts_with(CONFLICT_PREFIX), "{err}");
        assert!(err.contains("scenes/01-a.json"), "{err}");
        assert_eq!(p.read("scenes/01-a.json"), claude);

        let created_meanwhile = write_scene_doc_at(
            &p.0,
            "scenes/01-a.json",
            r#"{"version":1}"#,
            Some(ABSENT_BASE),
        );
        assert!(created_meanwhile.unwrap_err().starts_with(CONFLICT_PREFIX));
        assert_eq!(p.read("scenes/01-a.json"), claude);

        let rebased = write_scene_doc_at(
            &p.0,
            "scenes/01-a.json",
            r#"{"version":1,"name":"Claude","x":1}"#,
            Some(&content_hash(claude.as_bytes())),
        );
        assert!(rebased.is_ok());
    }

    #[test]
    fn manifest_snapshot_refuses_when_project_json_changed_outside_the_app() {
        let p = Project::new();
        let before = p.read("project.json");
        let base = content_hash(before.as_bytes());
        let mut edited = p.manifest();
        edited["themeId"] = json!("kookaburra-dark");
        let written =
            write_manifest_snapshot_at(&p.0, "demo", &edited.to_string(), Some(&base)).unwrap();
        assert_eq!(
            written.hash,
            content_hash(p.read("project.json").as_bytes())
        );

        let err = write_manifest_snapshot_at(&p.0, "demo", &before, Some(&base)).unwrap_err();
        assert!(err.starts_with(CONFLICT_PREFIX), "{err}");
        assert_eq!(p.manifest()["themeId"], json!("kookaburra-dark"));
    }

    #[test]
    fn an_explicit_duration_unpins_the_cut() {
        let p = Project::new();
        let mut manifest = p.manifest();
        manifest["scenes"][0]["cutAt"] = json!("bar:9");
        manifest["scenes"][0]["align"] = json!("mid");
        std::fs::write(p.0.join("project.json"), manifest.to_string()).unwrap();
        update_scene_duration_at(&p.0, 0, Some("scenes/01-a.tsx"), 5000).unwrap();
        let scene = &p.manifest()["scenes"][0];
        assert_eq!(scene["durationMs"], json!(5000));
        assert!(scene.get("cutAt").is_none() && scene.get("align").is_none());
    }

    #[test]
    fn index_guards_refuse_when_the_scene_at_the_index_moved() {
        let p = Project::new();
        // Claude inserted a scene at the front while the app still sees the old order.
        let mut manifest = p.manifest();
        manifest["scenes"].as_array_mut().unwrap().insert(
            0,
            json!({ "file": "scenes/00-new.tsx", "durationMs": 2000 }),
        );
        std::fs::write(p.0.join("project.json"), manifest.to_string()).unwrap();
        let untouched = p.read("project.json");

        let removed = remove_scene_entry_at(&p.0, 1, Some("scenes/02-b.tsx"));
        assert!(removed.unwrap_err().starts_with(CONFLICT_PREFIX));
        let duration = update_scene_duration_at(&p.0, 0, Some("scenes/01-a.tsx"), 9000);
        assert!(duration.unwrap_err().starts_with(CONFLICT_PREFIX));
        let moved = move_scene_at(&p.0, 2, 0, Some("scenes/03-c.tsx"));
        assert!(moved.unwrap_err().starts_with(CONFLICT_PREFIX));
        let transition = set_scene_transition_at(
            &p.0,
            0,
            Some("scenes/01-a.tsx"),
            Some(json!({ "type": "crossfade", "durationMs": 400 })),
        );
        assert!(transition.unwrap_err().starts_with(CONFLICT_PREFIX));
        assert_eq!(p.read("project.json"), untouched);

        assert_eq!(
            remove_scene_entry_at(&p.0, 2, Some("scenes/02-b.tsx")).unwrap(),
            Some("scenes/02-b.tsx".to_string())
        );
        update_scene_duration_at(&p.0, 1, Some("scenes/01-a.tsx"), 9000).unwrap();
        let files: Vec<_> = p.manifest()["scenes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["file"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            files,
            ["scenes/00-new.tsx", "scenes/01-a.tsx", "scenes/03-c.tsx"]
        );
        assert_eq!(p.manifest()["scenes"][1]["durationMs"], json!(9000));
    }

    #[test]
    fn insert_guards_check_the_source_and_the_landing_slot() {
        let scenes = vec![
            json!({ "file": "scenes/01-a.tsx" }),
            json!({ "file": "scenes/02-b.tsx" }),
        ];
        assert!(guard_insert(
            &scenes,
            0,
            Some("scenes/01-a.tsx"),
            Some(1),
            Some("scenes/02-b.tsx")
        )
        .is_ok());
        assert!(guard_insert(&scenes, 0, Some("scenes/01-a.tsx"), Some(2), None).is_ok());
        assert!(guard_insert(&scenes, 0, Some("scenes/02-b.tsx"), None, None).is_err());
        assert!(guard_insert(&scenes, 0, None, Some(1), Some("scenes/01-a.tsx")).is_err());
    }
}

#[cfg(test)]
mod copy_from_project_tests {
    use super::{atomic_write_json, copy_scene_between, list_scenes_in};
    use serde_json::{json, Value};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Workspace {
        root: PathBuf,
    }

    impl Workspace {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let root = std::env::temp_dir().join(format!(
                "kookaburra-copy-from-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&root).unwrap();
            Self { root }
        }

        fn project(&self, slug: &str, theme: &str, scenes: &[(&str, &str, &str)]) -> PathBuf {
            let dir = self.root.join(slug);
            std::fs::create_dir_all(dir.join("scenes")).unwrap();
            std::fs::create_dir_all(dir.join("assets")).unwrap();
            let mut entries = Vec::new();
            for (stem, name, body) in scenes {
                std::fs::write(
                    dir.join(format!("scenes/{stem}.tsx")),
                    format!("export default defineScene({{ id: '{stem}', durationMs: 4000, Scene() {{ {body} }} }});"),
                )
                .unwrap();
                atomic_write_json(
                    &dir.join(format!("scenes/{stem}.json")),
                    &json!({ "version": 8, "name": name }),
                )
                .unwrap();
                entries.push(json!({ "file": format!("scenes/{stem}.tsx"), "durationMs": 4000 }));
            }
            atomic_write_json(
                &dir.join("project.json"),
                &json!({ "version": 2, "themeId": theme, "scenes": entries }),
            )
            .unwrap();
            dir
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn files(dir: &Path) -> Vec<String> {
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("project.json")).unwrap())
                .unwrap();
        manifest["scenes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["file"].as_str().unwrap().to_owned())
            .collect()
    }

    fn name_of(dir: &Path, file: &str) -> String {
        let doc: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join(file.replace(".tsx", ".json"))).unwrap(),
        )
        .unwrap();
        doc["name"].as_str().unwrap().to_owned()
    }

    #[test]
    fn lists_names_themes_thumbs_and_unsafe_scenes_without_loading() {
        let ws = Workspace::new();
        let source = ws.project(
            "highlights",
            "kookaburra-night",
            &[("01-intro", "Intro", ""), ("02-stats", "Stats", "")],
        );
        let mut manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(source.join("project.json")).unwrap())
                .unwrap();
        manifest["scenes"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "file": "scenes/../../secret.tsx" }));
        atomic_write_json(&source.join("project.json"), &manifest).unwrap();
        atomic_write_json(
            &source.join("scenes/02-stats.json"),
            &json!({ "version": 8, "name": "Stats", "themeId": "kookaburra-paper" }),
        )
        .unwrap();
        let thumbs = ws.root.join("thumbs");
        std::fs::create_dir_all(&thumbs).unwrap();
        std::fs::write(thumbs.join("01-intro.png"), b"png").unwrap();

        let listing = list_scenes_in(&source, Some(&thumbs)).unwrap();
        assert_eq!(listing.theme_id.as_deref(), Some("kookaburra-night"));
        let names: Vec<_> = listing.scenes.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Intro", "Stats", "../../secret"]);
        assert!(listing.scenes[0]
            .thumb
            .as_deref()
            .is_some_and(|t| t.ends_with("01-intro.png")));
        assert!(listing.scenes[1].thumb.is_none());
        assert_eq!(
            listing.scenes[1].theme_id.as_deref(),
            Some("kookaburra-paper")
        );
        assert!(listing.scenes[0].problem.is_none());
        assert!(listing.scenes[2].problem.is_some());
        assert!(listing.scenes[2].thumb.is_none());
    }

    #[test]
    fn a_linked_scene_module_is_listed_as_unsafe() {
        let ws = Workspace::new();
        let source = ws.project("highlights", "t", &[("01-intro", "Intro", "")]);
        let outside = ws.root.join("outside.tsx");
        std::fs::write(&outside, "export default 1;").unwrap();
        std::fs::remove_file(source.join("scenes/01-intro.tsx")).unwrap();
        std::os::unix::fs::symlink(&outside, source.join("scenes/01-intro.tsx")).unwrap();
        let listing = list_scenes_in(&source, None).unwrap();
        assert!(listing.scenes[0]
            .problem
            .as_deref()
            .is_some_and(|p| p.contains("outside")));
    }

    #[test]
    fn a_linked_sidecar_is_listed_as_unsafe() {
        let ws = Workspace::new();
        let source = ws.project("highlights", "t", &[("01-intro", "Intro", "")]);
        let outside = ws.root.join("outside.json");
        std::fs::write(&outside, r#"{"name":"Private"}"#).unwrap();
        std::fs::remove_file(source.join("scenes/01-intro.json")).unwrap();
        std::os::unix::fs::symlink(&outside, source.join("scenes/01-intro.json")).unwrap();
        let listing = list_scenes_in(&source, None).unwrap();
        assert_eq!(listing.scenes[0].name, "01-intro");
        assert!(listing.scenes[0]
            .problem
            .as_deref()
            .is_some_and(|p| p.contains("01-intro.json points outside")));
    }

    #[test]
    fn picked_scenes_land_in_source_order_after_the_chosen_scene() {
        let ws = Workspace::new();
        let source = ws.project(
            "highlights",
            "t",
            &[
                ("01-a", "Alpha", ""),
                ("02-b", "Bravo", ""),
                ("03-c", "Charlie", ""),
            ],
        );
        let dest = ws.project(
            "product-tour",
            "t",
            &[("01-open", "Open", ""), ("02-close", "Close", "")],
        );
        let before: Vec<_> = files(&dest)
            .iter()
            .map(|f| std::fs::read(dest.join(f)).unwrap())
            .collect();
        for (offset, index) in [0usize, 2].into_iter().enumerate() {
            let copied = copy_scene_between(
                &source,
                &dest,
                index,
                "highlights",
                "product-tour",
                Some(1 + offset),
                None,
            )
            .unwrap();
            assert_eq!(copied.index, 1 + offset);
        }
        let order: Vec<_> = files(&dest).iter().map(|f| name_of(&dest, f)).collect();
        assert_eq!(order, ["Open", "Alpha", "Charlie", "Close"]);
        assert_eq!(
            [&files(&dest)[0], &files(&dest)[3]]
                .iter()
                .map(|f| std::fs::read(dest.join(f)).unwrap())
                .collect::<Vec<_>>(),
            before
        );
        assert_eq!(files(&source).len(), 3);
    }

    #[test]
    fn clashing_names_ids_and_assets_get_fresh_ones() {
        let ws = Workspace::new();
        let source = ws.project(
            "highlights",
            "t",
            &[("01-open", "Open", "return 'assets/logo.png';")],
        );
        std::fs::write(source.join("assets/logo.png"), b"theirs").unwrap();
        let dest = ws.project("product-tour", "t", &[("01-open", "Open", "")]);
        std::fs::write(dest.join("assets/logo.png"), b"ours").unwrap();

        let copied =
            copy_scene_between(&source, &dest, 0, "highlights", "product-tour", None, None)
                .unwrap();
        assert_ne!(copied.scene.file, "scenes/01-open.tsx");
        assert_ne!(copied.scene.scene_id, "01-open");
        assert_eq!(
            std::fs::read(dest.join("assets/logo.png")).unwrap(),
            b"ours"
        );
        assert_eq!(
            std::fs::read(dest.join("assets/logo-2.png")).unwrap(),
            b"theirs"
        );
        let tsx = std::fs::read_to_string(dest.join(&copied.scene.file)).unwrap();
        assert!(tsx.contains("assets/logo-2.png"));
        assert_eq!(
            std::fs::read(source.join("assets/logo.png")).unwrap(),
            b"theirs"
        );
    }

    #[test]
    fn only_referenced_assets_come_across() {
        let ws = Workspace::new();
        let source = ws.project(
            "highlights",
            "t",
            &[("01-open", "Open", "return 'assets/used.png';")],
        );
        std::fs::write(source.join("assets/used.png"), b"a").unwrap();
        std::fs::write(source.join("assets/unused.png"), b"b").unwrap();
        let dest = ws.project("product-tour", "t", &[]);
        copy_scene_between(&source, &dest, 0, "highlights", "product-tour", None, None).unwrap();
        assert!(dest.join("assets/used.png").is_file());
        assert!(!dest.join("assets/unused.png").exists());
    }

    #[test]
    fn a_scene_whose_asset_links_outside_fails_closed_and_writes_nothing() {
        let ws = Workspace::new();
        let source = ws.project(
            "highlights",
            "t",
            &[(
                "01-open",
                "Open",
                "return ['assets/fine.png', 'assets/leak.png'];",
            )],
        );
        std::fs::write(source.join("assets/fine.png"), b"a").unwrap();
        let outside = ws.root.join("private.txt");
        std::fs::write(&outside, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside, source.join("assets/leak.png")).unwrap();
        let dest = ws.project("product-tour", "t", &[("01-a", "A", "")]);
        let manifest = std::fs::read(dest.join("project.json")).unwrap();

        let err = copy_scene_between(&source, &dest, 0, "highlights", "product-tour", None, None)
            .unwrap_err();
        assert!(err.contains("assets/leak.png"), "{err}");
        assert_eq!(std::fs::read(dest.join("project.json")).unwrap(), manifest);
        assert!(!dest.join("assets/fine.png").exists());
        assert!(!dest.join("assets/leak.png").exists());
        assert_eq!(std::fs::read_dir(dest.join("scenes")).unwrap().count(), 2);
    }
}
