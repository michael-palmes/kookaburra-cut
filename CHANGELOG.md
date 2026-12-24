# Changelog

All notable changes to Kookaburra Cut are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Security

- `serde_json` is 1.0.157, which fixes RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659: a raw JSON value built from a map that skipped validation, a stack overflow on deeply nested raw values, and a wrong error for a non-UTF-8 map key.
- `serde` is 1.0.230 and `pin-project-lite` is 0.2.19, replacing releases their authors withdrew from crates.io.

## [0.26.0] - 2026-12-02

### Added

- Add a scene has a From a project source. Pick another project, tick one or more of its scenes and they are copied in after the scene you chose, in their original order. The other project is never changed. It is also in ⌘K and behind the Scenes manager's Copy from button.
- The Scenes list follows the scene on stage. It marks that scene and scrolls to it as the film plays, and dragging rows near the list's edge scrolls it. The Scene tab says where you are, as in "Scene 12 of 67".
- Hovering a cut-short scene name on the playback bar shows the full name.
- Clicking a project's path in the title bar copies the folder's path.

### Changed

- Long projects use less memory in the editor and Present. A scene's images
  now go to the graphics card when the scene first plays and leave once you
  have moved on, so a long deck no longer holds every image from the start.
- Present no longer stutters the first time it shows each 3D stage slide.
  The next slide prepares its shaders while the current one holds, and
  changing slides redraws only the slides that move.
- Edit with Claude sits on the right of the title bar, beside Present. Long project names and paths shrink instead of pushing the buttons aside.
- A duplicated project, and each project a pack import adds, goes to the top of the project list straight away instead of waiting to be opened once.
- The 3D engine is three r187. Lit 3D surfaces render slightly differently, so a film with devices or staged scenes exports with slightly different pixels from 0.25.1. A film with no lit 3D surface exports as before.

### Fixed

- A project with a colour LUT could fail to export or verify. The preview now waits for the LUT before it draws.
- A scene effect saved without its amount (a lens with no intensity, say) no longer breaks the picture across a transition into a scene without it.
- Saving a video edit no longer shifts some numbers by a hair each time it is read and written.
- A template manifest whose cover points past its last still is now reported in the app, as the native side already did.
- A setting locked by your organisation keeps its text readable in a narrow window: the Managed badge drops under the text instead of squeezing it.

### Security

- Copying a scene between projects, in either direction or from a preset, now refuses a scene, settings file or asset that links outside its project folder, and checks everything before it writes.
- `curve25519-dalek` is 5.1.0, which fixes RUSTSEC-2026-0620: wrong results on Intel processors with AVX-512. The app ships for Apple silicon only, so no release was affected.
- `cross-spawn` is 7.1.2, which fixes GHSA-ghv9-86vm-4v8m and GHSA-w3gc-668g-rf8f, a command injection on Windows in a build-time tool. The Mac app never ran it.
- `zip`, which reads and writes `.kbpack` files, is 9.8.2 with stricter checks on an archive's end record and headers.

## [0.25.1] - 2026-11-30

### Fixed

- Present and editor playback stay smooth on long projects. A long deck no
  longer stalls at a few frames a second or takes seconds to change slides,
  and a deck of 3D stage scenes no longer runs out of memory and reloads the
  Present window part way through.

## [0.25.0] - 2026-11-26

### Added

- `RequireManagedClaude`, a managed preference for fleets: Claude can be
  turned on only on a Mac that carries your organisation's own Claude Code
  settings, with its login pinned. See `docs/mdm.md`.

### Changed

- Claude is off until you turn it on. The app asks once, and Settings ▸ Claude
  has the switch. While it is off the app writes no agent files into your
  projects, keeps no bridge folder and shows no Edit with Claude buttons, only
  a grey Set up Claude button that reopens the choice. Turning it on works at
  once, with no relaunch. After updating, turn it on again to keep using Edit
  with Claude.
- A copy installed from the `.pkg` no longer checks for updates or installs
  them itself: whoever installed it delivers the next one. Settings ▸ Updates
  says so. A configuration profile can turn the in-app updater back on. Copies
  from the DMG update as before.

### Removed

- Live websites in a scene. The app no longer opens any web page, so the
  website panel, its Allow sheet, Settings ▸ Website data and the website
  review on pack import are gone. An older scene's website block is ignored
  and its captured image stays in `assets/` as an unused file you can delete
  from the Library: show a page as an image or on a
  device's screen instead. Sign-ins the app kept for websites you allowed are
  deleted the next time it starts.
- The managed preferences `DisableLiveWebsites` and `AllowedWebsiteOrigins`.
  A profile that still forces them changes nothing. Keep them while any Mac
  runs 0.24.0 or earlier. See `docs/mdm.md`, "Retired keys".

### Fixed

- Present no longer opens on a blank screen in a project with many staged
  scenes. It drew before every scene was ready, so the scenes drew at once
  and the stage hung.
- Several satin floors in one render no longer hang the stage: a floor seen
  in another floor's mirror keeps its last reflection.

### Security

- With live websites gone, nothing loads remote content inside the app. What
  leaves your Mac is the update check, its install and Edit with Claude, each
  only when you choose.
- Nothing is prepared for an AI agent until you turn Claude on. Before this,
  every project you opened got the agent kit and the app kept a bridge folder,
  whether or not you used Claude.
- `cookie` is 0.18.3, which fixes RUSTSEC-2026-0594, the advisory 0.24.0
  listed as known. The app never built the affected code.

## [0.24.0] - 2026-11-24

### Added

- Two launch templates. **Spotlight**: one camera travels through one room with no visible cuts, in three looks. **Release Reel**: 14 scenes in 45 seconds across five colour rooms, cut to its own song.
- New toolkit pieces for your own scenes: `IconTile`, `Slab`, `DustBurst`, `Ripple`, a rounded glossy `ExtrudedText` and an outline `Pill`. `RoundedRect` takes a `fillOpacity`, radial gradients can sit off centre, and shapes and image cards can hold focus under lens blur.
- Satin floors can carry a soft key shadow, a contact seam and a stretched, scattered reflection. Floors that don't ask for them export the same bytes.
- `useSceneDuration()` gives a scene its own played length, so an exit follows a retime or a moved cut instead of breaking at a fixed time.
- `kb try` renders sidecar variants of a scene as one labelled sheet, so Claude can compare options before changing your project.
- `kb check camera` warns about camera moves that read as mistakes: a kick on a carried cut or as a turn starts, drift off the line and back, alternating jump cuts, a push that climbs round its subject and focus that reaches no subject.
- The scene authoring skill gains guidance on staged films, the lens finish and environment strips.

### Changed

- Faster playback, skimming and exports. A 19 second 4K60 device film exports in 36 seconds instead of 55 with the same bytes, skimming over clips draws again (45 to 50 fps where it drew almost nothing), and a busy device scene plays at 44 fps instead of 20.
- Supersampled frames of a hazy, mirrored stage render about 1.7 times faster. Their picture moves slightly (51 dB or better against the old one), so an export of such a film no longer matches a 0.23.0 export byte for byte.
- Scenes with glass over a satin floor play faster (36 to 47 fps on Unveil's fly-by), bytes unchanged.
- Wrapped text now staggers its words and characters in reading order. A film with a staggered, wrapped line exports differently from 0.23.0.
- The README leads with the security answers and three diagrams.
- Tauri, wry and other dependencies are on their current minor and patch releases.

### Fixed

- Abandoned clip staging no longer counts against the clip cache's limit.
- Unveil's claims exit from each scene's end, and its feature deep dive pushes in straight instead of drifting.
- A template manifest with a bad `preview.poster` now says it must be a still slot, 0 to 3.

### Security

- A deeply nested `blob:` URL could overflow the stack and crash the app (RUSTSEC-2026-0592). The `url` crate is now 2.5.9.
- Known and not yet fixed: `cookie` 0.18.1 carries RUSTSEC-2026-0594, where private cookie nonces can repeat after a fork. The app doesn't build that crate's private cookie support, so nothing here uses the affected code. The fixed crate follows in the next release.

## [0.23.0] - 2026-11-20

### Added

- Settings ▸ Allowed projects lists the projects you allowed to run, and Forget
  makes one ask again on its next open.
- Settings ▸ Storage ▸ Clear all app data empties every cache and the Website
  data and forgets what you allowed, your recent projects and your preferences.
  Your projects, workspace and pack signing key stay.
- Settings ▸ About ▸ Activity log shows the app's log in Finder, and
  `docs/privacy.md` now says how to uninstall the app completely.
- A security overview and a fleet guide for the teams approving and deploying
  the app on managed Macs (`docs/security-overview.md`, `docs/fleet.md`).
- `docs/fleet-deployment.md`: install, profile, check, update mirror and
  removal recipes for Jamf Pro, Kandji (Iru), Mosyle and Intune, with three
  profiles and root install and uninstall scripts in `packaging/mdm/`. A
  Homebrew cask is staged in `packaging/homebrew/` until its tap exists.
- Settings ▸ About ▸ Export log saves the log as one file to send to support
  or your IT team. Every line carries a UTC time and stays one line whatever a
  file or folder is called, so a name can't pass as another entry.
- A tenth managed preference, `AuditLogPath`, keeps a copy of the log in a
  folder your organisation's log collector reads, and Settings says so. A
  folder the app can't use means no copy, never a failed launch, and the log
  on the Mac carries on. See `docs/mdm.md`.
- A `.pkg` installer beside the DMG, for managed Macs: Jamf, Kandji, Mosyle or
  Intune install it with no prompts. It is signed with a Developer ID
  Installer certificate, notarised and covered by the release's checksums and
  provenance. See `docs/mdm.md`, "Installing with the pkg".
- Every release attaches the exact ffmpeg, x264 and x265 source archives its
  ffmpeg sidecar was built from, listed in the release's checksums and
  provenance, so anyone can rebuild it. See `NOTICE.md`.
- The app now carries the licences of everything inside it: the GPL texts of
  ffmpeg, x264 and x265, and the licence of every npm package and Rust crate.
  Settings ▸ About ▸ Acknowledgements shows them in Finder.
- An eleventh managed preference, `AllowedWebsiteOrigins`, lets live websites
  open only from the sites your organisation lists, matched exactly. A site off
  the list never asks, a site allowed before the profile stops working, and
  Settings ▸ Website data shows the list with a lock. See `docs/mdm.md`.
- Settings ▸ Accessibility: **Text size** (Default, Large, Larger, Largest, up
  to 200%) enlarges the words and controls in every window, live, without
  touching the preview or an export; **Single-key shortcuts** turns off letter
  shortcuts such as S to split or O for Orbit, and the shortcuts sheet says
  when they're off.
- The transition preview has a pause button, and starts paused under Reduce
  motion.
- Timeline edits from the keyboard. Tab into an animation lane or the video
  editor's timeline, then use the arrows to move between keyframes, animations,
  clips, zoom keys and masks. ⌘ with an arrow moves the focused item a frame
  (⇧ for ten, or a clip one place), ⌥ trims its start and ⌥⌘ its end, Return
  selects, Delete removes and ⇧F10 opens its menu. Each move is one undo step,
  writes exactly what the drag writes, and VoiceOver reads the item and where it
  landed.
- Move up and Move down in the scene, library and theme menus, and Move earlier
  and Move later in the clip menu. Theme cards open their menu with ⇧F10.
- Unveil, a launch template in beta: a 16:9 reveal cut to an original song,
  First Light. The device rises into the light on bar 9, then three features,
  each a claim, its proof and a close look, and the name on the final hit.
  Template cards now play a short loop and show each template's looks.
- Thirteen new themes, from Obsidian Stage to White Canvas, and two new 3D
  backgrounds, Sunroom and Gallery.
- New stage and light looks: a satin floor with a soft reflection, volumetric
  spot beams with smoke and dust, strip lighting for products, a studio finish
  for device bodies and screen cards that lift off as bevelled glass.
- New lens looks: true depth of field, bloom and halation, supersampled export
  and an optical blur for text.
- Pill and battery shapes for text emphasis, a dot field for grids and waffle
  charts, and a flowing gradient fill for rounded shapes.
- Inter Tight joins the bundled fonts in six weights, 300 to 900, with a 3D face
  for extruded titles. It loads only in projects that use it.
- The scene-authoring kit paces films to the music: `kb check film pacing` flags
  scenes that sit still or text too brief to read, `kb pacing accept` keeps a
  warning with your reason, and `kb beats plan` drafts the scenes from the
  song's parts.

### Changed

- What leaves your Mac opens the privacy page for the installed version, so
  the words match the build.
- Vulnerability reports are acknowledged within 14 days (`SECURITY.md`).
- A selected option preview plays once and holds its last frame; hover or focus
  plays it again.
- Field, select and selected-card borders are easier to see (3:1 contrast).
- 0.23.0 is the first version recommended for managed Macs. From here on every
  security fix also gets a GitHub security advisory; watch the repository's
  releases and advisories (`SECURITY.md`, "Supported versions").
- Long exports use less memory: each scene's GPU memory is released once the
  export has passed it.
- A pack never brings someone else's kept pacing warnings, just as with flash
  warnings.

### Fixed

- Space on a focused button, tab, option or card presses it instead of also
  playing the preview.
- VoiceOver hears export progress every 10% and how the export ended.
- Hints inside a hovered or selected row stay readable, a transition length
  that doesn't parse says why it reverted, VoiceOver hears the length a
  mistyped scene length kept, and the preview is a named landmark. See
  `docs/accessibility.md`.
- A dialog taller than the window scrolls instead of cutting off its buttons.
- The Settings window resizes, so larger text has room.
- Option previews no longer flash an empty card on hover.
- An arrow key sent as an old Mac control code, as some remote-control apps
  do, moves the caret instead of typing a stray character.
- An export whose device screen video can't be prepared now stops and names
  the clip, instead of finishing with a black or frozen screen. A clip that
  failed earlier is tried once more when the next export starts.

### Security

- Each window now holds only the Tauri permissions its own code uses, never
  the default set: no window can reach the menu or tray, and only the windows
  that announce changes can send events to the others.
- A pull request that adds an HTTP client crate now fails the dependency
  policy: the updater is the only code that fetches over HTTP.
- Signing a release now needs a second person's approval: whoever starts the
  release can't approve it. The one exception, an urgent security fix while
  the other reviewer can't be reached, is named in that release's notes and
  its advisory.
- A second reviewer is now asked to review every file where a trust decision
  lives: the Allow gate, the agent kit, git history, the Claude handoff, the
  bridge, live websites, the log, the window permissions and the stage worker.
- A shared folder's git can no longer run a program through Claude's own git
  commands. Hooks a folder arrives with move into `.git` on its first open and
  are listed before Claude starts. Where a folder's git settings name a program,
  or a hook is still there, Claude's git is turned off for that project, and
  checkpoints carry on through `./kb`.
- The app now keeps a log in every build, readable by your account alone:
  which projects and websites you allowed, packs imported, updates, and what
  your organisation's profile refused. It holds names and paths, never what is
  in your files, keeps three files of 1 MiB at most, and the app never sends it
  anywhere.
- Each release now ships a software bill of materials
  (`KookaburraCut-<version>.cdx.json`): every npm package and Rust crate built
  into the app, the sidecar's pinned sources, the beat model and the bundled
  fonts, images, models and scripts, attested on the DMG and the pkg, and the
  app binary carries its own Rust dependency list for
  `cargo audit bin`. Dependency licences and sources are now checked by policy
  in CI, and the release page carries this changelog's section for the version.
- `unsafe` Rust is denied except where a file or function allows it, and every
  unsafe block says why it is sound.
- CodeQL now scans the Python kit and scripts too, and `pnpm install` refuses a
  dependency that would run an install script until someone reviews it.
- `SECURITY.md` records why the app isn't App Sandboxed, and `docs/decisions.md`
  what would change that.
- Opening a shared project can no longer reach outside it. Its git history is
  left alone when `.git` holds a link, and trimming old footage no longer
  touches worktree records. Claude stays off when the app can't put its own
  `./kb` in place. `./kb assets restore` puts back only files in `assets/`
  from that batch's archive.
- A pack can no longer replace a library or the bridge folder with a project
  named `Themes`, `Templates`, `_bridge` or another workspace folder in any
  case, or replace a folder that isn't a project.
- In dev builds and terminal runs, scene code can no longer read files in your
  home folder through the dev server.
- Claude's requests to the app and the app's answers are now signed with a key
  only Kookaburra Cut and its `./kb` read, so a misled agent's file tools can no
  longer forge a capture, a check result or an export request, or replay an old
  one. A project whose tools predate this gets a one-line answer: open it in
  Kookaburra Cut once to update them.
- Agent files a shared folder hides under another spelling of their name, in a
  worktree folder git never made, or inside a folder moved aside earlier are
  now moved out before Claude starts. `./kb` refuses credential paths in any
  case, and Claude's own settings and the Claude app's folder too.
- Forget in Settings ▸ Allowed projects now forgets the websites that project
  allowed too, as deleting it or a pack landing in its folder already did.
- Each project now keeps its own website sign-ins, so a login made for one
  project's scene never shows in another. The website inspector gains Sign this
  project out, deleting or forgetting a project or a pack landing in its folder
  signs it out too, and Settings ▸ Website data still clears everything. The
  old shared profile is deleted on first launch, so sites you signed in to
  there ask you to sign in again.
- A project replaced while closed asks for Allow again, even in the same launch.
- A pack's trust screen lists every scene file it carries, whatever its folder
  is called, and a pack with two names a Mac would store as one is refused.
- Importing a pack over a project clears its Allow and website approvals before
  anything moves, whatever case the pack spells it in, so an open project never
  runs the pack's code unasked. Deleting a project clears its website approvals
  too.
- The import screens say backups are kept for a day, and a pack dated in the
  future no longer makes Replace the default.
- Scene code can no longer switch the editor's project, change the app's
  settings or hold Present's focus, and a gizmo commits only to the selected
  item.
- A link inside a project can no longer reach another folder the app can read.
- A new app icon is checked like any dropped image: only a workspace file, its
  real format read from its bytes, capped in size, and decoded before it lands as
  a plain PNG. A file that fails keeps the old icon.
- Edit with Claude now checks the project's saved history (git) as well as its
  folder, since Claude can pick files up from there. While the history holds
  Claude settings, instructions or tools that differ from the ones the app
  checked, Claude stays off and a sheet lists them; Save and Start Claude saves
  the checked files to the history first. Kookaburra Cut's own updated files are
  saved without asking; projects from earlier versions ask once after updating.
- A project folder replaced in Finder is checked as a new folder, so its
  `CLAUDE.md` and git hooks are reviewed again, and a `CLAUDE.md` changed
  outside the app is shown before Claude starts. A project you forget in
  Settings is checked as new on its next open.
- A workspace folder the app creates is now readable by your account alone.
  One that already exists keeps its permissions.
- The log now records each Edit with Claude handoff, each finished video or
  stills export, each pack export and where each one went, by name and path
  only.
- `rustix` moves to 1.1.6 (RUSTSEC-2026-0486), a dependency of the updater
  whose affected calls the app never makes, and the dependency audit now fails
  on an unsound crate anywhere in the graph, not only a direct one.
- `libz-sys` moves to 1.1.33 (RUSTSEC-2026-0544, a heap overflow in its
  bundled zlib's `gzwrite`). The Mac app was not affected: it links macOS's own
  zlib and only compresses and decompresses in memory, never through `gzwrite`.
- `chrono` is unmaintained (RUSTSEC-2026-0543), but only `trash`'s Linux and
  BSD backends use it and the Mac app never builds them, so both
  `osv-scanner.toml` files record it as ignored with the reason.
- kb checks an imported scene or a shell command in one pass, so text crafted
  to stall a check can no longer hold up an agent's work.

## [0.22.4] - 2026-11-10

### Fixed

- Present opens again: it no longer stays on "Opening" for every project.
- A long, high-resolution video plays in the editor and in Present instead of
  staying on "Preparing video". Pressing play prepares the rest of the clip in
  one pass, so a 51 second 4K clip is ready in under 20 seconds.

## [0.22.3] - 2026-11-09

### Fixed

- Scrubbing or playing quickly through a scene whose device moves no longer
  stops the preview with "The preview didn't start".

### Added

- Four managed preferences for fleets: `DisableAgentKit` (no agent files in
  projects and no agent bridge), `DisablePackExport`, `ExportsInProject` (no
  exports in Downloads) and `UpdateEndpoint` (update checks ask your own
  server). Settings shows a lock on each row they govern, and Settings ▸ Claude
  gains an Agent kit row. See `docs/mdm.md`.

### Security

- Checking an imported video's edit list no longer expands its sample table, so
  a crafted file of a few kilobytes can't make the app allocate hundreds of
  megabytes. Fuzzing found it.
- `anyhow` moves to 1.0.104 (RUSTSEC-2026-0190) and `webpki-root-certs` to
  1.0.11 (RUSTSEC-2026-0383, distrusted emSign roots). `glib` (RUSTSEC-2024-0429)
  and `proc-macro-error` (RUSTSEC-2024-0370) sit in the Linux GTK stack the Mac
  app never builds, and `src-tauri/osv-scanner.toml` records them as ignored
  with the reason.

## [0.22.2] - 2026-11-05

### Fixed

- Later on an update offer now means later: the update comes back at the next
  daily check instead of never, and an app left open still checks once a day.
- Settings and Export no longer ask macOS for the pack signing key when they
  open, so a Keychain prompt or a Deny can't break either window. macOS asks at
  most once, when you export a pack or rotate the key.

### Security

- The updater plugin moves to 2.14.1, clearing three advisories against `zip`
  4.6.1. That crate was a Windows-only dependency and never built into the Mac
  app.

## [0.22.1] - 2026-11-05

### Changed

- Transitions and comparisons export with about 410 MB less memory at 4K, so
  heavy films are less likely to hit macOS's memory limit mid-export.

### Security

- Releases build on a pinned toolchain (Rust, Node, pnpm and the sidecar's
  build tools), and every file in the signed app must match the build's own
  record before a release is drafted. Each release's `build-info.txt` says how
  it was built, covered by `SHA256SUMS` and the provenance attestation.

## [0.22.0] - 2026-11-03

### Added

- Whole folders of media import in one go, with a searchable brand library.
  Every still is checked on the way in, and colour profiles and EXIF turns
  bake to plain sRGB.
- A soundtrack can come from an MP4; only its audio is kept.
- Claude can map a song bar by bar, read a reference film, check a span of
  the film for flashes while designing, and split, renumber or import scenes.
- Launch primitives in the toolkit: beat lookups, screen fills and library 3D
  objects placed in scene code.

### Changed

- A new app icon with dark, clear and tinted modes, and new printed art for the
  README, update dialogs and installer.
- Terminal scenes are written, not recorded: type or paste a transcript (ANSI
  colours work) and the app bakes it. Existing snapshots stay as they are.
- A project's Claude kit restores itself when it goes missing, and Claude hears
  what you changed in the app.
- The release notes templates set each list beside the moving product.

### Removed

- The built-in Claude Code terminal and every shell the app could start. Edit
  with Claude opens your project in the Claude app, and Claude Code in your own
  terminal keeps working with the kit. This drops the daily Claude Code version
  check, and Present and the editor no longer run live terminal sessions.

### Fixed

- After a pack's keep both, scene code follows the renamed object, theme or
  brand.
- A scene stage that misses its start window recovers without a relaunch, and
  pack screens keep their actions in view with long lists.

### Security

- Scene code runs in an isolated worker, shut off from the network and the
  app's commands, and reads only its project, fonts and 3D objects.
- Website grants, folder picks and pack destinations are answered on native
  sheets, so a compromised window can show the question but never answer it.
- The app's data, caches and agent folders are private to your account and
  skipped by Spotlight; footage and exports stay out of project history.
- A shared folder can't run its own `kb`, steer the app's writes through links
  or configure the agent, and the agent's tools refuse credential files.
- Pack imports review what actually lands, from the signed file list, before
  Continue.

## [0.21.1] - 2026-10-29

### Added

- Releases are built, signed, notarised and verified on GitHub Actions from a
  signed tag, with provenance attestations and a `SHA256SUMS` file to check
  each download against (README, "Verify a download").
- Cuts can pin to the music, so transition and grid edits keep later cuts on
  the beat, and transitions into a comparison render both scenes.
- A portrait shot of an unfolded foldable is one click: screen media turns
  with the device, and floor shadows stay under a turned or folding device.
- Administrators can pin settings for a fleet through a configuration
  profile; managed rows show as locked with a one-line reason.

### Changed

- Updates install only forward: the app refuses an update whose signature is
  not bound to its version, and release notes from the update feed are no
  longer shown in the app.
- Each window gets only the native commands it uses, and project trust is a
  native sheet bound to the project's content.
- Content arriving with a project can no longer configure or instruct the
  agent, and `kb` cannot reach past the project without a person.

### Fixed

- Long device-heavy exports no longer grow the editor until WebKit reloads
  it; an export the editor loses is reported instead of hanging.
- Dismissing the first-run welcome saves update checks off; only Get started
  saves what the switch shows.

## [0.20.1] - 2026-10-23

### Fixed

- Opening a project again in the same session no longer shows a black
  preview or dark reflections.
- The Edit with Claude launcher opens by itself only on a new project's
  first open, not on every project switch after upgrading.
- Applying a brand writes BRAND.md only once the project saves, brand image
  imports never overwrite similarly named files, and packs without a brand
  open in older versions of the app.

## [0.20.0] - 2026-10-23

### Added

- Workspace brand packs: pick a brand for a project to bring in its
  guidelines, logos and images, colours, themes, fonts and gradients.
- An Edit with Claude button that hands the project to the Claude app.
- Four bundled typefaces: Instrument Serif, Jost, IBM Plex Sans and Fraunces.

### Changed

- A redesigned first-run welcome and new project wizard.
- A calm, readable lineup of built-in themes, with templates and presets
  moved onto it.

### Fixed

- Shader backgrounds render in their authored colours.

## [0.19.0] - 2026-10-19

### Added

- Stills export: a PDF handout or a zip of PNG images, one page per scene at
  its settled moment or at the stills you mark.
- Motion blur for the camera and for moving objects.
- Footage, camera moves and cuts can be timed to the soundtrack's beats.
- A Cancel button that stops an export or Verify run at any stage, without
  leaving a broken file or replacing the previous export.
- Claude Code can edit a project's videos like the in-app editor, even with
  the app closed: trims, cuts, speed changes, freeze frames, tap highlights
  and privacy masks.
- A motion toolkit for Claude Code scene authoring: shared motion helpers,
  measured device screens, text metrics and rooms.

### Changed

- Claude Code is a safer editor of your projects: its edits can no longer stop
  a project opening, the app never overwrites them, several agents can work at
  once, and it can check and look at renders.
- Claude Code's render checks and captures run several times faster on large
  projects.
- The pack Export window groups projects by their welcome-screen group, and
  every tab has a search field.
- The Background drill splits 3D and Animated fills into fixed bands that each
  scroll on their own, so presets stay in reach.
- Each project remembers its own preview aspect.

### Fixed

- Screen recordings with a variable frame rate, edit lists or P3 colour play
  as recorded.
- Transitions, comparisons and framed frames render with the canvas's colours,
  so text no longer shifts colour mid transition.
- Exports wait for outlined text (the neon look and whole-block blur-in) to
  draw before capturing a frame.
- Device screens no longer export black on the first frame of a fresh
  install's first export.

## [0.18.0] - 2026-10-04

### Added

- Privacy masks in the video editor: keyframed boxes that hide part of a
  recording with a solid fill, blur or pixelate, baked into the edit render.
- 39 world-space 3D backgrounds in six families (lines, painted, art history,
  deco, atmosphere and kinetic), each with nine colour presets and an optional
  Matching lighting toggle.

### Changed

- The embedded Claude Code terminal starts on Opus 5.5, which needs Claude
  Code 2.1.280 or later.
- Exports of scenes with built-in-lit devices run 2 to 3 times faster and use
  less memory, and light those devices the same on every frame.

### Fixed

- Editor tap highlights stay pinned to the video at any window size and render
  where the preview shows them. Taps placed earlier may need a drag.
- Exports and captures stop with a clear error when the GPU stalls, instead of
  encoding blank or stale frames.

## [0.17.0] - 2026-09-22

### Added

- iPhone Duo, a foldable device in Star White and Night Sky with separate
  media for its inside and outside screens.
- Fold controls: Closed, Flex, Book and Open presets, a fold angle you can
  keyframe, one-click Unfold and Fold, and Tent, Book upright and Back poses.
- Automatic screen power that hands over from the outside screen to the inside
  one as the device opens, with an option to keep both on.
- Start when opened, which plays the inside screen's video from the moment the
  device unfolds.
- A blur between screens while the device folds: the interface stays flat to
  the viewer as it softens and dims off the outside screen and clears across the
  inside one, with intensity, blur, darkening and switch angle controls.
- A Duo unfold scene preset.
- Before and after comparisons can change either screen of a foldable.

### Changed

- New video edits of variable frame rate recordings, such as Simulator screen
  recordings, start at 60 fps. Existing edits keep their saved rate.

### Fixed

- Landscape screen recordings that store a rotation flag now report their real
  width and height.
- Duplicating a scene keeps its device keyframes attached to the right devices.
- Video editor renders of variable frame rate recordings match the timeline
  length, with every cut and tap highlight on its own frame.
- An edit can no longer land in another project's scene, and two quick edits
  to one scene both keep.
- Settings survive a crash part way through saving.
- Pack publisher details display correctly, and a failed pack replacement
  names its backup folder.
- The in-app Verify check lays out each leg in the aspect it hashes.

## [0.16.0] - 2026-09-07

### Added

- Website scenes with interactive pages in the editor and Present, origin
  consent, and saved captures for deterministic export.
- Terminal scenes with live sessions in the editor and Present, styled
  snapshots for export, and commands that stay pre-typed until run.
- Editable templates, scene presets and themes, with a standalone theme editor.
- Library preview capture for templates and presets, including saved scene,
  time, aspect and cover selection, preserved through duplication and packs.
- Copy scenes from another project, including their documents and assets.
- A soundtrack mix drill with volume, start offset, fades and fade-out shapes.
- Screenshot stack placement controls.

### Changed

- Rebuild Add a scene with search, categories, app and personal presets, and
  insertion placement in one dialog.
- Align theme browsing with the scene library and show effective styles and
  motion in the theme editor.
- Open device screen images in the media editor as freeze-frame clips.
- Allow typed stage and overlay sizes beyond the slider range.
- Refresh bundled preset layouts, library images and dependencies.
- Remove Studio White's default floor and classify it as lighting-only.

### Fixed

- Expose embedded scene labels in the text inspector.
- Restore the project picker tab after closing a project.

## [0.15.1] - 2026-08-26

### Fixed

- The iPad Pro 13 now appears in the device catalogue. The 0.15.0 build was
  packaged without the iPad's 3D model, so the device it introduced was hidden
  from the pickers and any saved reference to it rendered as the Android
  handset.

## [0.15.0] - 2026-08-25

### Added

- Thirteen new shader transitions in a fourth material generation: ink bleed,
  flow morph, shockwave, glass sweep, rack focus, halftone, light sweep,
  shatter, pixel stretch, chroma split, datamosh, prism fold and spin blur,
  each with its own options.
- A declarative options schema on the transition catalogue: every transition's
  parameters (intensity, softness, focal point, blocks, steps, parallax,
  shapes) now render as labelled controls in the picker, including the
  previously hidden parameters on the existing thirteen types.
- Hovering a transition card plays that transition in the picker's live
  preview, so a click is no longer needed to see it.
- The picker groups its cards into four feel sections: dissolves and focus,
  wipes and reveals, motion, digital and bold.
- Devices cast their real shadow from one analytic projector that follows the
  true silhouette and pose, so lifts, spins and lid angles read correctly.
- Ten presentation shadow modes in one ordered picker, from Soft contact
  through to Wet floor, including a sun sweep that draws the outline and its
  swept copy as one hull fading down the screen diagonal.
- Device keyframes: pose deltas per device sit under the motion presets with
  their own Devices timeline lane, and a gizmo drag shapes the nearest key.
- The iPad Pro 13 joins the device catalogue as its first tablet, in Silver and
  Space Black, with preview cards, screen media and the analytic cast shadow.
- A Start delay in the device Screen group holds a screen video's first frame
  until the delay elapses, set in seconds and settable per comparison side.

### Changed

- The Left-right, Up-down and Depth device position sliders keep any typed
  value, in the device drill and in Arrange devices; the thumb pins at either
  end of the track rather than clamping the number.
- Presentation shadows stand down on staged floors, where the floor already
  receives the scene's own shadows.

### Fixed

- The transition drill stays open when a transition or option is applied;
  leaving is back, cancel or Escape.

## [0.14.0] - 2026-08-25

### Added

- A creative text motion pack: twenty in and out presets sampled per character
  or per word, among them orbit, slam, highlight wipe, word cycle, spotlight,
  converge and vapor, driven by new per-unit fields for rotation, stretch, mask
  clip, accent mix, SDF weight and chromatic echoes.
- Nine named text looks, themeable and settable per line: gradient, outline,
  neon, offset print, highlight block, frosted, arc, plus 3D glass and chrome.
- A Text style catalogue drill with a rendered preview card for every motion
  preset and look, a delay start, and a pinned delivery and timing footer.
- Size as a percentage on every typography element, reaching the counter, the
  brand lockup, chips and 3D text.

### Changed

- Project cards on the welcome screen open the shared context menu from the
  overflow button and on right click, with leading icons and a move to group
  glyph.
- Welcome search covers every project, with the rail following to All, and
  picking a group clears the query.

### Fixed

- Text drill copy fields write while you type: the preview follows each
  keystroke, the edit commits as one undo step, and Escape restores the copy as
  it was.
- Delete in the text drill removes the selected element rather than the group.
  The last element takes its emptied group with it and closes the drill.

## [0.13.0] - 2026-08-24

### Added

- A redesigned Scene inspector: a full-height, content-first surface with
  stacked navigation, first-click selection on the canvas, and first-class
  editing for images, devices, lighting, comparisons and objects. Ordered copy,
  styles, icons and motion live in managed Text groups, and frame chrome is
  separated from scene content.
- Twenty-four new themes across professional, expressive, digital-asset and
  finance categories, browsable by category with search, Recent and My themes,
  keyboard navigation and lazy previews. Four bundled fonts and two static
  backdrops come with them.
- Twelve app-update templates, backed by a sample art pack so every device
  screen shows believable UI, plus rendered card art in the picker that cycles
  on hover.
- Phone and Phone Landscape aspects, with the iPhone 17 Pro panel at its native
  1206x2622.
- Still images in the video editor as two second freeze clips, and one scene
  media family with authored Stage, Overlay and Window hosts, drag gizmos,
  window chrome on any host and several videos in a scene.
- A scene manager that deletes a whole selection, a Delete unused sheet that
  clears unreferenced assets, a colour picker with a foldable spectrum,
  ninety-six presets, a native eyedropper and the project's own colours, and
  scene lengths in minutes and seconds.
- A keyed divider angle for comparison scenes: keys are authored in the
  timeline lane, then refined by a slider and an angle field that edit the key
  nearest the playhead. Grip styles, a hex divider colour and tints come with
  them, and Before/After selectors move inside Device, Theme, Background and
  Lighting.
- Devices are offered by what the build carries, and the After side gains its
  own staging, finish, shadow and Edit video.

### Changed

- The comparison divider rides through transitions instead of standing down, so
  a comparison stays whole as one scene blends into the next.
- Space commits and plays from numeric, hex and slider fields, header trash
  icons lose their confirm step, and Delete removes the selected content.
- The media picker preview opens inside the inspector, with chevrons and arrow
  keys stepping the grid, and the Content header takes an accent-filled Add
  button distinct from the per-type add icons.
- Copy to project is an inspector drill with snapshot cards, and duplicate
  names warn as you type.
- Terminal autoruns queue on FIFO tickets, take their own dev port and launch
  without stealing focus, so they sit beside an interactive session instead of
  fighting it.

### Fixed

- Adding or reordering scenes no longer strands a device over a title scene.
  Scene document edits address the written file rather than an index captured
  before the write, and duplicating mints fresh ids.
- A file used both as a device screen and as an image backdrop is no longer
  flipped upside down by mount order.
- Gizmos track a framed scene's cutout viewport, and a transparent panel with a
  shaped cutout composes through it.
- The media browser toolbar wraps rather than clipping a control, and its bulk
  sweep collapses into an overflow menu where the bar is narrow.
- Chart lines and areas trim at the value axis bounds, scene rows stand down
  while their rename field is live, and the compare pane letterboxes beside the
  preview instead of covering the controls.

## [0.12.0] - 2026-08-07

### Added

- One gizmo system for the stage. Objects, devices and staged charts take 3D
  handles; text, hero charts and decorations take a 2D layer with move, corner
  resize, rotate and alignment guides. Sections outline on hover and select on
  a canvas click, and the camera tools stand down over a handle, with cmd,
  ctrl or option to keep the camera instead. Text blocks gain a rotation.
- A template browser built to scale past a hundred templates: a category rail
  with live counts, search, a safe or bold tier chip and hover-cycled preview
  cards, with Blank pinned first.
- Ten chart colour schemes, a per-chart font with a project-wide default, and
  value labels that nudge up or down and can sit on a coloured chip.
- Gradient, image and transparent fills for overlay panels, and text
  decorations with their own colour, face, font and line spacing.
- A plain-English warning before the camera switches to Free mode, with Cancel
  and a "Don't show this again" tick.

### Changed

- Live captures and scene thumbnails render in a hidden background window, so
  a terminal capture or a wizard's thumbnail grid never seizes the editor's
  canvas, playhead or selection. Thumbnails fill in as they land, and stand
  down during playback and exports.
- Adding a keyframe selects the new diamond and scrubs onto it, from every add
  path and on every timeline lane.
- Edit data leads the chart's Graph tab, and scaffolded decorations no longer
  seed a starter chip.
- The app ships lighter: dev-only spikes and preview labs left the bundled
  project tree, taking it from 19 MB to 8.9 MB.

### Fixed

- Duplicating a scene no longer cross-wires text between scenes. Scene identity
  comes from the manifest file rather than the id inside the scene source, ids
  are minted unique, and projects carrying duplicates heal themselves on load.
- Billboarded 3D chart labels render again, and 3D bar value labels anchor off
  the mark end.
- Image posters keep their alpha, titles recentre under a header icon, and
  wrapped bullet lines hang under their text.

## [0.11.0] - 2026-08-06

### Added

- Charts. Eight types (column, bar, line, area, their stacked variants and
  pie) render in 2D or lit 3D, as a hero scene, staged beside a device or in
  an overlay panel. Twelve appearance presets and nineteen build-in
  animations, colours drawn from the theme, data edited in the app or
  imported from CSV, and data changes keyframed on their own timeline lane
  so one chart can morph through several readings.
- Depth of field. Focus distance, range and blur strength are animatable
  camera pose fields in both camera modes, with autofocus holding the aimed
  subject sharp. Seven blur styles: plain depth, tilt-shift, soft diffusion,
  radial burst, directional swipe, split diopter and an anamorphic bokeh
  squeeze. Transitions and comparison sides carry their own focus.
- A beat lane above the timeline for projects with a soundtrack: waveform,
  beat grid and detected key moments, with a right-click to drop a camera
  keyframe on a beat or sync a whole scene's camera to the music. Markers can
  be dragged and travel with the project. It guides authoring only, and the
  export path never reads it.
- Line spacing sliders for titles and subtitles, and multi-line titles that
  cascade from measured heights instead of a fixed step.

### Changed

- New scenes inherit the last background applied everywhere, and device
  scene kinds scaffold with closer camera poses.
- The inspector follows the playhead: the open drill stays open and its text
  stays current as scenes change.

### Fixed

- The four opaque scene3d backgrounds render again. Their backing quad was
  painting over every opaque look, because render order was stamped on the
  group rather than on the renderables inside it.
- Cmd-Z reaches the app's undo unless a field is mid-edit, success toasts
  dismiss themselves, and clicking a timeline menu no longer scrubs.

## [0.10.0] - 2026-08-02

### Added

- Neighbouring animations share one draggable keyframe: the lane draws a
  single diamond per junction, so moving it retimes both sides at once.
  Legacy animations with a gap between them show two keyframes until they
  are dragged together.
- Keyframe and segment menus to duplicate an animation, add a keyframe at
  the clicked point, resize it to an exact duration or delete it and merge
  the gap, with a playhead-aware "+ Animation".
- An optional Detailed view that swaps the diamonds for narrow lines, with
  a minimum length derived from the strip's pixel width.

### Changed

- Both timelines span the full window width, and the whole timeline dock
  scrubs, not just the strip.
- Scenes shorter than 8% of the strip are floored so they stay selectable,
  with scrubbing mapped piecewise so the playhead still tracks the pointer.
- The easing panel is rebuilt with a title, grouped options and curve
  icons, opened from the keyframe menu.
- The scene inspector's Camera section is now Animations, with mode icons.
- Deleting the last animation freezes the framing where it was.

### Fixed

- Text renders again on macOS 27. Its Metal compiler rejects the code ANGLE
  generates for `inout` parameters bound to hoisted globals, so troika's
  derived text material never linked and every text mesh was invisible in
  both preview and export.

## [0.9.0] - 2026-07-31

### Added

- Before/after comparison scenes. One scene renders as two sides and
  composites under an animatable mask (linear at any angle, circle,
  radial or blend), with a divider line, grip and label chips drawn
  from theme tokens. The divider gets its own timeline lane with eased
  keys and four motion presets, and the after side can carry its own
  media, theme, background and lighting through a Before/After pill in
  the inspector.
- Multi-device scenes. Stage two to four devices with six layout
  presets, resolved per aspect, and a Position drill covering gap and
  per-device position, rotation, scale and grounding. The comparison
  kind scaffolds each device with its own screen media.
- Staged 3D objects. Any scene can stage objects from a library with a
  CC0 starter set and GLB import, beside-device presets and a
  preview-only drag gizmo.
- A reference pane in the video editor: match two recordings side by
  side with scrub lock, swap, frame nudge that bakes as a trim, sync
  markers and a ghost overlay.
- Welcome screen project groups, and search docked beside the wordmark
  with Cmd+F to focus it.
- Copy scenes into another project with their assets, and a
  project-wide font override.
- Video window placement sliders, and a Window recording toggle that
  crops the margins and corner radius off a raw macOS window capture,
  set automatically when a capture is detected.
- An Image scene kind, a wired Blank template and a header-icon image
  picker.
- A capture bridge so the embedded terminal can see rendered frames in
  the packaged app.

### Changed

- The video window floats over the scene's own background: the backing
  stage is gone, and wizard-created titled scenes place the window to
  fit the text.
- Media lists order by date added, file drops import while pickers are
  open, and picker grids scroll three across under a pinned toolbar.
- Media cards gain Copy path, Show in Finder and delete from library.
- Overlays take a full-panel shape, panel text styles, and a default
  colour that follows the visible backdrop.
- Lighting sliders are labelled, light types carry icons, lighting
  presets show baked thumbnails, and the Render row sits under
  Playback options.
- Show in Finder reveals exports that land in Downloads.
- Change device applies to every staged device by default.

### Fixed

- Edit video re-points the device actually being edited, not always
  the first.
- 3D backgrounds no longer sort in front of scene content at oblique
  camera angles.
- Overlay bullets wrap from measured text, so the space reserved and
  the space drawn agree.
- Device rows in the inspector target the selected device, fixing a
  latent bug when removing the first one.

## [0.8.0] - 2026-07-29

### Added

- 3D backgrounds. A new background type built from real world-space
  geometry, so it moves with the scene camera instead of sitting flat
  behind everything. Ten looks: Grid plain, Grid shell, Grid hall,
  Contour field, Drift slabs, Orb field, Halo rings, Skyline prisms,
  Point swell and Dust drift, each with nine colour presets, its own
  sliders, and any 2D background as the backing behind it.
- Four animated grid backgrounds: Dot grid, Graph grid, Horizon grid
  and Hex grid, with thirty-six presets between them.
- A live Theme preset for animated backgrounds. Colours come from the
  active theme's tokens as the scene renders, so the fill follows a
  theme switch instead of going stale.
- Any scene can take an overlay. Add overlay sits in the inspector until
  one exists, then opens the full drill, and Show on this scene hides an
  overlay while keeping its styling.
- Overlay panels lay their title and subtitle out from measured text, so
  the space reserved and the space drawn always agree: no phantom gaps,
  no overlap. Cutout presets scaffold a flat panel over a lifted scene
  clear, and bullets can be typed in the create wizard.
- Device-only scenes scaffold centred and dominant, resting on a staged
  floor with real map shadows, or floating with a soft blob shadow.
- The terminal panel flags a new version of Claude Code and updates it
  in place, with a Run diagnostics button on failed sessions.

### Changed

- Exports read General, then Studio, then the platform groups, and the
  General and Studio presets cover every aspect the engine supports.
  App-triggered exports now land in ~/Downloads by default.
- The Scene tab reads in divided sections: what the scene has, what can
  be added, then its settings. Change video and Edit video sit together,
  and Clear text is one click.
- Picking a theme card applies it straight away in both pickers.
- Picking an Animated, Gradient, Image or Video background clears the
  scene's stage backdrop in the same undoable step.
- Adding or duplicating a scene lands the playhead inside the new scene
  rather than on its entry transition, and right-clicking anywhere in
  the playback bar opens the menu for the scene under the pointer.
- Background previews follow the project's theme: a light project sees
  light clips, preset tiles lead with the theme's mode, and clicking a
  card applies exactly what the card shows.
- Dark presets across the shader packs are brighter, and every light
  preset is softened so text still leads.
- First run creates ~/Kookaburra Cut without asking. Settings is now the
  one place that location changes, with a one-click reset to the default.

### Fixed

- Importing a pack that carries a font no longer fails on a workspace
  that has never pinned one.
- Pack imports name what actually went wrong. A write failure no longer
  reads as an unreadable pack, one bad font no longer condemns the rest,
  and a font written before a failure is indexed instead of orphaned.

## [0.7.0] - 2026-07-27

### Added

- Packs. Export projects, themes, fonts, 3D objects, gradients, export
  presets and screenshots as one signed .kbpack file, and import someone
  else's through a trust, contents and conflicts flow. Double-click a
  pack or drop it onto the app.
- Camera rigs: free-flight camera poses alongside orbit, with depth
  bands, rig presets and shot continuity between scenes.
- Scene lighting. A sun, free lights in world, camera or subject space,
  emissive light fixtures, HDRI environments, lighting keyframes,
  presets and tone-mapping controls, per scene.
- Three new aspect ratios: 5:4, 3:2 and 2:3.
- Twelve scene presets in a leaner create flow.
- Video editor: clips can be spliced at the playhead, and freeze frames
  resize after placing.
- Scenes are placed with a draggable insert strip instead of a dialog.
- Tap highlights remember their settings per project and add a 6x speed.
- Inspector shortcuts for editing video, transitions and duplication.

### Changed

- The media pickers share the one library view everywhere.
- Video window presets are polished and inspector rows align.
- Shortening a scene clamps cleanly at either edge, and the editor
  chrome flips sides mid-transition.
- New scenes default to a 600 ms crossfade; project settings are tidier.
- Edit in Claude Code moves from Cmd+E to Opt+Cmd+E, freeing Cmd+E for
  Export Video.

### Fixed

- Exports use far less memory on long projects.
- Animated backgrounds hold their exact colours through transitions.
- A missing image asset degrades to a placeholder instead of failing
  the render.
- Project manifests that list the same scene file twice are refused.

## [0.6.0] - 2026-07-24

### Added

- Video editor: S and F keyboard shortcuts for Split and Freeze.
- Video editor: tap highlights for screen recordings. Arm the Tap tool
  (T), click the preview to place a soft glow dot at the playhead, drag
  its marker to reposition, right-click to retime or delete; Render to
  project composites the animation into the flattened video.
- A letterbox fit option for video backgrounds: show the whole frame
  instead of cropping to fill.
- Plain text scenes render their header icon above the headline, the
  same field overlays already show.

### Changed

- The inspector is restructured into compact drill-in menus.
- Number inputs drag to scrub, with a live camera preview and a single
  undo step per drag.

## [0.5.0] - 2026-07-23

### Added

- Scene overlays: a camera-locked panel with a shaped cutout the scene
  renders through, like a slide deck. Titles, bullets, a status chip, a
  header icon and decorations, all editable in the inspector with a
  drag, resize and rotate gizmo in the preview.
- The video window scene primitive: a screen recording as a floating
  rounded window over a colour, gradient or image backing stage, with
  real 3D parallax under the scene camera.
- A media library: browse the shared workspace pool from every picker,
  filtered by kind, with right-click menus throughout.
- An Android device in graphite, black and white.
- Sharing export presets (H.264 and H.265, 60 fps, up to native 4K).
- A loading overlay while an export prepares.

### Changed

- A device scene's length can follow its video automatically.

### Fixed

- Timeline rename and duration edits no longer shift the surrounding
  layout.
- Project app icons update immediately after a swap.

## [0.4.0] - 2026-07-21

### Added

- Layered screenshot stacks. Chain screen and text cards into a layered
  arrangement with a drill-in builder, four presets, an animation lane of
  its own and present-mode hold looping.
- A full-frame video scene kind in the new-scene wizard: the scene is a
  background video with no stage, and its length follows the video.
- A global screenshots folder (~/Kookaburra Cut/screenshots) with
  copy-on-use picking; new projects seed sample screenshots and an app
  icon.

### Fixed

- The MacBook Pro 16" device renders correctly again: readable keycaps
  with legends, solid speaker grilles and a brighter aluminium finish.
  Source builds regenerate the model with "pnpm assets:macbook-pro-16".
- Release DMG builds report the failing line instead of dying silently
  when a volume of the same name is already mounted.

## [0.3.0] - 2026-07-20

### Added

- Present mode. Play a project as a click-through slideshow in its own
  window, holding on each scene until you advance, with per-scene camera
  loops, a gentle device turntable and a straight video mode.
- Three new transitions (slice, dissolve and warp) and an optional feel
  control (smooth or snappy easing) per transition.
- Freeze frames. A toolbar button holds the frame under the playhead as
  its own clip, with an editable hold time.
- A scene manager: drill into a reorderable scene list with multi-select
  drag, duplicate and rename.
- A brand lockup primitive, a six-scene starter template arc and a
  project app icon picker.
- Per-text-element font, size and position overrides, and custom device
  tints via a colour picker.
- Camera centre guides with gentle snapping, and redesigned camera
  keyboard shortcuts.
- A playback quality picker (Balanced and Performance) and an opt-in
  fps slowdown badge.

### Changed

- A transition now belongs to the scene it plays at the end of, blending
  into the next; existing projects read identically through a legacy shim.
- The new-scene wizard shares text fields across scene kinds and shows
  preview stills; media pickers sort newest first.
- Preview playback is much smoother on media-heavy projects: playing
  clips bind a lightweight preview tier while exports keep the exact
  full-resolution path.

### Fixed

- The editor media list scrolls instead of squashing, and button labels
  no longer wrap onto two lines.

## [0.2.0] - 2026-07-17

### Added

- Opt-in auto-update. Turn on "Check for updates on launch" in Settings and
  the app checks GitHub for new releases and installs them in one click.
- Hardware video acceleration via VideoToolbox. Media, editing and clip prep
  are hardware-accelerated by default (toggle in Settings), and hardware
  fast-draft export lanes are available for H.264, HEVC and ProRes.
  Deterministic exports still use the software path, so Verify is unaffected.

### Changed

- Device motion is now opt-in for new device scenes.

### Fixed

- Terminal-triggered runs now resolve the packaged app binary from
  Info.plist rather than assuming its name.
- The packaged app now reads bundled project assets from its own resources
  rather than a dev checkout on the same machine, so device screen videos
  export correctly instead of a placeholder.

## [0.1.0] - 2026-07-16

First public source release.

- Build video projects as folders of scenes, authored in React with a small
  toolkit of primitives: animated text, counters, image cards, video clips,
  3D devices and staging.
- Ten built-in themes cover colour, typography, lighting, staging and
  text-motion defaults, and can be applied per project or per scene.
- Real 3D device mockups play your video or image assets on their screen,
  with per-scene camera moves.
- A pack of transitions — crossfade, blur, push, zoom, whip, luma, glitch and
  more — with a live-preview picker for choosing and tuning them.
- One soundtrack per project, mixed sample-exact with the video and faded out
  automatically at the end.
- Export to platform-ready presets — Meta, TikTok, YouTube, LinkedIn, X,
  Reddit, Telegram, CTV, web, or a ProRes master — with size estimates and
  loudness targeting, alongside a plain default export.
- Every export is deterministic: exporting the same project twice produces
  byte-identical video, provable with the in-app Verify ×2 check.
- Everything renders through a single canvas, stepped frame by frame on a
  manual clock, so text, graphics and 3D composite the same way every time.
- An embedded terminal runs Claude Code scoped to the open project, for
  authoring and editing scenes conversationally.
- Runs entirely on your Mac: no telemetry, no cloud, no account. The optional
  embedded Claude Code terminal is the one network exception, and only talks
  to Anthropic while you are using it.
- Ships as a native macOS app for Apple Silicon, built on Tauri.
