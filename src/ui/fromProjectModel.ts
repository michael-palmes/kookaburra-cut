import type { ProjectSceneListing, SceneListing } from "../engine/projectEdit";

export interface PickedSource {
  slug: string;
  name: string;
  listing: ProjectSceneListing;
  /** The open project's own theme id, undefined until its manifest has been read. */
  destThemeId: string | null | undefined;
  /** Manifest indices, in the order they were ticked. */
  picked: readonly number[];
}

/** Picks copy in the source project's order, whatever order they were ticked in. */
export function pickedInSourceOrder(source: PickedSource): SceneListing[] {
  const picked = new Set(source.picked);
  return source.listing.scenes.filter((scene) => picked.has(scene.index) && !scene.problem);
}

export function filterSceneListing(scenes: readonly SceneListing[], query: string): SceneListing[] {
  const q = query.trim().toLocaleLowerCase();
  if (!q) return [...scenes];
  return scenes.filter(
    (scene) =>
      scene.name.toLocaleLowerCase().includes(q) || scene.stem.toLocaleLowerCase().includes(q),
  );
}

/** A tick toggles one scene; a shift-tick fills the visible range from the last tick. Unsafe scenes never join. */
export function togglePick(
  picked: readonly number[],
  visible: readonly SceneListing[],
  index: number,
  range: boolean,
): number[] {
  const selectable = (scene: SceneListing | undefined) => !!scene && !scene.problem;
  const anchor = picked[picked.length - 1];
  if (range && anchor !== undefined) {
    const from = visible.findIndex((scene) => scene.index === anchor);
    const to = visible.findIndex((scene) => scene.index === index);
    if (from >= 0 && to >= 0) {
      const [lo, hi] = from < to ? [from, to] : [to, from];
      const span = visible
        .slice(lo, hi + 1)
        .filter(selectable)
        .map((scene) => scene.index);
      return [...picked.filter((i) => !span.includes(i)), ...span];
    }
  }
  if (picked.includes(index)) return picked.filter((i) => i !== index);
  return selectable(visible.find((scene) => scene.index === index))
    ? [...picked, index]
    : [...picked];
}

/** Every visible scene that can be copied, or none when they are all ticked already. */
export function toggleAllPicks(
  picked: readonly number[],
  visible: readonly SceneListing[],
): number[] {
  const selectable = visible.filter((scene) => !scene.problem).map((scene) => scene.index);
  const all = selectable.length > 0 && selectable.every((i) => picked.includes(i));
  if (all) return picked.filter((i) => !selectable.includes(i));
  return [...picked, ...selectable.filter((i) => !picked.includes(i))];
}

/** Picked scenes the open project's theme will restyle: those without a theme of their own, from a project themed differently. */
export function restyledCount(source: PickedSource): number {
  if (source.destThemeId === undefined || source.listing.themeId === source.destThemeId) return 0;
  return pickedInSourceOrder(source).filter((scene) => !scene.themeId).length;
}

export function restyleNote(count: number, total: number): string | null {
  if (count === 0) return null;
  if (count === total) {
    return total === 1
      ? "This scene takes on this project’s theme, so it may look different here."
      : "These scenes take on this project’s theme, so they may look different here.";
  }
  return `${count} of these scenes take on this project’s theme, so they may look different here.`;
}

export interface CopyOutcome {
  landed: { file: string; index: number; name: string }[];
  failed: { index: number; name: string; reason: string }[];
}

/** Copy each pick in source order into consecutive gaps from `position`. A scene that fails is reported and skipped, so the rest still land, and the gap guard stays the scene that sat at `position`. */
export async function copyPicks(opts: {
  sourceSlug: string;
  destSlug: string;
  scenes: readonly SceneListing[];
  position: number;
  positionFile?: string;
  copy: (args: {
    slug: string;
    index: number;
    destSlug: string;
    position: number;
    guard: { file?: string; positionFile?: string };
  }) => Promise<{ file: string; index: number; name?: string | null }>;
}): Promise<CopyOutcome> {
  const outcome: CopyOutcome = { landed: [], failed: [] };
  for (const scene of opts.scenes) {
    try {
      const copied = await opts.copy({
        slug: opts.sourceSlug,
        index: scene.index,
        destSlug: opts.destSlug,
        position: opts.position + outcome.landed.length,
        guard: { file: scene.file, positionFile: opts.positionFile },
      });
      outcome.landed.push({
        file: copied.file,
        index: copied.index,
        name: copied.name ?? scene.name,
      });
    } catch (e) {
      outcome.failed.push({ index: scene.index, name: scene.name, reason: plainReason(e) });
    }
  }
  return outcome;
}

function plainReason(e: unknown): string {
  const text = e instanceof Error ? e.message : String(e);
  return text.replace(/^Error:\s*/, "");
}

export function insertScenesLabel(count: number, placement: string): string {
  if (count === 0) return "Insert scenes";
  const where = `${placement.charAt(0).toLowerCase()}${placement.slice(1)}`;
  return count === 1 ? `Insert 1 scene ${where}` : `Insert ${count} scenes ${where}`;
}

export function copiedSummary(outcome: CopyOutcome): string {
  const n = outcome.landed.length;
  const total = n + outcome.failed.length;
  if (n === 0)
    return total === 1 ? "That scene couldn’t be copied." : "None of those scenes could be copied.";
  return `Copied ${n} of ${total} scenes. The rest stay in their project:`;
}
