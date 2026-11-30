import { Group, SpotLight, Texture, type WebGLRenderer, WebGLRenderTarget } from "three";
import { afterEach, describe, expect, it, vi } from "vitest";
import { registerSceneHost, unregisterSceneHost } from "./sceneHostRegistry";
import {
  createSceneResidency,
  keepSceneTextures,
  registerSceneRelease,
  registerSceneTextures,
  releaseScene,
  sceneAfter,
  scenesPassed,
  setSceneReleaseEnabled,
  snapshotTextureResidency,
  warmSceneTextures,
} from "./sceneRelease";
import type { SceneSlot } from "./sceneTimeline";

const slot = (index: number, startMs: number, endMs: number): SceneSlot => ({
  index,
  id: `s${index}`,
  startMs,
  endMs,
  durationMs: endMs - startMs,
});

describe("scenesPassed", () => {
  const slots = [slot(0, 0, 1000), slot(1, 800, 2000), slot(2, 2000, 3000)];

  it("keeps a scene through its last frame and a transition's overlap", () => {
    expect(scenesPassed(slots, 0)).toEqual([]);
    expect(scenesPassed(slots, 999)).toEqual([]);
    expect(scenesPassed(slots, 1000)).toEqual([0]);
    expect(scenesPassed(slots, 1999)).toEqual([0]);
    expect(scenesPassed(slots, 2000)).toEqual([0, 1]);
  });

  it("never releases the last scene, which holds the end frame", () => {
    expect(scenesPassed(slots, 3000)).toEqual([0, 1]);
    expect(scenesPassed(slots, 99_999)).toEqual([0, 1]);
    expect(scenesPassed([slot(0, 0, 1000)], 5000)).toEqual([]);
  });
});

describe("releaseScene", () => {
  afterEach(() => setSceneReleaseEnabled(true));

  it("calls only the scene's own owners, on both comparison sides", () => {
    const a = vi.fn();
    const b = vi.fn();
    const other = vi.fn();
    const offs = [
      registerSceneRelease(3, a),
      registerSceneRelease(3, b),
      registerSceneRelease(4, other),
    ];
    releaseScene(3);
    expect(a).toHaveBeenCalledOnce();
    expect(b).toHaveBeenCalledOnce();
    expect(other).not.toHaveBeenCalled();
    for (const off of offs) off();
  });

  it("forgets an owner that unmounted", () => {
    const a = vi.fn();
    registerSceneRelease(5, a)();
    releaseScene(5);
    expect(a).not.toHaveBeenCalled();
  });

  it("does nothing under the probe's off lever", () => {
    const a = vi.fn();
    const off = registerSceneRelease(6, a);
    setSceneReleaseEnabled(false);
    releaseScene(6);
    expect(a).not.toHaveBeenCalled();
    off();
  });

  it("lets the scene's own shadow maps go, never another scene's", () => {
    const lit = (index: number) => {
      const group = new Group();
      const light = new SpotLight();
      light.shadow.map = new WebGLRenderTarget(4, 4);
      group.add(light);
      registerSceneHost(`host-${index}`, {
        index,
        id: `s${index}`,
        startMs: 0,
        durationMs: 1,
        group,
      });
      return vi.spyOn(light.shadow, "dispose");
    };
    const mine = lit(7);
    const theirs = lit(8);
    releaseScene(7);
    expect(mine).toHaveBeenCalledOnce();
    expect(theirs).not.toHaveBeenCalled();
    unregisterSceneHost("host-7");
    unregisterSceneHost("host-8");
  });
});

describe("createSceneResidency", () => {
  it("keeps the scenes drawn last and lets each older one go once", () => {
    const released: number[] = [];
    const offs = [0, 1, 2, 3].map((i) => registerSceneRelease(20 + i, () => released.push(i)));
    const draw = createSceneResidency(2);
    draw([20]);
    draw([20]);
    draw([20, 21]);
    expect(released).toEqual([]);
    draw([21]);
    draw([22]);
    expect(released).toEqual([0]);
    draw([22]);
    draw([23]);
    expect(released).toEqual([0, 1]);
    draw([21]);
    expect(released).toEqual([0, 1, 2]);
    for (const off of offs) off();
  });
});

describe("createSceneResidency's next scene", () => {
  it("keeps the next scene until the preview moves on, even past the scenes it drew", () => {
    const released: number[] = [];
    const offs = [0, 1, 2, 3].map((i) => registerSceneRelease(30 + i, () => released.push(i)));
    const draw = createSceneResidency(1);
    draw([30], 31);
    draw([31], 32);
    expect(released).toEqual([0]);
    draw([30], 31);
    expect(released).toEqual([0, 2]);
    draw([32], 33);
    expect(released).toEqual([0, 2, 1, 0]);
    for (const off of offs) off();
  });

  it("lets a capture's scenes go unless the residency keeps them", () => {
    const released: number[] = [];
    const offs = [0, 1, 2].map((i) => registerSceneRelease(35 + i, () => released.push(i)));
    const draw = createSceneResidency(2);
    draw([35], 36);
    draw.visited([35]);
    draw.visited([36]);
    expect(released).toEqual([]);
    draw.visited([37]);
    expect(released).toEqual([2]);
    for (const off of offs) off();
  });

  it("names the scene after the last drawn, never past the end", () => {
    expect(sceneAfter([2], 5)).toBe(3);
    expect(sceneAfter([2, 3], 5)).toBe(4);
    expect(sceneAfter([4], 5)).toBeUndefined();
    expect(sceneAfter([], 5)).toBeUndefined();
  });
});

describe("scene textures", () => {
  const disposed = (texture: Texture) => vi.spyOn(texture, "dispose");
  const offs: (() => void)[] = [];
  afterEach(() => {
    for (const off of offs.splice(0)) off();
    snapshotTextureResidency();
    for (const i of [40, 41, 42, 43, 44, 45]) releaseScene(i);
    setSceneReleaseEnabled(true);
  });

  it("lets a shared texture go only once no resident scene draws it", () => {
    const shared = new Texture();
    const own = new Texture();
    const sharedDispose = disposed(shared);
    const ownDispose = disposed(own);
    offs.push(registerSceneTextures(40, [shared, own]), registerSceneTextures(41, [shared]));
    keepSceneTextures(40);
    keepSceneTextures(41);
    releaseScene(40);
    expect(ownDispose).toHaveBeenCalledOnce();
    expect(sharedDispose).not.toHaveBeenCalled();
    releaseScene(41);
    expect(sharedDispose).toHaveBeenCalledOnce();
  });

  it("keeps the textures of the scenes a residency drew", () => {
    const a = new Texture();
    const b = new Texture();
    const aDispose = disposed(a);
    const bDispose = disposed(b);
    offs.push(registerSceneTextures(42, [a]), registerSceneTextures(43, [b]));
    const draw = createSceneResidency(1);
    draw([42]);
    draw([43]);
    expect(aDispose).toHaveBeenCalledOnce();
    expect(bDispose).not.toHaveBeenCalled();
  });

  it("lets a texture go when its last resident consumer unmounts", () => {
    const texture = new Texture();
    const dispose = disposed(texture);
    keepSceneTextures(44);
    const first = registerSceneTextures(44, [texture]);
    const second = registerSceneTextures(44, [texture]);
    first();
    expect(dispose).not.toHaveBeenCalled();
    second();
    expect(dispose).toHaveBeenCalledOnce();
  });

  it("gives a run's residency back and lets go of what only the run drew", () => {
    const kept = new Texture();
    const drawn = new Texture();
    const keptDispose = disposed(kept);
    const drawnDispose = disposed(drawn);
    offs.push(registerSceneTextures(42, [kept]), registerSceneTextures(43, [drawn]));
    keepSceneTextures(42);
    const restore = snapshotTextureResidency();
    keepSceneTextures(43);
    releaseScene(42);
    expect(keptDispose).toHaveBeenCalledOnce();
    restore();
    expect(drawnDispose).toHaveBeenCalledOnce();
    expect(keptDispose).toHaveBeenCalledOnce();
    releaseScene(42);
    expect(keptDispose).toHaveBeenCalledTimes(2);
  });

  it("warms one texture a call and keeps the scene resident", () => {
    const first = new Texture();
    const second = new Texture();
    const other = new Texture();
    offs.push(registerSceneTextures(45, [first, second]), registerSceneTextures(41, [other]));
    const initTexture = vi.fn();
    const gl = { initTexture } as unknown as WebGLRenderer;
    warmSceneTextures(gl, 45);
    expect(initTexture.mock.calls).toEqual([[first]]);
    warmSceneTextures(gl, 45);
    warmSceneTextures(gl, 45);
    expect(initTexture.mock.calls).toEqual([[first], [second]]);
    const dispose = disposed(first);
    releaseScene(41);
    expect(dispose).not.toHaveBeenCalled();
    releaseScene(45);
    expect(dispose).toHaveBeenCalledOnce();
    warmSceneTextures(gl, 45);
    expect(initTexture).toHaveBeenLastCalledWith(first);
    second.dispose();
    warmSceneTextures(gl, 45);
    expect(initTexture).toHaveBeenLastCalledWith(second);
  });

  it("lets nothing go under the probe's off lever", () => {
    const texture = new Texture();
    const dispose = disposed(texture);
    const off = registerSceneTextures(40, [texture]);
    setSceneReleaseEnabled(false);
    releaseScene(40);
    snapshotTextureResidency()();
    off();
    expect(dispose).not.toHaveBeenCalled();
  });
});
