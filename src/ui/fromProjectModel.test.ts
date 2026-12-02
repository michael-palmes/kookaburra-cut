import { describe, expect, it, vi } from "vitest";
import type { SceneListing } from "../engine/projectEdit";
import {
  copiedSummary,
  copyPicks,
  filterSceneListing,
  insertScenesLabel,
  type PickedSource,
  pickedInSourceOrder,
  restyledCount,
  restyleNote,
  toggleAllPicks,
  togglePick,
} from "./fromProjectModel";

const scene = (index: number, name: string, extra: Partial<SceneListing> = {}): SceneListing => ({
  index,
  file: `scenes/${String(index + 1).padStart(2, "0")}-${name.toLowerCase()}.tsx`,
  stem: `${String(index + 1).padStart(2, "0")}-${name.toLowerCase()}`,
  name,
  durationMs: 4000,
  themeId: null,
  thumb: null,
  problem: null,
  ...extra,
});

const scenes = [
  scene(0, "Intro"),
  scene(1, "Highlights"),
  scene(2, "Broken", { problem: "scenes/03-broken.tsx points outside its project" }),
  scene(3, "Outro"),
];

const source = (picked: number[], themeId = "kookaburra-night", destThemeId = "kookaburra-night") =>
  ({
    slug: "highlights",
    name: "Highlights",
    listing: { themeId, scenes },
    picked,
    destThemeId,
  }) satisfies PickedSource;

describe("from a project picks", () => {
  it("copy in source order whatever order they were ticked", () => {
    expect(pickedInSourceOrder(source([3, 0, 1])).map((s) => s.name)).toEqual([
      "Intro",
      "Highlights",
      "Outro",
    ]);
  });

  it("never include a scene that can't be copied", () => {
    expect(pickedInSourceOrder(source([2, 3])).map((s) => s.name)).toEqual(["Outro"]);
    expect(togglePick([], scenes, 2, false)).toEqual([]);
  });

  it("toggle one, and fill a shift range from the last tick", () => {
    expect(togglePick([], scenes, 1, false)).toEqual([1]);
    expect(togglePick([1], scenes, 1, false)).toEqual([]);
    expect(togglePick([0], scenes, 3, true)).toEqual([0, 1, 3]);
  });

  it("select all shown, then clear", () => {
    const all = toggleAllPicks([], scenes);
    expect(all).toEqual([0, 1, 3]);
    expect(toggleAllPicks(all, scenes)).toEqual([]);
    const shown = filterSceneListing(scenes, "out");
    expect(toggleAllPicks([0], shown)).toEqual([0, 3]);
  });

  it("search by name or file stem", () => {
    expect(filterSceneListing(scenes, " HIGH ").map((s) => s.name)).toEqual(["Highlights"]);
    expect(filterSceneListing(scenes, "04-").map((s) => s.name)).toEqual(["Outro"]);
    expect(filterSceneListing(scenes, "")).toHaveLength(4);
  });
});

describe("theme note", () => {
  it("is silent when the themes match", () => {
    expect(restyledCount(source([0, 1]))).toBe(0);
  });

  it("is silent until the open project's theme is known", () => {
    expect(restyledCount({ ...source([0, 1], "kookaburra-night"), destThemeId: undefined })).toBe(
      0,
    );
  });

  it("counts scenes without a theme of their own when the themes differ", () => {
    const withOwn = {
      ...source([0, 1], "kookaburra-night", "ws:paper"),
      listing: {
        themeId: "kookaburra-night",
        scenes: scenes.map((s) => (s.index === 1 ? { ...s, themeId: "kookaburra-night" } : s)),
      },
    };
    expect(restyledCount(withOwn)).toBe(1);
    expect(restyleNote(1, 2)).toMatch(/^1 of these scenes/);
    expect(restyleNote(2, 2)).toMatch(/^These scenes take on/);
    expect(restyleNote(1, 1)).toMatch(/^This scene takes on/);
    expect(restyleNote(0, 2)).toBeNull();
  });
});

type CopyArgs = Parameters<Parameters<typeof copyPicks>[0]["copy"]>[0];

describe("copyPicks", () => {
  it("lands each pick in the next gap and keeps the guard on the scene that sat there", async () => {
    const copy = vi.fn(async ({ index, position }: CopyArgs) => ({
      file: `scenes/1${index}-copy.tsx`,
      index: position,
      name: null,
    }));
    const outcome = await copyPicks({
      sourceSlug: "highlights",
      destSlug: "product-tour",
      scenes: pickedInSourceOrder(source([3, 0])),
      position: 2,
      positionFile: "scenes/03-next.tsx",
      copy,
    });
    expect(copy.mock.calls.map(([args]) => [args.index, args.position])).toEqual([
      [0, 2],
      [3, 3],
    ]);
    expect(
      copy.mock.calls.every(([args]) => args.guard.positionFile === "scenes/03-next.tsx"),
    ).toBe(true);
    expect(copy.mock.calls[0][0].guard.file).toBe("scenes/01-intro.tsx");
    expect(outcome.landed.map((l) => [l.index, l.name])).toEqual([
      [2, "Intro"],
      [3, "Outro"],
    ]);
    expect(outcome.failed).toEqual([]);
  });

  it("skips a scene that fails, with its reason, and still copies the rest", async () => {
    const copy = vi.fn(async ({ index, position }: CopyArgs) => {
      if (index === 1) throw "assets/leak.png points outside its project";
      return { file: `scenes/x${index}.tsx`, index: position };
    });
    const outcome = await copyPicks({
      sourceSlug: "highlights",
      destSlug: "product-tour",
      scenes: pickedInSourceOrder(source([0, 1, 3])),
      position: 5,
      copy,
    });
    expect(copy.mock.calls.map(([args]) => args.position)).toEqual([5, 6, 6]);
    expect(outcome.landed.map((l) => l.file)).toEqual(["scenes/x0.tsx", "scenes/x3.tsx"]);
    expect(outcome.failed).toEqual([
      { index: 1, name: "Highlights", reason: "assets/leak.png points outside its project" },
    ]);
    expect(copiedSummary(outcome)).toBe("Copied 2 of 3 scenes. The rest stay in their project:");
  });

  it("says plainly when nothing could be copied", () => {
    expect(copiedSummary({ landed: [], failed: [{ index: 0, name: "A", reason: "x" }] })).toBe(
      "That scene couldn’t be copied.",
    );
  });
});

describe("insert label", () => {
  it("names the count and the gap", () => {
    expect(insertScenesLabel(0, "At the end")).toBe("Insert scenes");
    expect(insertScenesLabel(1, "After Intro")).toBe("Insert 1 scene after Intro");
    expect(insertScenesLabel(3, "At the end")).toBe("Insert 3 scenes at the end");
  });
});
