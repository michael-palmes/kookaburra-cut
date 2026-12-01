import { afterEach, describe, expect, it, vi } from "vitest";
import { previewLutsReady } from "./effects";
import { useEffectsStore } from "./effectsStore";

const CUBE = [
  "LUT_3D_SIZE 2",
  ...Array.from({ length: 8 }, (_, i) => `${i & 1} ${(i >> 1) & 1} ${(i >> 2) & 1}`),
].join("\n");

afterEach(() => {
  vi.restoreAllMocks();
  useEffectsStore.getState().clearEffects();
  vi.unstubAllGlobals();
});

describe("previewLutsReady", () => {
  it("lets a frame draw when the project binds no LUT", () => {
    useEffectsStore.getState().setProjectEffects({ vignette: { offset: 0.5, darkness: 0.4 } }, {});
    expect(previewLutsReady(() => {})).toBe(true);
  });

  it("holds the frame until a mirrored LUT loads in this realm, then redraws once", async () => {
    const fetch = vi.fn(async () => new Response(CUBE));
    vi.stubGlobal("fetch", fetch);
    const url = "asset://localhost/grade.cube?r=1";
    useEffectsStore.getState().setProjectEffects({}, { 0: { lut: { url, intensity: 1 } } });
    const redraw = vi.fn();
    expect(previewLutsReady(redraw)).toBe(false);
    expect(previewLutsReady(redraw)).toBe(false);
    await vi.waitFor(() => expect(redraw).toHaveBeenCalledTimes(1));
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(previewLutsReady(redraw)).toBe(true);
  });

  it("redraws after a failed load when the project has moved on to other LUTs", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) =>
        url.includes("broken") ? new Response("", { status: 404 }) : new Response(CUBE),
      ),
    );
    const set = (url: string) =>
      useEffectsStore.getState().setProjectEffects({ lut: { url, intensity: 1 } }, {});
    set("asset://localhost/broken.cube?r=1");
    const redraw = vi.fn();
    expect(previewLutsReady(redraw)).toBe(false);
    set("asset://localhost/next.cube?r=1");
    await vi.waitFor(() => expect(redraw).toHaveBeenCalledTimes(1));
    expect(previewLutsReady(redraw)).toBe(false);
    await vi.waitFor(() => expect(redraw).toHaveBeenCalledTimes(2));
    expect(previewLutsReady(redraw)).toBe(true);
  });
});
