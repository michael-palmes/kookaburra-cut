/** Pure resolution of the postprocessing params, no three.js/React/clock reads, so it unit-tests in isolation (mirrors clipFrame.ts vs the three-heavy clips.ts); the compositor feeds the resolved config to the EffectComposer wrapper (engine/effects.ts), and keeping this pure is what lets preview and export agree by construction. See docs/determinism.md. */
import type { EffectsConfig, EffectsOverride } from "../theme/tokens";

/** The grain seed for a frame: the integer frame index recovered from the clock. The export loop steps `tMs = frame * 1000 / fps`, so `round(tMs/1000*fps)` returns exactly `frame` (rounding absorbs float error), making grain a pure function of the frame + pixel coords, identical run to run (never `time`/`Math.random`). */
export function grainSeed(globalMs: number, fps: number): number {
  return Math.round((globalMs / 1000) * fps);
}

/** The longest grain hold, in frames (one second). */
export const GRAIN_HOLD_MAX = 60;

/** The paper boil: a frame seed held for `hold` frames, so one grain pattern stays put that long (an integer division of the frame index); absent, or under 2, changes every frame. */
export function heldGrainSeed(seed: number, hold: number | undefined): number {
  const frames = hold === undefined ? 1 : Math.min(GRAIN_HOLD_MAX, Math.round(hold));
  return frames > 1 ? Math.floor(seed / frames) : seed;
}

/** The "amount" field of each effect, the one that at 0 turns the effect off; used to fade an effect that exists on only one side of a transition in/out, rather than popping it. */
const AMOUNT_KEY = {
  bloom: "intensity",
  vignette: "darkness",
  lut: "intensity",
  grain: "intensity",
  lens: "intensity",
} as const;

const EFFECT_KEYS = ["bloom", "vignette", "lut", "grain", "lens"] as const;

const lerp = (a: number, b: number, t: number): number => a + (b - a) * t;

/** Fields that count frames: a lerp would hold for a fraction of one, so they snap like strings. */
const SNAPPED_FIELDS = new Set(["hold"]);

/** Blend one effect present on A and/or B. Numeric fields lerp; string and frame-count fields snap at t≥0.5. */
function blendOneEffect(
  key: (typeof EFFECT_KEYS)[number],
  a: Record<string, unknown> | undefined,
  b: Record<string, unknown> | undefined,
  progress: number,
): Record<string, unknown> | undefined {
  if (a && b) {
    const out: Record<string, unknown> = {};
    for (const f of Object.keys(a)) {
      const av = a[f];
      const bv = b[f];
      out[f] =
        typeof av === "number" && typeof bv === "number" && !SNAPPED_FIELDS.has(f)
          ? lerp(av, bv, progress)
          : progress >= 0.5
            ? bv
            : av;
    }
    return out;
  }
  const amount = AMOUNT_KEY[key];
  const level = (e: Record<string, unknown>): number =>
    typeof e[amount] === "number" ? e[amount] : 0;
  if (a) return { ...a, [amount]: lerp(level(a), 0, progress) };
  if (b) return { ...b, [amount]: lerp(0, level(b), progress) };
  return undefined;
}

/** Interpolates two resolved effect stacks across a cross-scene transition (`progress` 0->1). Shared effects lerp field-by-field; an effect on only one side fades its amount to/from 0 so it doesn't pop at the seam; non-numeric fields (a LUT url) snap at the midpoint since two 3D LUTs can't be blended. Pure, so effect frames stay a pure function of `t`. See docs/determinism.md. */
export function blendEffectParams(
  a: EffectsConfig,
  b: EffectsConfig,
  progress: number,
): EffectsConfig {
  const out: EffectsConfig = {};
  for (const k of EFFECT_KEYS) {
    const blended = blendOneEffect(
      k,
      a[k] as Record<string, unknown> | undefined,
      b[k] as Record<string, unknown> | undefined,
      progress,
    );
    if (blended !== undefined) out[k] = blended as never;
  }
  return out;
}

/** The base effect stack for a scene: a scene whose sidecar swaps the theme replaces the project-wide default wholesale with its own theme's stack (possibly empty, e.g. swapping to a plain theme turns effects off); manifest per-scene `effects` overrides still layer on top via `resolveEffectParams`. Scenes without a theme override use the project default. */
export function sceneBaseEffects(
  projectDefault: EffectsConfig,
  sceneDefaults: Record<number, EffectsConfig>,
  idx: number,
): EffectsConfig {
  return sceneDefaults[idx] ?? projectDefault;
}

/** Shallow-merge one effect's partial override onto its project default, returning a fresh object. */
function mergeEffect<T>(base: T | undefined, over: Partial<T> | undefined): T | undefined {
  if (!base && !over) return undefined;
  return { ...(base as object), ...(over as object) } as T;
}

/** Resolves the effect stack for a scene: the project-wide default (from the theme) with an optional per-scene override layered on top, field by field. An effect present in only one side survives; unspecified fields of an overridden effect keep the project default. Never mutates the inputs. */
export function resolveEffectParams(
  base: EffectsConfig,
  override?: EffectsOverride,
): EffectsConfig {
  if (!override) return { ...base };
  const out: EffectsConfig = { ...base };
  const keys = ["bloom", "vignette", "lut", "grain", "lens"] as const;
  for (const k of keys) {
    const merged = mergeEffect(base[k], override[k] as never);
    if (merged !== undefined) out[k] = merged as never;
  }
  return out;
}
