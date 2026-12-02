# Editable content library

Templates, scene presets and themes are reusable documents that can be opened,
edited and saved from Kookaburra Cut. Welcome exposes the library without first
opening a project. The source documents remain authoritative.

Theme-window closing owns a single pending close operation. It flushes focused
fields, waits for a pending save, and prompts only for remaining unsaved changes.
Cancelled prompts and native failures leave the window available for another
attempt; disposed listeners cannot destroy a newly opened window.

In development, personal-theme menus offer **Move to app themes…**. The form
chooses an unused bundled identity and a category. The theme editor saves its
pending draft before the native move starts. Project, scene and comparison
references are updated in the active workspace's projects, templates and
presets, and in the current checkout's projects and presets. Other worktrees,
historical packs and Git history are outside this operation.

The move stages all changes and retains a journal, before/after documents and
the original theme folder under the workspace's `.theme-moves` directory.
Write failures roll back unchanged files and report any incomplete recovery.
The personal theme leaves the library only after the destination and reference
writes succeed. Other installations need a build containing the new app theme.

## Everyday workflow

| Content | Create | Edit | Reuse |
| --- | --- | --- | --- |
| Template | Convert a project, or choose Edit a copy on an app template | Open from Templates, use the normal editor, edit card details | Create a new project from the template |
| Scene preset | Save as preset from a scene, or copy an app preset | Open from Presets, edit its single scene and card details | Choose Add a scene and insert at the chosen position |
| Theme | Open Themes from Welcome, then New or Duplicate | Open the theme editor, change settings and Save | Apply the theme to a project or scene |

Workspace content is editable in every build. App content can be copied into
the workspace in release builds. Development builds can also edit the bundled
documents in place. Native write commands enforce that distinction.

Returning from a project, template or preset restores Welcome's selected tab or
project group and search text for the current session. A group that no longer
exists falls back to All after the workspace loads. Changing workspace resets
the selection and search.

Use `pnpm tauri dev` to edit bundled templates and presets. JSON saves update
the content and catalogue without reloading the frontend. The editor reads saved
sidecars from disk when reopening; external edits use its existing change poll.
App and scene code changes retain normal Vite hot reload. Restart the dev command
once after changing the Vite configuration.

Templates and presets use the same project loader, media editor and scene
inspector as ordinary projects. A terminal bakes only in a workspace project. Imported scene code needs
the same trust consent as an imported project.

## Preset contract

Add a scene and Welcome's App presets use the same catalogue and previews.
The 15 pictured starters live in the Scene starters category alongside the six
existing presets. Their saved example text and media are editable content.

To improve an original in development, open Welcome → Presets → App presets,
open its card, edit in the normal inspector and save. Add a scene then inserts that
saved version directly, without a separate text or media setup wizard. Insertion
defaults to after the current scene; the gallery's timeline can choose another
position. The new scene is selected for editing when insertion finishes.

Changing a preset updates both galleries and future insertions. Scenes already
inserted in projects remain independent copies, including their local edits.

Embedded scene labels, including the Comparison preset's Before and After,
appear as individual Text rows. Their controls edit copy, font, colour, size,
position, rotation and line spacing. Position starts from the scene's placement;
clearing the copy hides a label while keeping its row available to restore it.
These rows keep their scene layout when other text is added or rearranged.

A preset contains exactly one scene. Its editor cannot add, duplicate or remove
that scene, and native mutations enforce the invariant. Inserting a preset
writes the scene at its final position in one manifest update.

Scene content, overrides, effects and referenced media travel together. Asset
collisions are renamed and references updated, including LUTs and environment
maps. Bundled sample media is materialised when making an
editable copy. Template copies also retain saved video edits.

Reuse adopts the destination project's theme and project settings. A source
project's global camera, persistent layer and soundtrack are not scene content.
Source typography, lighting, display transform and frame defaults are retained
for editing the saved preset, but do not replace the destination's defaults.
Scene-level overrides remain explicit and travel with the scene.

## Scenes from another project

Add a scene's rail ends with From a project, the reverse of Copy to project. It
lists the workspace's other projects, newest edit first, under the header search.
Opening one shows its scenes in manifest order as poster cards; tick one or more
(shift-tick for a range, or Select all) and the footer names the count and gap.
The Scenes manager's Copy from button opens the same view.

Posters are the thumbs that project's own pickers cached (`list_project_scenes`
reads them with the names and themes, never loading the project); a scene without
one shows its name. Nothing of the source project's scene code runs until the
copy, which asks for its trust first.

Copies run through `copy_scene_to_project`, the same command as Copy to project
and preset insertion, one scene at a time in source order into consecutive gaps.
Each brings only the assets it references, gets a fresh file stem, scene id and
any clashing asset name, and leaves the source untouched. A scene whose module
resolves outside its project is listed as unavailable; one whose sidecar or asset
does fails closed at copy with its reason, while the rest still land. The first
copy is selected.
A scene without a sidecar theme takes on the open project's theme, and the footer
says so when the two projects' themes differ.

## Template contract

A template is a project folder with a `template.json`; the schema lives in
`src/engine/templates.ts`. Cards derive scene count, length, aspects and the
default theme from `project.json`, so the manifest carries only the rest.
Version 2, the launch-film set, adds four fields:

| Field | Meaning |
| --- | --- |
| `bring` | What the user supplies, in the order the film asks for it |
| `song` | `{ title, bpm }`, present exactly when `project.json` carries `audio` |
| `looks` | Bundled theme ids tested with the template; the first is `project.json`'s `themeId` |
| `preview.loop` | `{ scene, atMs, durationMs }`: the window the card's six-second loop shows, starting inside one scene and running on across cuts |

The categories are `launch`, `feature`, `update`, `proof` and `ai-developer`.
Version 1 ids still load as aliases: `app-updates` reads as `update`,
`product-launch` and `marketing-social` as `launch`, `presentations` as
`feature` and `finance-crypto` as `proof`. Version 2 files use the new ids only,
and a manifest newer than the app is ignored with a warning.

`src/engine/templates.test.ts` gates every bundled template. Version 1 keeps its
rules (four aspects, the old bands). A version 2 template must:

- target `16:9` only (Blank keeps all four)
- run 8 to 20 scenes and 15 to 60 seconds (a one-take film is one scene)
- carry a song exactly when it carries audio, with the grid (and its `source`),
  sections and cues intact through `sanitiseAudioMusic`, and the song's BPM the grid's
- name only visible bundled themes as looks, with no scene sidecar pinning `themeId`
- list something to bring, and a loop window inside the film
- keep the checkable editability rules below

A song ships as FLAC in the template's own `assets/`, copied on create. Shared
media stays in `projects/_samples/`: `create_project` seeds only the samples a
project names (by the in-use rule, plus `app-icon.png`), and a load restores a
named sample that has gone missing. Seeding never overwrites, so a template that
ships its own `assets/app-icon.png` keeps it over the generic one.

### Editable by design

Once someone creates from a template, their icon, screens, words and look replace
the samples. A version 2 template keeps these rules so every swap lands; the test
checks the ones marked *tested*.

- **Standard slots.** The app icon is `assets/app-icon.png`, the file Set app icon
  writes; a template showing its own product's icon ships it under that name.
  Screens and recordings are named in sidecars, where Replace reaches them. Scene
  code names no asset but the app icon and no sample by name (*tested*), and finds
  a device by id with a fallback, `devices.find((d) => d.id === "hero") ?? devices[0]`,
  never by position alone (*tested*).
- **The stage stays.** With a device removed, the floor, lights and words remain:
  a scene module that reads devices always returns its stage (*tested*).
- **Nothing fitted to the samples.** No crop rectangles in a recording's pixels
  (`mediaPixelToScreenUv`, *tested*) and no clip times in scene code; what depends
  on the media lives in the sidecar or follows the beat grid.
- **Readable in every look.** Text over a stage the template fixes (a dark floor, a
  set gradient) pins its colour in the sidecar (`titleColor`), so a light look's
  text never lands on a dark stage.
- **Every look rendered.** Render the text scenes and the hero shot in each look
  through the export path before listing it; the test cannot see legibility.

Unveil's Proof 1 and Detail 1 still map the lifted card from the sample
recording's pixels, the test's only listed exceptions, until a scene can read a
screen region from its sidecar.

In the picker, a card plays `src/assets/template-previews/<id>-loop.mp4`, muted,
while hovered or selected; without a loop, or under Reduce motion, it keeps its
stills. The selected template's detail strip shows the song, what to bring and
the highlights. The Look step lists the template's looks first, badged
Suggested, and preselects the first. Changing template re-seeds the look until
the user picks one.

## Crafting a template

The order that worked across Unveil's 21 rounds. Craft (pacing, camera, devices,
type) lives in the stamped skill's
[DESIGN.md](../.agents/skills/kookaburra-scene-authoring/DESIGN.md) and
[beats reference](../.agents/skills/kookaburra-scene-authoring/reference/beats.md).

1. **Brief and song.** What shipped, who it's for, why it matters; then the song,
   its grid, sections and cues.
2. **Beat-map animatic.** Cards on the grid, something new each bar, signed off
   before anything is lit.
3. **Target frames.** Stills of the key shots, agreed as the look.
4. **One hero shot.** Built in the app against its target until the developer
   signs it off there.
5. **Roll the look.** The hero's stage, floor, light, background and lens across
   every scene, each frame checked beside the hero.
6. **The rest in rounds.** Scenes go to sub-sessions the developer steers, each with
   its own worktree and app window, and a full film is exported every round.
7. **Pre-PR tidy.** Renumber the scenes, finish `template.json`, picker art
   (`--action template-previews`), a looks sheet of every candidate look,
   `pnpm agent:catalog`, the create smoke, `pnpm ready`, and Verify ×2 of the
   template.

What cost time:

- Lit shots built before the look was set: the first play-through scored the
  opening 4 out of 10, and it was rebuilt.
- Background research agents instead of steered sessions: they returned reports to
  judge, not shots to shape.
- Placeholders reaching the PR branch: storyboard cards and unused samples had to be
  split out before review.

## Theme editing

Themes uses the same header search, close control and card sizing as Add a scene.
Category icons also appear in the inspector's compact theme browsers. Right-click
a theme for its available actions; applying and Claude editing only appear in an
editor context. Workspace themes can be duplicated from the menu too.

The separate editor holds the raw document as a draft and previews it with a
live specimen. Its controls cover identity, colours, gradients, fonts, motion,
text style, backgrounds, staging, lights, fixtures, shadows and effects.
Changing one field preserves other supported and unknown document fields.
Text style and motion show the selected preset, including None for an omitted
block. The theme editor has no Theme default option; scene inspectors retain it.
Opening these controls does not create settings or mark the theme as changed.

New themes cannot replace an existing theme accidentally. Duplication only
replaces a collision after the existing confirmation flow. Closing or opening
another theme includes any focused field in the unsaved-change check. Closing
waits for a pending save, prompts once for dirty changes and destroys a clean
window directly. A cancelled prompt or failed save leaves the editor usable.
Bundled saves refresh the runtime catalogue as well as the source document.

A workspace theme that extends another (`docs/decisions.md`, "Per-scene theming")
opens as a variant: Identity shows "Based on" with the base's name, every section
reads the merged theme, and an edit writes only what the variant overrides (a
cleared inherited value becomes `null`). Detach replaces the draft with the merged
document without `extends`; Save keeps it. Deleting a theme others are based on
names them in the confirm, and Move to app themes is off for variants and their
bases.

Theme preview jobs use the exact saved document and a canonical JSON cache key.
A variant keys on its merged document, and saving a base queues its variants.
They run serially while the editor is idle, retain deferred work when the canvas
is busy, and restore the playhead without restoring a project the user left.

## Moving personal themes into the app

Development builds offer Move to app themes from personal-theme context menus.
The name and category start from the source. The resulting bundled identity must
be unused; the action never replaces a bundled theme. Pending editor and inspector
writes settle first, and the raw theme document retains its catalogue and unknown
fields while receiving its new identity.

The move updates matching project, scene and comparison theme references in the
active workspace's projects, templates and presets, plus the current checkout's
projects and presets. Other worktrees, installations, historical packs and Git
history remain outside this operation. Other installations need a build containing
the newly bundled theme.

Each move keeps a journal, the original theme and original reference documents in
`<workspace>/.theme-moves/`. The destination and reference changes are staged before
publishing; the personal theme moves into recovery storage only after those writes
succeed. Collisions and concurrent edits fail without replacing user changes.
Failures report the recovery path and any incomplete rollback. An interrupted
process leaves those recovery files available for manual recovery. Successful moves
refresh theme lists, previews and affected open documents.

## Names and previews

The library manifest supplies the item's display name in both its card and the
editor. Its underlying project document does not need a second rename write.

The Project inspector has a Library previews section for editable templates and
presets. Templates have four numbered slots and a cover choice; presets have one
preview. Capture current frame saves the playhead's scene, scene-local time and
aspect, including the photographic and phone formats. Cards contain the image inside their standard landscape frame, without
cropping or changing the scene layout.

Capture points accept an optional `aspect` and `sceneFile`. Legacy points retain
16:9 and midpoint behaviour. New captures follow their scene file through
reordering; app scene edits bind legacy template points before changing the scene
list. Removed scenes or times beyond a shortened scene require recapture, while
the previous image remains visible.

Both content types use the background render queue after pending edits settle.
Manual captures wake the renderer immediately and take priority over queued scene
thumbnails and automatic library previews after the current render finishes.
Changing one capture point refreshes that slot, reusing loaded content when its
source and aspect are unchanged. Choosing a cover copies its existing image;
preview settings do not invalidate the other slots.
Cold captures prepare assets before awaiting scene readiness through the shared
export preamble.
Opening or editing saved content refreshes valid slots at their saved capture
points. Playback and export defer jobs, and source revisions reject obsolete
results. Rendering never moves the editor's playhead. Failed captures retain the
previous image and report the error in the inspector.
Capture current frame shows a spinner and stays disabled until its preview has
refreshed or failed. Its status identifies waits for playback or export to finish.

Templates store slot images in `previews/1.png` through `previews/4.png`; presets
store `poster.png`. A template's selected slot (`preview.poster`, a still slot
from 0 to 3) is its gallery cover, with the legacy `poster.png` or `poster.jpg`
retained until slot images exist. Listings
expose all four images and refresh their URLs after capture. Native preview access
permits only the item's validated image files, including checkout captures, before
returning paths or announcing a completed capture. Duplication copies existing
images and settings, including older bundled JPEG art, into the personal
item. Packs carry those files with the item. Personal previews are editable in
every build; bundled originals require development mode.

The preview autoruns in [`presets/README.md`](../presets/README.md) also honour
saved aspects and scene files. Initial bundled art remains a fallback.
Standalone theme edits have a live specimen immediately; their cached gallery
art is generated when an editor canvas next becomes available.

## Review and regression coverage

The branch review corrected the following failures:

- Workspace library code compiled without the project trust gate.
- Scoped library IDs were rejected by terminal capture, video editing and scene listing.
- Presets could gain extra scenes which reuse silently discarded.
- Save/copy operations lost scene effects, media dependencies and bundled samples.
- A new theme could overwrite an existing document with the same name.
- Theme controls discarded lighting fields and ignored named gradient changes.
- Concurrent theme saves could race preview captures or cache the wrong document.
- Failed catalogue refreshes erased visible entries or allowed repeat saves.
- New scene (now Add a scene) generated separate defaults instead of inserting the editable preset.
- JSON saves reloaded the frontend, and delayed updates could restore older data.
- Removing or filtering the selected preset silently selected a different scene.
- Pack import reviews omitted terminal commands in library items.

Tests exercise save-to-insert behaviour, scoped paths, native scene invariants,
collision handling, raw theme preservation, release library actions and capture
ownership, four-slot captures, aspect dimensions, scene removal and portable
preview images. Native acceptance uses `pnpm acceptance:app` and its exact bundle
path. Add `--dev-authoring` to include development library actions; the provenance
record identifies that mode. The default remains a production frontend.
Determinism and pack round-trip requirements remain in
[`docs/determinism.md`](determinism.md).
