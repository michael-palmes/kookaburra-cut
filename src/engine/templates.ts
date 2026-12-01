import { createUserCatalogue, type LibraryItemInfo, listUserTemplates } from "./library";
import { watchLibraryDocuments } from "./libraryDocuments";
import { type LibraryPreviewPoint, parseLibraryPreviewPoint } from "./libraryPreviewPoint";
import { fsUrl } from "./media";
import { ledgerItems, type PreviewLedger, previewContentHash } from "./presets";
import {
  outgoingSceneTransitions,
  type ProjectManifest,
  rememberWorkspaceLibraryPath,
  WORKSPACE_PROJECT_PREFIX,
} from "./project";
import { buildSceneTimeline, timelineTotalMs } from "./sceneTimeline";

/** The template registry. A bundled project is a template iff it ships `projects/<slug>/template.json`, so spikes and preview labs self-exclude with no hand-maintained allowlist. The manifest carries only what cannot be derived: duration, scene count, aspects and the default theme come from the sibling `project.json`, which is the drift class this design exists to kill. Card art is globbed (not imported) so a template shipped before its previews degrades to a swatch instead of failing the build, the theme-preview precedent. Everything here is synchronous, so the picker has no metadata loading state. */

/** Newest manifest schema this build understands (newer files are ignored with a warning). Version 2 adds `bring`, `song`, `looks` and `preview.loop`. */
export const TEMPLATE_MANIFEST_VERSION = 2;

/** The fields only a version 2 manifest may carry. */
const V2_FIELDS = ["bring", "song", "looks"] as const;

/** Committed stills per template, in hover order. */
export const TEMPLATE_PREVIEW_COUNT = 4;

/** Capture width of a committed still or loop (16:9, so 640x360; the theme-preview size). */
export const TEMPLATE_PREVIEW_WIDTH = 640;

/** Frame rate of a committed card loop; `scripts/kookaburra-run.sh` encodes at the same rate. */
export const TEMPLATE_LOOP_FPS = 30;

/** Pinned first in every view, outside the category rail, and the picker's default selection. */
export const BLANK_TEMPLATE_ID = "blank";

/** The shipped categories, in rail order. */
export const TEMPLATE_CATEGORIES = [
  { id: "launch", label: "Launch" },
  { id: "feature", label: "Feature" },
  { id: "update", label: "Update" },
  { id: "proof", label: "Proof" },
  { id: "ai-developer", label: "AI & developer" },
] as const;

export type TemplateCategoryId = (typeof TEMPLATE_CATEGORIES)[number]["id"];

/** Version 1 category ids, read as their successors so older user templates and packs still load. */
export const TEMPLATE_CATEGORY_ALIASES: Readonly<Record<string, TemplateCategoryId>> = {
  "app-updates": "update",
  "product-launch": "launch",
  "marketing-social": "launch",
  presentations: "feature",
  "finance-crypto": "proof",
};

export const TEMPLATE_PERSONAS = ["marketer", "co-founder", "pm", "developer", "finance"] as const;
export type TemplatePersona = (typeof TEMPLATE_PERSONAS)[number];

/** Editing effort: `showcase` means impressive, but you will be editing camera keys. */
export const TEMPLATE_LEVELS = ["starter", "standard", "showcase"] as const;
export type TemplateLevel = (typeof TEMPLATE_LEVELS)[number];

/** Motion tier: restrained versus outside the box, and the one facet chip in v1. */
export const TEMPLATE_TIERS = ["safe", "bold"] as const;
export type TemplateTier = (typeof TEMPLATE_TIERS)[number];

export const TEMPLATE_STATUSES = ["stable", "beta"] as const;
export type TemplateStatus = (typeof TEMPLATE_STATUSES)[number];

/** Where the folder lives: the bundled tree, an imported pack, or the user's workspace. */
export const TEMPLATE_SOURCES = ["bundled", "pack", "user"] as const;
export type TemplateSource = (typeof TEMPLATE_SOURCES)[number];

/** Capability chips, verified against the sidecars by the validation suite so they cannot drift. */
export const TEMPLATE_USES = [
  "device",
  "chart",
  "overlay",
  "camera-rig",
  "layered-screenshot",
  "video-window",
  "compare",
  "objects",
  "text-motion",
  "background",
  "audio",
  "multi-device",
] as const;
export type TemplateUse = (typeof TEMPLATE_USES)[number];

/** Chip copy for the card's `uses` row. */
export const TEMPLATE_USE_LABELS: Record<TemplateUse, string> = {
  device: "Device",
  chart: "Chart",
  overlay: "Overlay",
  "camera-rig": "Camera rig",
  "layered-screenshot": "Layered screenshot",
  "video-window": "Video window",
  compare: "Compare",
  objects: "3D objects",
  "text-motion": "Text motion",
  background: "Background",
  audio: "Soundtrack",
  "multi-device": "Multi-device",
};

/** A capture point: a scene index (that scene's middle) or an explicit scene-local time. */
export type TemplatePreviewFrame = LibraryPreviewPoint;

/** The film window a card's motion loop shows: a start inside one scene, running on across cuts. */
export interface TemplatePreviewLoop {
  scene: number;
  atMs: number;
  durationMs: number;
}

/** The song chip: the bundled track `project.json`'s `audio` plays, on its tempo grid. */
export interface TemplateSong {
  title: string;
  bpm: number;
}

/** `projects/<slug>/template.json`. The folder name is the id, never restated here, and the file is never copied into a created project (`create_project` copies `scenes/` and `assets/` only). */
export interface TemplateManifest {
  version: number;
  name: string;
  /** May be empty: a project converted to a template gets its tagline in the details modal. */
  tagline: string;
  /** Absent only for `blank`, which pins above the rail instead of living in a category. */
  category?: TemplateCategoryId;
  tags: string[];
  personas: TemplatePersona[];
  level: TemplateLevel;
  tier: TemplateTier;
  storeLegal?: boolean;
  uses: TemplateUse[];
  /** Up to 3, shown in the selected template's detail strip. */
  highlights?: string[];
  /** Version 2: what the user brings to the film, in the order it asks for them. */
  bring?: string[];
  /** Version 2: present exactly when `project.json` carries `audio`. */
  song?: TemplateSong;
  /** Version 2: theme ids tested with this template, default first (`project.json`'s `themeId`). */
  looks?: string[];
  preview: { poster: number; frames: TemplatePreviewFrame[]; loop?: TemplatePreviewLoop };
  /** Within-category sort; ties break on name. */
  order: number;
  status: TemplateStatus;
  /** Reserved: only meaningful once packs carry templates. */
  minAppVersion?: string;
  /** Absent means bundled; the app stamps `user` on everything it writes into the workspace. */
  source?: TemplateSource;
}

/** 03's name for the same shape. */
export type TemplateDoc = TemplateManifest;

export interface TemplateManifestIssue {
  /** Dotted field path, empty for the document itself. */
  path: string;
  message: string;
}

export type TemplateManifestResult =
  | { success: true; data: TemplateManifest }
  | { success: false; error: { message: string; issues: TemplateManifestIssue[] } };

const KNOWN_FIELDS = new Set([
  "version",
  "name",
  "tagline",
  "category",
  "tags",
  "personas",
  "level",
  "tier",
  "storeLegal",
  "uses",
  "highlights",
  ...V2_FIELDS,
  "preview",
  "order",
  "status",
  "minAppVersion",
  "source",
]);

const CATEGORY_IDS: readonly string[] = TEMPLATE_CATEGORIES.map((c) => c.id);
const CATEGORY_ALIASES = new Map(Object.entries(TEMPLATE_CATEGORY_ALIASES));

/** The tempo range a song chip may claim, the one `sanitiseAudioMusic` allows a grid. */
const SONG_BPM_RANGE = [30, 300] as const;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isIndex(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0;
}

function stringArray(
  value: unknown,
  path: string,
  issues: TemplateManifestIssue[],
): string[] | undefined {
  if (value === undefined) return undefined;
  if (!Array.isArray(value)) {
    issues.push({ path, message: "must be an array of strings" });
    return undefined;
  }
  const out: string[] = [];
  value.forEach((item, i) => {
    if (typeof item === "string" && item.trim().length > 0) out.push(item);
    else issues.push({ path: `${path}[${i}]`, message: "must be a non-empty string" });
  });
  return out;
}

function enumArray<T extends string>(
  value: unknown,
  allowed: readonly T[],
  path: string,
  issues: TemplateManifestIssue[],
): T[] | undefined {
  const raw = stringArray(value, path, issues);
  if (raw === undefined) return undefined;
  const out: T[] = [];
  raw.forEach((item, i) => {
    if ((allowed as readonly string[]).includes(item)) out.push(item as T);
    else issues.push({ path: `${path}[${i}]`, message: `must be one of ${allowed.join(", ")}` });
  });
  return out;
}

function unknownKeys(
  value: Record<string, unknown>,
  known: readonly string[],
  path: string,
  issues: TemplateManifestIssue[],
): void {
  for (const key of Object.keys(value)) {
    if (!known.includes(key)) issues.push({ path: `${path}.${key}`, message: "unknown field" });
  }
}

function previewLoop(
  value: unknown,
  issues: TemplateManifestIssue[],
): TemplatePreviewLoop | undefined {
  if (!isRecord(value)) {
    issues.push({ path: "preview.loop", message: "must be { scene, atMs, durationMs }" });
    return undefined;
  }
  unknownKeys(value, ["scene", "atMs", "durationMs"], "preview.loop", issues);
  const { scene, atMs, durationMs } = value;
  const sceneOk = isIndex(scene);
  const startOk = typeof atMs === "number" && Number.isFinite(atMs) && atMs >= 0;
  const lengthOk = typeof durationMs === "number" && Number.isFinite(durationMs) && durationMs > 0;
  if (!sceneOk) issues.push({ path: "preview.loop.scene", message: "must be a scene index" });
  if (!startOk) issues.push({ path: "preview.loop.atMs", message: "must be ms >= 0" });
  if (!lengthOk) issues.push({ path: "preview.loop.durationMs", message: "must be ms > 0" });
  return sceneOk && startOk && lengthOk ? { scene, atMs, durationMs } : undefined;
}

function songField(value: unknown, issues: TemplateManifestIssue[]): TemplateSong | undefined {
  if (!isRecord(value)) {
    issues.push({ path: "song", message: "must be { title, bpm }" });
    return undefined;
  }
  unknownKeys(value, ["title", "bpm"], "song", issues);
  const { title, bpm } = value;
  const titleOk = typeof title === "string" && title.trim().length > 0;
  const [slowest, fastest] = SONG_BPM_RANGE;
  const bpmOk = typeof bpm === "number" && Number.isFinite(bpm) && bpm >= slowest && bpm <= fastest;
  if (!titleOk) issues.push({ path: "song.title", message: "must be a non-empty string" });
  if (!bpmOk) issues.push({ path: "song.bpm", message: `must be ${slowest} to ${fastest}` });
  return titleOk && bpmOk ? { title, bpm } : undefined;
}

function lookIds(value: unknown, issues: TemplateManifestIssue[]): string[] {
  if (value === undefined || (Array.isArray(value) && value.length === 0)) {
    issues.push({ path: "looks", message: "must list at least one theme id" });
    return [];
  }
  const looks = stringArray(value, "looks", issues) ?? [];
  const seen = new Set<string>();
  for (const id of looks) {
    if (seen.has(id)) issues.push({ path: "looks", message: `repeats ${id}` });
    seen.add(id);
  }
  return looks;
}

function categoryField(
  value: unknown,
  v2: boolean,
  issues: TemplateManifestIssue[],
): TemplateCategoryId | undefined {
  if (value === undefined) return undefined;
  if (typeof value === "string" && CATEGORY_IDS.includes(value)) {
    return value as TemplateCategoryId;
  }
  const alias = typeof value === "string" && !v2 ? CATEGORY_ALIASES.get(value) : undefined;
  if (alias) return alias;
  issues.push({ path: "category", message: `must be one of ${CATEGORY_IDS.join(", ")}` });
  return undefined;
}

function previewFrames(value: unknown, issues: TemplateManifestIssue[]): TemplatePreviewFrame[] {
  if (!Array.isArray(value)) {
    issues.push({ path: "preview.frames", message: "must be an array" });
    return [];
  }
  if (value.length !== TEMPLATE_PREVIEW_COUNT) {
    issues.push({
      path: "preview.frames",
      message: `must hold exactly ${TEMPLATE_PREVIEW_COUNT} capture points`,
    });
  }
  const out: TemplatePreviewFrame[] = [];
  value.forEach((item, i) => {
    const parsed = parseLibraryPreviewPoint(item);
    if (parsed !== null) {
      out.push(parsed);
      return;
    }
    issues.push({
      path: `preview.frames[${i}]`,
      message: "must be a scene index or { scene, atMs }",
    });
  });
  return out;
}

function validateManifest(raw: unknown): TemplateManifestResult {
  const issues: TemplateManifestIssue[] = [];
  if (!isRecord(raw)) {
    return {
      success: false,
      error: { message: "not an object", issues: [{ path: "", message: "not an object" }] },
    };
  }
  for (const key of Object.keys(raw)) {
    if (!KNOWN_FIELDS.has(key)) issues.push({ path: key, message: "unknown field" });
  }

  if (typeof raw.version !== "number" || !Number.isInteger(raw.version) || raw.version < 1) {
    issues.push({ path: "version", message: "must be a whole number >= 1" });
  } else if (raw.version > TEMPLATE_MANIFEST_VERSION) {
    issues.push({
      path: "version",
      message: `version ${raw.version} is newer than this Kookaburra Cut understands`,
    });
  }
  const v2 = typeof raw.version === "number" && raw.version >= 2;
  if (!v2) {
    for (const key of V2_FIELDS) {
      if (raw[key] !== undefined) issues.push({ path: key, message: "needs version 2" });
    }
    if (isRecord(raw.preview) && raw.preview.loop !== undefined) {
      issues.push({ path: "preview.loop", message: "needs version 2" });
    }
  }
  if (typeof raw.name !== "string" || raw.name.trim().length === 0) {
    issues.push({ path: "name", message: "must be a non-empty string" });
  }
  if (typeof raw.tagline !== "string") {
    issues.push({ path: "tagline", message: "must be a string" });
  }
  const category = categoryField(raw.category, v2, issues);
  const tags = stringArray(raw.tags, "tags", issues) ?? [];
  const personas = enumArray(raw.personas, TEMPLATE_PERSONAS, "personas", issues) ?? [];
  if (!TEMPLATE_LEVELS.includes(raw.level as TemplateLevel)) {
    issues.push({ path: "level", message: `must be one of ${TEMPLATE_LEVELS.join(", ")}` });
  }
  if (!TEMPLATE_TIERS.includes(raw.tier as TemplateTier)) {
    issues.push({ path: "tier", message: `must be one of ${TEMPLATE_TIERS.join(", ")}` });
  }
  if (raw.storeLegal !== undefined && typeof raw.storeLegal !== "boolean") {
    issues.push({ path: "storeLegal", message: "must be a boolean" });
  }
  const uses = enumArray(raw.uses, TEMPLATE_USES, "uses", issues) ?? [];
  const highlights = stringArray(raw.highlights, "highlights", issues);
  if (highlights && highlights.length > 3) {
    issues.push({ path: "highlights", message: "holds at most 3 entries" });
  }
  let bring: string[] | undefined;
  let song: TemplateSong | undefined;
  let looks: string[] | undefined;
  if (v2) {
    if (raw.bring === undefined) {
      issues.push({ path: "bring", message: "must be an array of strings" });
    }
    bring = stringArray(raw.bring, "bring", issues) ?? [];
    song = raw.song === undefined ? undefined : songField(raw.song, issues);
    looks = lookIds(raw.looks, issues);
  }
  let preview: TemplateManifest["preview"] = { poster: 0, frames: [] };
  if (!isRecord(raw.preview)) {
    issues.push({ path: "preview", message: "must be an object" });
  } else {
    const posterOk = isIndex(raw.preview.poster) && raw.preview.poster < TEMPLATE_PREVIEW_COUNT;
    if (!posterOk) {
      issues.push({
        path: "preview.poster",
        message: `must be a still slot, 0 to ${TEMPLATE_PREVIEW_COUNT - 1}`,
      });
    }
    preview = {
      poster: posterOk ? (raw.preview.poster as number) : 0,
      frames: previewFrames(raw.preview.frames, issues),
    };
    if (v2 && raw.preview.loop !== undefined) {
      const loop = previewLoop(raw.preview.loop, issues);
      if (loop) preview.loop = loop;
    }
  }
  if (typeof raw.order !== "number" || !Number.isFinite(raw.order)) {
    issues.push({ path: "order", message: "must be a finite number" });
  }
  if (!TEMPLATE_STATUSES.includes(raw.status as TemplateStatus)) {
    issues.push({ path: "status", message: `must be one of ${TEMPLATE_STATUSES.join(", ")}` });
  }
  if (raw.minAppVersion !== undefined && typeof raw.minAppVersion !== "string") {
    issues.push({ path: "minAppVersion", message: "must be a string" });
  }
  if (raw.source !== undefined && !TEMPLATE_SOURCES.includes(raw.source as TemplateSource)) {
    issues.push({ path: "source", message: `must be one of ${TEMPLATE_SOURCES.join(", ")}` });
  }

  if (issues.length > 0) {
    const message = issues.map((i) => (i.path ? `${i.path}: ${i.message}` : i.message)).join("; ");
    return { success: false, error: { message, issues } };
  }
  const manifest: TemplateManifest = {
    version: raw.version as number,
    name: raw.name as string,
    tagline: raw.tagline as string,
    tags,
    personas,
    level: raw.level as TemplateLevel,
    tier: raw.tier as TemplateTier,
    uses,
    preview,
    order: raw.order as number,
    status: raw.status as TemplateStatus,
  };
  if (category !== undefined) manifest.category = category;
  if (raw.storeLegal !== undefined) manifest.storeLegal = raw.storeLegal as boolean;
  if (highlights) manifest.highlights = highlights;
  if (bring) manifest.bring = bring;
  if (song) manifest.song = song;
  if (looks) manifest.looks = looks;
  if (raw.minAppVersion !== undefined) manifest.minAppVersion = raw.minAppVersion as string;
  if (raw.source !== undefined) manifest.source = raw.source as TemplateSource;
  return { success: true, data: manifest };
}

/** The manifest validator, shaped like a schema object so call sites read the same either way: `parse` throws with every issue named, `safeParse` returns them. Unknown fields are an issue, not stripped: hand-authoring 30-plus manifests makes a typo the main failure mode, and a silently-dropped `catagory` is exactly what the validation suite exists to catch. */
export const templateManifestSchema = {
  parse(raw: unknown, source = "template.json"): TemplateManifest {
    const result = validateManifest(raw);
    if (!result.success) throw new Error(`${source}: ${result.error.message}`);
    return result.data;
  },
  safeParse(raw: unknown, _source = "template.json"): TemplateManifestResult {
    return validateManifest(raw);
  },
};

// Vite resolves project globs from the repo root. Manifests are a few hundred bytes each, so eager costs nothing and buys a synchronous registry.
const templateGlob = import.meta.glob<unknown>("/projects/*/template.json", {
  eager: true,
  import: "default",
});
const projectGlob = import.meta.glob<ProjectManifest>("/projects/*/project.json", {
  eager: true,
  import: "default",
});
// Committed card art as fingerprinted URLs; a glob (not explicit imports) so a template shipped before its previews degrades to the swatch placeholder instead of failing the build.
const previewGlob = import.meta.glob<string>("../assets/template-previews/*.jpg", {
  query: "?url",
  import: "default",
  eager: true,
});
const localPreviewGlob = import.meta.glob<string>("/projects/*/previews/*.{png,jpg}", {
  query: "?url",
  import: "default",
  eager: true,
});
const posterGlob = import.meta.glob<string>("/projects/*/poster.{png,jpg}", {
  query: "?url",
  import: "default",
  eager: true,
});
const loopGlob = import.meta.glob<string>("../assets/template-previews/*-loop.mp4", {
  query: "?url",
  import: "default",
  eager: true,
});

/** The committed six-second card loop for a bundled template, or null (the card keeps its stills). */
export function bundledTemplateLoop(templateId: string): string | null {
  return loopGlob[`../assets/template-previews/${templateId}-loop.mp4`] ?? null;
}

/** The committed preview URLs for a template, all 4 in hover order, or null. */
export function bundledTemplatePreviews(templateId: string): (string | null)[] | null {
  const urls: (string | null)[] = [];
  for (let i = 1; i <= TEMPLATE_PREVIEW_COUNT; i++) {
    const url =
      localPreviewGlob[`/projects/${templateId}/previews/${i}.png`] ??
      localPreviewGlob[`/projects/${templateId}/previews/${i}.jpg`] ??
      previewGlob[`../assets/template-previews/${templateId}-${i}.jpg`] ??
      posterGlob[`/projects/${templateId}/poster.png`] ??
      posterGlob[`/projects/${templateId}/poster.jpg`] ??
      null;
    urls.push(url);
  }
  return urls.some(Boolean) ? urls : null;
}

// Dev-only staleness, the preset catalogue's ledger one tree over (src/engine/presets.ts owns the hash and the contract); a release build folds both globs away.
const sidecarGlob: Record<string, unknown> = import.meta.env.DEV
  ? import.meta.glob<unknown>("/projects/*/scenes/*.json", { eager: true, import: "default" })
  : {};
const ledgerGlob: Record<string, PreviewLedger> = import.meta.env.DEV
  ? import.meta.glob<PreviewLedger>("../assets/template-previews/*.json", {
      eager: true,
      import: "default",
    })
  : {};

const staleCache = new Map<string, boolean>();

/** Dev only: this bundled template's committed stills are older than its authored JSON. False in release, for a template with no art yet and for the user's own templates. */
export function isTemplatePreviewStale(slug: string): boolean {
  if (!import.meta.env.DEV) return false;
  const cached = staleCache.get(slug);
  if (cached !== undefined) return cached;
  const manifest = templateGlob[`/projects/${slug}/template.json`];
  const project = projectGlob[`/projects/${slug}/project.json`];
  if (!manifest || !project || !bundledTemplatePreviews(slug)) return false;
  const prefix = `/projects/${slug}/`;
  const docs: [string, unknown][] = [
    ["template.json", manifest],
    ["project.json", project],
  ];
  for (const [path, doc] of Object.entries(sidecarGlob)) {
    if (path.startsWith(`${prefix}scenes/`)) docs.push([path.slice(prefix.length), doc]);
  }
  const ledger = ledgerItems(ledgerGlob["../assets/template-previews/ledger.json"]);
  const stale = ledger[slug] !== previewContentHash(docs);
  staleCache.set(slug, stale);
  return stale;
}

/** One catalogue row: the authored manifest, flattened, plus everything derived from `project.json`. */
export interface TemplateEntry {
  /** Catalogue id, and the id `create_project` takes: the folder slug for bundled templates, `ws:<slug>` for the user's own. */
  id: string;
  /** The folder name, whichever tree it lives in. */
  slug: string;
  /** The project id that opens this template in the editor (`template:` / `ws-template:`). */
  projectId: string;
  source: TemplateSource;
  manifest: TemplateManifest;
  name: string;
  tagline: string;
  category: TemplateCategoryId | null;
  categoryLabel: string | null;
  tags: readonly string[];
  personas: readonly TemplatePersona[];
  level: TemplateLevel;
  tier: TemplateTier;
  storeLegal: boolean;
  uses: readonly TemplateUse[];
  highlights: readonly string[];
  /** What the user brings; empty before version 2. */
  bring: readonly string[];
  song: TemplateSong | null;
  /** Tested theme ids, default first; empty leaves the Look step on its own default. */
  looks: readonly string[];
  order: number;
  status: TemplateStatus;
  sceneCount: number;
  /** Timeline total, transition overlaps subtracted (the length the project actually exports). */
  durationMs: number;
  aspects: readonly string[];
  primaryAspect: string;
  themeId: string;
  /** The 4 committed stills in hover order, or null while the art doesn't exist yet. */
  previews: (string | null)[] | null;
  /** The card's motion loop, or null. */
  loop: string | null;
  /** Lowercased search index: name, tagline, tags, personas, category label, uses. */
  haystack: string;
}

export function templateCategoryLabel(id: TemplateCategoryId): string {
  return TEMPLATE_CATEGORIES.find((c) => c.id === id)?.label ?? id;
}

/** Card meta: seconds under a minute, `m:ss` above it. */
export function formatTemplateDuration(durationMs: number): string {
  const seconds = Math.max(0, Math.round(durationMs / 1000));
  if (seconds < 60) return `${seconds}s`;
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

function projectSlots(project: ProjectManifest) {
  const transitions = outgoingSceneTransitions(project);
  return buildSceneTimeline(
    (project.scenes ?? []).map((scene, i) => ({
      id: scene.file,
      durationMs: scene.durationMs,
      transition: transitions[i],
    })),
  );
}

function projectDurationMs(project: ProjectManifest): number {
  return timelineTotalMs(projectSlots(project));
}

/** A loop window in film time, or null when it starts outside its scene or runs past the end. */
export function templateLoopRange(
  project: ProjectManifest,
  loop: TemplatePreviewLoop,
): { startMs: number; endMs: number } | null {
  const slots = projectSlots(project);
  return loopRangeInSlots(slots, timelineTotalMs(slots), loop);
}

/** `templateLoopRange` over an already-built timeline, as a loaded project holds it. */
export function loopRangeInSlots(
  slots: readonly { startMs: number; durationMs: number }[],
  totalMs: number,
  loop: TemplatePreviewLoop,
): { startMs: number; endMs: number } | null {
  const slot = slots[loop.scene];
  if (!slot || loop.atMs >= slot.durationMs) return null;
  const startMs = slot.startMs + loop.atMs;
  const endMs = startMs + loop.durationMs;
  return endMs <= totalMs ? { startMs, endMs } : null;
}

/** Project times for a card loop at `TEMPLATE_LOOP_FPS`, start inclusive, end exclusive; unrounded, as `exportFrameTimeMs` steps, so clip frames advance evenly. */
export function templateLoopTimes(range: { startMs: number; endMs: number }): number[] {
  const times: number[] = [];
  const count = Math.round(((range.endMs - range.startMs) * TEMPLATE_LOOP_FPS) / 1000);
  for (let i = 0; i < count; i++) times.push(range.startMs + i * (1000 / TEMPLATE_LOOP_FPS));
  return times;
}

/** The editor project id for a catalogue id: `blank` → `template:blank`, `ws:mine` → `ws-template:mine`. */
export function templateProjectId(id: string): string {
  return id.startsWith(WORKSPACE_PROJECT_PREFIX)
    ? `ws-template:${id.slice(WORKSPACE_PROJECT_PREFIX.length)}`
    : `template:${id}`;
}

/** Everything the native listing already knows, so a user template doesn't re-derive it. */
export interface TemplateEntryOverrides {
  sceneCount?: number;
  durationMs?: number;
  previews?: (string | null)[] | null;
  loop?: string | null;
}

function toEntry(
  id: string,
  manifest: TemplateManifest,
  project: ProjectManifest,
  overrides: TemplateEntryOverrides = {},
): TemplateEntry {
  const isUser = id.startsWith(WORKSPACE_PROJECT_PREFIX);
  const slug = isUser ? id.slice(WORKSPACE_PROJECT_PREFIX.length) : id;
  const category = manifest.category ?? null;
  const categoryLabel = category ? templateCategoryLabel(category) : null;
  const aspects = project.formats ?? [];
  return {
    id,
    slug,
    projectId: templateProjectId(id),
    source: isUser ? "user" : (manifest.source ?? "bundled"),
    manifest,
    name: manifest.name,
    tagline: manifest.tagline,
    category,
    categoryLabel,
    tags: manifest.tags,
    personas: manifest.personas,
    level: manifest.level,
    tier: manifest.tier,
    storeLegal: manifest.storeLegal === true,
    uses: manifest.uses,
    highlights: manifest.highlights ?? [],
    bring: manifest.bring ?? [],
    song: manifest.song ?? null,
    looks: manifest.looks ?? [],
    order: manifest.order,
    status: manifest.status,
    sceneCount: overrides.sceneCount ?? (project.scenes ?? []).length,
    durationMs: overrides.durationMs ?? projectDurationMs(project),
    aspects,
    primaryAspect: aspects[0] ?? "16:9",
    themeId: project.themeId,
    previews: overrides.previews !== undefined ? overrides.previews : bundledTemplatePreviews(slug),
    loop: overrides.loop !== undefined ? overrides.loop : bundledTemplateLoop(slug),
    haystack: [
      manifest.name,
      manifest.tagline,
      ...manifest.tags,
      ...manifest.personas,
      categoryLabel ?? "",
      ...manifest.uses.map((use) => TEMPLATE_USE_LABELS[use]),
    ]
      .join(" ")
      .toLowerCase(),
  };
}

function categoryRank(category: TemplateCategoryId | null): number {
  if (!category) return TEMPLATE_CATEGORIES.length;
  const i = CATEGORY_IDS.indexOf(category);
  return i < 0 ? TEMPLATE_CATEGORIES.length : i;
}

function compareEntries(a: TemplateEntry, b: TemplateEntry): number {
  const aBlank = a.id === BLANK_TEMPLATE_ID;
  const bBlank = b.id === BLANK_TEMPLATE_ID;
  if (aBlank !== bBlank) return aBlank ? -1 : 1;
  const rank = categoryRank(a.category) - categoryRank(b.category);
  if (rank !== 0) return rank;
  const aBeta = a.status === "beta";
  const bBeta = b.status === "beta";
  if (aBeta !== bBeta) return aBeta ? 1 : -1;
  if (a.order !== b.order) return a.order - b.order;
  return a.name.localeCompare(b.name);
}

let catalogue: TemplateEntry[] | null = null;

function buildCatalogue(): TemplateEntry[] {
  const entries: TemplateEntry[] = [];
  for (const [path, raw] of Object.entries(templateGlob)) {
    const id = path.split("/")[2];
    const parsed = templateManifestSchema.safeParse(raw, `${id}/template.json`);
    if (!parsed.success) {
      console.warn(`[templates] ${id}/template.json ignored: ${parsed.error.message}`);
      continue;
    }
    const project = projectGlob[`/projects/${id}/project.json`];
    if (!project) {
      console.warn(`[templates] ${id} has a template.json but no project.json, ignored`);
      continue;
    }
    entries.push(toEntry(id, parsed.data, project));
  }
  return entries.sort(compareEntries);
}

/** The bundled catalogue in picker order, refreshed by content updates during development. */
export function listTemplates(): TemplateEntry[] {
  if (!catalogue) catalogue = buildCatalogue();
  return catalogue;
}

// ── The user's own templates ──────────────────────────────────────────────

function toUserEntry(info: LibraryItemInfo): TemplateEntry | null {
  const id = `${WORKSPACE_PROJECT_PREFIX}${info.slug}`;
  let manifest: TemplateManifest;
  let project: ProjectManifest;
  try {
    const parsed = templateManifestSchema.safeParse(
      JSON.parse(info.manifestJson),
      `${info.slug}/template.json`,
    );
    if (!parsed.success) {
      console.warn(`[templates] ${info.slug}/template.json ignored: ${parsed.error.message}`);
      return null;
    }
    manifest = { ...parsed.data, source: "user" };
    project = JSON.parse(info.projectJson) as ProjectManifest;
  } catch (e) {
    console.warn(`[templates] ${info.slug} ignored:`, e);
    return null;
  }
  // Cache the folder so the asset resolvers can route `ws-template:<slug>` synchronously.
  rememberWorkspaceLibraryPath(`ws-template:${info.slug}`, info.path);
  return toEntry(id, manifest, project, {
    sceneCount: info.sceneCount,
    durationMs: info.durationMs,
    previews: userTemplatePreviews(info),
    loop: null,
  });
}

export function userTemplatePreviews(info: LibraryItemInfo): (string | null)[] | null {
  const poster = info.posterPath
    ? `${fsUrl(info.posterPath)}?v=${info.posterModifiedAt ?? 0}`
    : null;
  if (!info.previewPaths?.some(Boolean)) return poster ? [poster] : null;
  return Array.from({ length: 4 }, (_, slot) => {
    const path = info.previewPaths?.[slot];
    return path ? `${fsUrl(path)}?v=${info.previewModifiedAt?.[slot] ?? 0}` : poster;
  });
}

const userTemplates = createUserCatalogue(listUserTemplates, toUserEntry, "templates");

/** The user's templates as the last refresh saw them; empty until `refreshUserTemplates` has run. */
export function listUserTemplateEntries(): TemplateEntry[] {
  return userTemplates.entries();
}

/** Re-read `~/Kookaburra Cut/templates/` and notify subscribers; call after any convert, edit or delete. */
export function refreshUserTemplates(): Promise<TemplateEntry[]> {
  return userTemplates.refresh();
}

/** Subscribe to workspace refreshes and bundled document updates. */
export function subscribeTemplates(listener: () => void): () => void {
  bundledListeners.add(listener);
  const unsubscribe = userTemplates.subscribe(listener);
  return () => {
    bundledListeners.delete(listener);
    unsubscribe();
  };
}

let merged: { version: number; entries: TemplateEntry[] } | null = null;
const bundledListeners = new Set<() => void>();
const editListeners = new Set<(projectId: string) => void>();

export function subscribeTemplateEdits(listener: (projectId: string) => void): () => void {
  editListeners.add(listener);
  return () => {
    editListeners.delete(listener);
  };
}

function notifyTemplateChange(): void {
  catalogue = null;
  merged = null;
  staleCache.clear();
  for (const listener of bundledListeners) listener();
}

export function updateBundledTemplateManifest(projectId: string, manifest: unknown): void {
  if (!projectId.startsWith("template:") || !templateManifestSchema.safeParse(manifest).success)
    return;
  templateGlob[`/projects/${projectId.slice(9)}/template.json`] = manifest;
  notifyTemplateChange();
}

export function updateBundledTemplatePreview(
  projectId: string,
  slot: number,
  path: string,
  mtimeMs: number | null,
): void {
  if (!projectId.startsWith("template:")) return;
  localPreviewGlob[`/projects/${projectId.slice(9)}/previews/${slot + 1}.png`] =
    `${fsUrl(path)}?v=${mtimeMs ?? 0}`;
  notifyTemplateChange();
}

watchLibraryDocuments(
  import.meta.hot,
  "projects",
  {
    "template.json": templateGlob,
    "project.json": projectGlob,
    scenes: sidecarGlob,
    previews: localPreviewGlob,
    "poster.png": posterGlob,
    "poster.jpg": posterGlob,
    assets: {},
  },
  (path) => {
    if (!path.includes("/previews/") && !/\/poster\.(png|jpg)$/.test(path))
      for (const listener of editListeners) listener(`template:${path.split("/")[2]}`);
    notifyTemplateChange();
  },
);

/** Bundled and user templates in one picker order. Synchronous by design: the bundled half is there on the first frame, the user half appears when its listing lands. The result is memoised per refresh, so it is safe as a `useSyncExternalStore` snapshot. */
export function listAllTemplates(): TemplateEntry[] {
  const version = userTemplates.version();
  if (!merged || merged.version !== version) {
    merged = {
      version,
      entries: [...listTemplates(), ...userTemplates.entries()].sort(compareEntries),
    };
  }
  return merged.entries;
}

export function findTemplate(id: string): TemplateEntry | undefined {
  return listAllTemplates().find((entry) => entry.id === id);
}

export interface TemplateFilter {
  /** Free text over the haystack; whitespace-separated terms all have to match. */
  query?: string;
  /** null/absent is the All row. */
  category?: TemplateCategoryId | null;
  /** null/absent is both tiers. */
  tier?: TemplateTier | null;
  /** null/absent is every source (the library's App templates / My templates split). */
  source?: TemplateSource | null;
}

/** The picker's filter, pure so it is testable without rendering. Blank ignores the category filter: it is pinned first in every view rather than living in a category, so a rail row must never hide it. */
export function searchTemplates(
  entries: readonly TemplateEntry[],
  filter: TemplateFilter = {},
): TemplateEntry[] {
  const terms = (filter.query ?? "").trim().toLowerCase().split(/\s+/).filter(Boolean);
  return entries.filter((entry) => {
    if (filter.source && entry.source !== filter.source) return false;
    if (filter.tier && entry.tier !== filter.tier) return false;
    if (filter.category && entry.category !== filter.category && entry.id !== BLANK_TEMPLATE_ID) {
      return false;
    }
    return terms.every((term) => entry.haystack.includes(term));
  });
}

export interface TemplateCounts {
  all: number;
  byCategory: Record<TemplateCategoryId, number>;
}

/** Rail counts, live against the current search and facets. Blank counts in All only, since it belongs to no category. */
export function templateCategoryCounts(
  entries: readonly TemplateEntry[],
  filter: Omit<TemplateFilter, "category"> = {},
): TemplateCounts {
  const byCategory = Object.fromEntries(TEMPLATE_CATEGORIES.map((c) => [c.id, 0])) as Record<
    TemplateCategoryId,
    number
  >;
  const matched = searchTemplates(entries, { ...filter, category: null });
  for (const entry of matched) {
    if (entry.category) byCategory[entry.category] += 1;
  }
  return { all: matched.length, byCategory };
}
