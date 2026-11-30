import { useLayoutEffect, useRef } from "react";
import type { Light, LightShadow, Texture, WebGLRenderer } from "three";
import { useSceneContext } from "./sceneContext";
import { getSceneHosts } from "./sceneHostRegistry";
import type { SceneSlot } from "./sceneTimeline";

/** GPU memory a scene owns that an export lets go once the film has moved past it (docs/determinism.md, "Memory probe"). Owners register a release under their scene's index; the export loop calls it when no later frame can draw the scene. A released owner re-allocates on its next draw, so a later run or the preview draws as before. */

type Release = () => void;

const owners = new Map<number, Set<Release>>();
let enabled = true;

export function registerSceneRelease(index: number, release: Release): () => void {
  const set = owners.get(index) ?? new Set<Release>();
  owners.set(index, set);
  set.add(release);
  return () => {
    set.delete(release);
    if (set.size === 0 && owners.get(index) === set) owners.delete(index);
  };
}

/** Image textures by the scenes that draw them (consumer counts), and the resident scenes: a texture stays on the GPU while a resident scene draws it, and three uploads one on its first draw from the decoded image the loader keeps, so one let go comes back the same on its next. */
const textureUsers = new Map<Texture, Map<number, number>>();
const resident = new Set<number>();
const warmed = new WeakSet<Texture>();

function forgetWarmed(event: { target: Texture }): void {
  warmed.delete(event.target);
  event.target.removeEventListener("dispose", forgetWarmed);
}

function residentUser(users: ReadonlyMap<number, number> | undefined): boolean {
  for (const index of users?.keys() ?? []) if (resident.has(index)) return true;
  return false;
}

/** Records that scene `index` draws `textures`; the returned unregister lets a texture go once no resident scene draws it. */
export function registerSceneTextures(index: number, textures: readonly Texture[]): () => void {
  for (const texture of textures) {
    const users = textureUsers.get(texture) ?? new Map<number, number>();
    textureUsers.set(texture, users);
    users.set(index, (users.get(index) ?? 0) + 1);
  }
  return () => {
    for (const texture of textures) {
      const users = textureUsers.get(texture);
      const count = users?.get(index) ?? 0;
      if (!users || count === 0) continue;
      if (count > 1) users.set(index, count - 1);
      else users.delete(index);
      if (users.size === 0) textureUsers.delete(texture);
      if (enabled && !residentUser(users)) texture.dispose();
    }
  };
}

/** Keeps scene `index`'s textures on the GPU until the scene is released. */
export function keepSceneTextures(index: number): void {
  resident.add(index);
}

/** Uploads one of scene `index`'s textures ahead of its first draw and keeps the scene resident; called once a frame, so a slide's images spread over the frames before it. */
export function warmSceneTextures(gl: WebGLRenderer, index: number): void {
  resident.add(index);
  for (const [texture, users] of textureUsers) {
    if (warmed.has(texture) || !users.has(index)) continue;
    warmed.add(texture);
    texture.addEventListener("dispose", forgetWarmed);
    gl.initTexture(texture);
    return;
  }
}

/** The resident scenes, for a run that draws others: the restore puts them back and lets go of every texture no resident scene draws. */
export function snapshotTextureResidency(): () => void {
  const before = [...resident];
  return () => {
    resident.clear();
    for (const index of before) resident.add(index);
    if (!enabled) return;
    for (const [texture, users] of textureUsers) if (!residentUser(users)) texture.dispose();
  };
}

/** Calls every release scene `index` registered (both comparison sides share the index), lets its lights' shadow maps go, which three clears and redraws on every draw, and lets go of its textures no other resident scene draws. */
export function releaseScene(index: number): void {
  if (!enabled) return;
  for (const release of owners.get(index) ?? []) release();
  resident.delete(index);
  for (const [texture, users] of textureUsers) {
    if (users.has(index) && !residentUser(users)) texture.dispose();
  }
  for (const host of getSceneHosts()) {
    if (host.index !== index) continue;
    host.group.traverse((object) => {
      const light = object as Light & { shadow?: LightShadow };
      if (light.isLight && light.shadow?.map) light.shadow.dispose();
    });
  }
}

/** The memory probe's `scene-release=off` lever; nothing else changes it. */
export function setSceneReleaseEnabled(on: boolean): void {
  enabled = on;
}

/** The scenes a frame at `tMs` leaves behind for good when frames only step forward: every slot that ended by `tMs`, save the last (it holds the film's end frame). */
export function scenesPassed(slots: readonly SceneSlot[], tMs: number): number[] {
  const passed: number[] = [];
  for (let i = 0; i < slots.length - 1; i++) {
    if (slots[i].endMs <= tMs) passed.push(slots[i].index);
  }
  return passed;
}

/** The scene after the last one drawn, which a preview expects to draw next; undefined past the end. */
export function sceneAfter(drawn: readonly number[], count: number): number | undefined {
  if (drawn.length === 0) return undefined;
  const next = Math.max(...drawn) + 1;
  return next < count ? next : undefined;
}

export interface SceneResidency {
  (drawn: readonly number[], next?: number): void;
  /** A frame that draws without joining, such as a capture: lets go of each scene it drew that the residency does not keep. */
  visited(drawn: readonly number[]): void;
}

/** A preview's residency: the `keep` scenes it drew most recently, and the `next` one it expects to draw, hold their GPU memory, and a scene that falls out of them lets it go (releasing again only after it draws again). Call with each frame's drawn scene indices. */
export function createSceneResidency(keep: number): SceneResidency {
  const recent: number[] = [];
  let ahead: number | undefined;
  const draw = (drawn: readonly number[], next?: number) => {
    for (const index of drawn) {
      resident.add(index);
      const at = recent.indexOf(index);
      if (at === recent.length - 1 && at >= 0) continue;
      if (at >= 0) recent.splice(at, 1);
      recent.push(index);
    }
    if (next !== undefined) resident.add(next);
    if (next !== ahead) {
      const was = ahead;
      ahead = next;
      if (was !== undefined && !recent.includes(was)) releaseScene(was);
    }
    while (recent.length > keep) {
      const index = recent.shift();
      if (index !== undefined && index !== ahead) releaseScene(index);
    }
  };
  const visited = (drawn: readonly number[]) => {
    for (const index of drawn) {
      if (index !== ahead && !recent.includes(index)) releaseScene(index);
    }
  };
  return Object.assign(draw, { visited });
}

/** Registers `release` for the enclosing scene; a no-op outside one. The latest callback runs, so it may close over render state. */
export function useSceneRelease(release: Release): void {
  const index = useSceneContext()?.index;
  const latest = useRef(release);
  latest.current = release;
  useLayoutEffect(() => {
    if (index === undefined) return;
    return registerSceneRelease(index, () => latest.current());
  }, [index]);
}
