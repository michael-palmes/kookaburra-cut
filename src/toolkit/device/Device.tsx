import { useGLTF } from "@react-three/drei";
import {
  type MutableRefObject,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  type AnimationClip,
  Box3,
  type BufferAttribute,
  Color,
  type Group,
  type Interpolant,
  type KeyframeTrack,
  type Material,
  type Mesh,
  MeshBasicMaterial,
  type MeshStandardMaterial,
  type Object3D,
  type SkinnedMesh,
  Vector3,
} from "three";
import { clone as cloneSkinned } from "three/examples/jsm/utils/SkeletonUtils.js";
import { useAssetRevision } from "../../engine/assetRevisions";
import { deviceClipFrameIndex, hasPlaybackKeys } from "../../engine/clipFrame";
import { type ClipTextureBinding, useClipTexture } from "../../engine/clipTexture";
import { deviceAcknowledgementMatches, useDeviceEditStore } from "../../engine/deviceEditStore";
import { useSceneConsumesDevices } from "../../engine/deviceRegistry";
import { ease } from "../../engine/ease";
import { useEffectsStore } from "../../engine/effectsStore";
import { isExporting } from "../../engine/exportState";
import {
  type DeviceFoldTransitionSpec,
  FOLD_EYE_HEIGHTS,
  foldOpenedAtMs,
  foldScreensAt,
  resolveFoldSwitchDeg,
} from "../../engine/foldTransition";
import { FPS, useFormat } from "../../engine/format";
import { useGizmoSectionOpen } from "../../engine/gizmoSections";
import { useImageSource } from "../../engine/imageTexture";
import { type MotionBlurOverride, motionBlurScale } from "../../engine/motionBlur";
import { presentSlideshowActive } from "../../engine/presentMode";
import { registerPresentTiming } from "../../engine/presentTimingRegistry";
import { resolveAssetUrl } from "../../engine/project";
import { SceneOutline } from "../../engine/SceneOutline";
import { ProjectIdContext, SceneDocContext, useSceneContext } from "../../engine/sceneContext";
import {
  deviceFoldRangeAt,
  deviceTrackPoseAt,
  resolveDeviceTrack,
} from "../../engine/sceneDeviceTrack";
import type { SceneDeviceProps } from "../../engine/sceneDoc";
import {
  coverCropRect,
  remapScreenUv,
  type ScreenTurns,
  type ScreenUvMap,
  screenUvMap,
} from "../../engine/screenFit";
import { useTimeline } from "../../engine/timeline";
import { useEditorStore } from "../../store/editorStore";
import { useStudioEnvironment } from "../lighting/studioEnvironment";
import { AssetBoundary } from "../media/AssetBoundary";
import { useClipStandInTexture } from "../media/conformStandIn";
import { DeviceScreenTaps, useHasScreenTaps } from "../shapes/TapRing";
import { useSceneStaged, useStageFloorY, useStageMapShadows } from "../stage/context";
import type { V3 } from "../types";
import {
  AVAILABLE_DEVICE_IDS,
  DEVICE_CATALOG,
  type DeviceId,
  type DeviceSpec,
  deviceColour,
  resolveAvailableDeviceId,
} from "./catalog";
import { DeviceGizmo } from "./DeviceGizmo";
import { DeviceScreenContext } from "./DeviceScreenAnchor";
import { DeviceShadow } from "./DeviceShadow";
import { DeviceDisplaysContext } from "./deviceDisplays";
import {
  addScreenCoats,
  applyDeviceFinish,
  type DeviceFinish,
  resolveDeviceFinish,
} from "./finish";
import { clampFoldDeg, foldCentreOffset, foldVisibleWidth } from "./foldPose";
import {
  applyFoldScreenShader,
  bindFoldScreenHome,
  measureFoldHome,
  setFoldScreenCrop,
  setFoldScreenState,
} from "./foldScreenShader";
import { type DevicePose, deviceGizmoMovedY } from "./gizmoCommit";
import { resolveDeviceLayout } from "./layout";
import { useLayoutFormat } from "./layoutFormat";
import { HIDDEN_NODES } from "./models";
import { useScreenImageTexture } from "./screenTexture";
import { type DeviceMediaRotation, screenTurns } from "./screenTurns";
import { type DeviceShadowMode, devicePoseFloorShift, type ShadowPose } from "./shadowProjector";
import { gsaaChunk } from "./specularAA";
import { deviceFittedHeight, resolveDeviceWorldAnchor } from "./worldAnchor";

/** Media shown on the device screen. Videos ride the deterministic clip-frame pipeline. */
export interface DeviceMediaSpec {
  /** Project-relative path, e.g. `"assets/demo.mp4"` or `"assets/screen.png"`. */
  src: string;
  kind: "video" | "image";
  /** Video only: when playback starts, in ms of scene-local time (default 0). */
  startMs?: number;
  /** Sidecar video only: musical position the start sits on; `startMs` caches its resolved value and a move that disagrees drops it. */
  at?: string;
  /** Cover-fit is the rule: fill the screen, keep the media's aspect, crop the overflow. */
  fit?: "cover";
  /** Turns the media clockwise on the screen before the fit; `"auto"` picks the turn that stands it upright on the device's current pose. */
  rotateDeg?: DeviceMediaRotation;
  /** Foldable inside display only: count `startMs` from the moment the fold opens past the switch angle, so the app carries on as the device opens. Inert without a fold that opens. */
  startOn?: "open";
  /** Video only: source ms where playback begins (a trim-in); combines with a `startMs` delay. */
  inMs?: number;
  /** Video only: source ms where playback ends, exclusive; absent plays to the end. */
  outMs?: number;
  /** Video only: playback rate, 0 < speed <= 16 (default 1); frames repeat or skip, never blend. */
  speed?: number;
  /** Video only: wrap within `[inMs, outMs)` instead of holding the last frame. */
  loop?: boolean;
  /** Video only: source ms shown before playback starts (default: the first played frame). */
  posterMs?: number;
}

export type DeviceMotionPreset = "none" | "turntable" | "float" | "tilt-reveal" | "push-in";

export interface DeviceMotionSpec {
  preset: DeviceMotionPreset;
  /** `turntable`: idle spin about Y, degrees/second (default 18). */
  degPerSec?: number;
  /** `float`: vertical bob amplitude in world units (default 0.12). */
  amplitude?: number;
  /** `float`: bob frequency in cycles/second (default 0.4). */
  hz?: number;
  /** `tilt-reveal` / `push-in`: intro length in ms (defaults 1000 / 1200). */
  durationMs?: number;
}

export interface DevicePlacement {
  position?: V3;
  /** Base rotation in DEGREES (scene documents are authored in degrees). */
  rotationDeg?: V3;
  /** Multiplier on the auto-fit scale. */
  scale?: number;
  /** Rest the fitted base on the staged floor (its y replaces `position[1]`); inert when the scene stages no floor backdrop, so the authored position stands. */
  ground?: boolean;
  /** Stamped by `resolveDeviceLayout`, never authored or persisted: the block's authoritative pose. `Device` prefers it over the scalar fields, so scene TSX that post-processes placements (the templates' portrait scale multipliers, frozen at scaffold time) cannot drift a laid-out scene. Post-process only block-less scenes, or delete this field first. */
  resolvedLayout?: { position: V3; rotationDeg: V3; scale: number };
}

export type { DeviceShadowMode };

export function effectiveDeviceShadowMode(shadow: DeviceShadowMode | undefined): DeviceShadowMode {
  return shadow ?? "soft";
}

export interface DeviceProps {
  /** Scene-document id: sidecar devices carry it (it is what the inspector and the gizmo select on), hand-authored ones do not. */
  id?: string;
  /** Catalog id, e.g. `"iphone-15-pro"`. */
  model: DeviceId;
  /** Colour id from the catalog (default: the model's default colour). */
  colour?: string;
  media?: DeviceMediaSpec;
  /** Foldables only: the outside display's media (`media` is the inside one). */
  coverMedia?: DeviceMediaSpec;
  placement?: DevicePlacement;
  motion?: DeviceMotionSpec;
  /** Presentation shadow: defaults to `"soft"` and remains independent from real `<SceneStage>` map shadows; an explicit value wins. */
  shadow?: DeviceShadowMode;
  /** Bundle the lit set (rig + one-shot environment); defaults true, or false under a lighting `<SceneStage>` since the stage lights the scene; an explicit value wins. */
  lit?: boolean;
  /** Laptop lid opening in degrees (0 closed, default the model's authored angle); ignored by devices with no hinge. */
  lidDeg?: number;
  /** Foldable hinge angle in degrees (0 closed, 180 open flat, default open); ignored by devices that do not fold. */
  foldDeg?: number;
  /** Foldables only: light both displays at every angle instead of handing power over as it opens. */
  bothScreensOn?: boolean;
  foldTransition?: DeviceFoldTransitionSpec;
  /** Motion blur override; absent inherits the scene's Objects switch. */
  motionBlur?: MotionBlurOverride;
  /** Opt-in hero finish for the body (a preset id or a spec); absent keeps the glb's materials. */
  finish?: DeviceFinish;
  /** Content riding the device's pose in its fitted frame; `DeviceScreenAnchor` pins it to the screen. */
  children?: ReactNode;
}

/** One sampled channel of a foldable's clip, bound to a node of this device's private clone. */
interface FoldChannel {
  node: Object3D;
  path: "position" | "quaternion" | "scale";
  evaluate: (time: number) => ArrayLike<number>;
}

/** Binds the glb's fold clip to a clone's nodes. Sampled directly (no mixer, which carries state between frames) so a pose is a pure function of the angle. */
function bindFoldClip(root: Object3D, clip: AnimationClip | undefined): FoldChannel[] {
  const channels: FoldChannel[] = [];
  for (const track of clip?.tracks ?? []) {
    const split = track.name.lastIndexOf(".");
    const node = root.getObjectByName(track.name.slice(0, split));
    const path = track.name.slice(split + 1);
    if (!node || (path !== "position" && path !== "quaternion" && path !== "scale")) continue;
    // `createInterpolant` is the factory the loader chose for this track's interpolation mode; three's typings omit it.
    const interpolant = (
      track as KeyframeTrack & { createInterpolant(): Interpolant }
    ).createInterpolant();
    channels.push({ node, path, evaluate: (time) => interpolant.evaluate(time) });
  }
  return channels;
}

/** A foldable's rig, bound once per clone: its clip channels, each display's home plane measured off the rig posed at that display's home angle (inside: open flat; outside: closed), and the fixed front eye the handover projects from, in the device's root frame. Inert for every other device. */
function bindFoldRig(
  root: Object3D,
  animations: AnimationClip[],
  spec: DeviceSpec,
  screens: Mesh[],
  coverScreens: Mesh[],
  materials: { main: Material; cover: Material },
): { foldChannels: FoldChannel[]; foldEye: Vector3 | null } {
  const fold = spec.fold;
  if (!fold) return { foldChannels: [], foldEye: null };
  const foldChannels = bindFoldClip(
    root,
    animations.find((clip) => clip.name === fold.clip),
  );
  const poseAt = (deg: number) => {
    for (const channel of foldChannels) {
      channel.node[channel.path].fromArray(channel.evaluate(deg / fold.degPerSecond) as number[]);
    }
  };
  poseAt(fold.openDeg);
  const mainHome = measureFoldHome(root, screens);
  bindFoldScreenHome(root, screens, materials.main, mainHome);
  poseAt(0);
  bindFoldScreenHome(root, coverScreens, materials.cover, measureFoldHome(root, coverScreens));
  // Level with the inside display's centre, about arm's length out; x follows the auto-centre each frame.
  const height = Math.abs(mainHome.rect.w);
  const foldEye = new Vector3(
    0,
    mainHome.rect.y + mainHome.rect.w / 2,
    mainHome.z + FOLD_EYE_HEIGHTS * height,
  );
  return { foldChannels, foldEye };
}

/** What the single screen of a stand-in model shows: a foldable that falls back to the portrait Android leads with its portrait outside media, since its inside media is landscape. */
export function fallbackScreenMedia(
  model: DeviceId,
  renderModel: DeviceId,
  media: DeviceMediaSpec | undefined,
  coverMedia: DeviceMediaSpec | undefined,
): DeviceMediaSpec | undefined {
  const standingIn = renderModel !== model && DEVICE_CATALOG[model]?.coverScreen !== undefined;
  return standingIn ? (coverMedia ?? media) : media;
}

export function shouldNeutraliseDeviceMotion(sectionOpen: boolean, exporting: boolean): boolean {
  return sectionOpen && !exporting;
}

export function deviceMotionForRender(
  motion: DeviceMotionSpec,
  sectionOpen: boolean,
  exporting: boolean,
): DeviceMotionSpec {
  return shouldNeutraliseDeviceMotion(sectionOpen, exporting) ? { preset: "none" } : motion;
}

export function deviceAcknowledgementDisposition(
  acknowledgement: Parameters<typeof deviceAcknowledgementMatches>[0],
  commitId: number,
  sceneIndex: number | undefined,
  deviceId: string | undefined,
  editable: boolean,
  requestedCommitIds: ReadonlySet<number>,
  activeCommitId: number | null,
): "ignore" | "consume" | "clear-preview" {
  if (
    !editable ||
    !requestedCommitIds.has(commitId) ||
    !deviceAcknowledgementMatches(acknowledgement, sceneIndex, deviceId)
  ) {
    return "ignore";
  }
  return activeCommitId === commitId ? "clear-preview" : "consume";
}

const DEG2RAD = Math.PI / 180;
const TWO_PI = Math.PI * 2;
/** Present-slideshow turntable sway amplitude: 45 degrees each way. */
const TURNTABLE_SWAY_RAD = Math.PI / 4;
/** World-space height devices auto-fit to; the framing constant shared with DeviceMockup. */
const TARGET_WORLD_HEIGHT = 2.6;
/** Ground plane sits just under the auto-fit device's bottom edge. */
const GROUND_EPSILON = 0.02;

function applyDeviceGsaa(material: Material, specularAA: boolean): void {
  if (!(material as MeshStandardMaterial).isMeshStandardMaterial) return;
  const gsaa = gsaaChunk(specularAA);
  material.onBeforeCompile = (shader) => {
    shader.fragmentShader = shader.fragmentShader.replace(
      "#include <lights_physical_fragment>",
      gsaa.fragment,
    );
  };
  // One stable cache key: all GSAA'd device materials share program variants normally.
  const key = `kookaburra-device-gsaa-v1${gsaa.key}`;
  material.customProgramCacheKey = () => key;
}

function materialName(material: Material | Material[]): string | undefined {
  return Array.isArray(material) ? material[0]?.name : material.name;
}

/** Bakes a cover-crop map into the screen mesh's UVs; stashes the pristine UV set on first bake so a media change re-bakes from the original (re-baking the same map is a no-op via `uvRectKey`), cloning geometry first since `Object3D.clone` shares geometry with drei's cache. */
function bakeScreenUvs(mesh: Mesh, map: ScreenUvMap): void {
  // A foldable's display shader turns media UVs back into panel coordinates, so it needs the same map, and a ScreenRegion crops through it.
  if (!Array.isArray(mesh.material)) {
    setFoldScreenCrop(mesh.material, map);
    mesh.material.userData.screenUvMap = map;
  }
  const { rect, turn } = map;
  const key = `${rect.u0}/${rect.v0}/${rect.u1}/${rect.v1}${turn ? `/${turn.a}/${turn.b}/${turn.c}/${turn.d}/${turn.e}/${turn.f}` : ""}`;
  if (mesh.userData.uvRectKey === key) return;
  if (!mesh.userData.screenBaseUv) {
    mesh.geometry = mesh.geometry.clone();
    const uv = mesh.geometry.getAttribute("uv") as BufferAttribute | undefined;
    if (!uv) return;
    // Read via the attribute API, never the raw array: glTF vertex data is often interleaved (this glb strides 32 bytes), so raw `[i * 2]` indexing reads positions and bakes garbage UVs; getX/getY handle the stride.
    const base = new Float32Array(uv.count * 2);
    for (let i = 0; i < uv.count; i++) {
      base[i * 2] = uv.getX(i);
      base[i * 2 + 1] = uv.getY(i);
    }
    mesh.userData.screenBaseUv = base;
  }
  const base = mesh.userData.screenBaseUv as Float32Array;
  const uv = mesh.geometry.getAttribute("uv") as BufferAttribute;
  for (let i = 0; i < uv.count; i++) {
    const [u, v] = remapScreenUv(base[i * 2], base[i * 2 + 1], map);
    uv.setXY(i, u, v);
  }
  uv.needsUpdate = true;
  mesh.userData.uvRectKey = key;
}

/** Video media: drives the screen material from the shared clip-frame pipeline. */
function ScreenVideo(props: {
  src: string;
  startMs: number;
  frameAt?: ClipTextureBinding["frameAt"];
  material: MeshBasicMaterial;
  screens: Mesh[];
  screenAspect: number;
  turns: ScreenTurns;
  levelRef: MutableRefObject<number>;
}) {
  const { src, startMs, frameAt, material, screens, screenAspect, turns, levelRef } = props;

  // The readiness node lives in this component's own subtree since own-subtree refs attach before layout effects run; a parent's ref is still null during the mount commit, which previously left the binding effect bailing on stale deps and the screen black for the whole clamp window.
  const readyRef = useRef<Group>(null);

  // The clip's crop, baked once a frame binds in preview (frames can extract well after the size is known, and the card must not show through the clip's flipped UVs meanwhile); exports bake it as soon as the size is known.
  const clipCropRef = useRef<ScreenUvMap | null>(null);
  const boundRef = useRef(false);

  // Until the first frame binds, the screen shows the "Preparing video…" card (or, while a conform writes the clip, its poster and progress), except during export where it stays plain black (belt-and-braces atop the preamble/barrier guarantees; the frame bind overwrites `map`, so no cleanup is needed).
  const standIn = useClipStandInTexture(src, screenAspect, false);
  const onPending = useCallback(() => {
    boundRef.current = false;
    if (isExporting()) {
      material.map = null;
      material.color.set(0x000000);
      material.needsUpdate = true;
      return;
    }
    const rect = coverCropRect(screenAspect, screenAspect, false); // identity, unflipped
    for (const mesh of screens) bakeScreenUvs(mesh, { rect });
    material.map = standIn;
    material.color.set(0xffffff);
    material.needsUpdate = true;
  }, [material, screens, screenAspect, standIn]);
  // Binds land asynchronously, after Device has set this frame's brightness, so they read the level instead of forcing white.
  const onBound = useCallback(() => {
    material.color.setScalar(levelRef.current);
    boundRef.current = true;
    const crop = clipCropRef.current;
    if (crop) for (const mesh of screens) bakeScreenUvs(mesh, crop);
  }, [material, levelRef, screens]);

  const { info } = useClipTexture({
    src,
    startMs,
    frameAt,
    material,
    readyObjectRef: readyRef,
    onPending,
    onBound,
  });

  useLayoutEffect(() => {
    if (!info) return;
    // Pre-flipped clip bitmaps put the source's bottom row at v=0, but glTF screens have v=0 at the top; flip V in the baked crop (see engine/screenFit.ts).
    const map = screenUvMap(info.width / info.height, screenAspect, true, turns);
    clipCropRef.current = map;
    if (boundRef.current || isExporting()) for (const mesh of screens) bakeScreenUvs(mesh, map);
  }, [info, screens, screenAspect, turns]);

  return <group ref={readyRef} />;
}

/** Image media: a static texture on the screen material (the DeviceMockup path). A missing asset degrades to an untextured screen; never tear down the canvas tree. */
function ScreenImage(props: {
  src: string;
  material: MeshBasicMaterial;
  screens: Mesh[];
  screenAspect: number;
  turns: ScreenTurns;
  levelRef: MutableRefObject<number>;
  projectId: string;
}) {
  const { src, projectId, ...rest } = props;
  useAssetRevision(projectId, src);
  let url: string | null = null;
  try {
    url = resolveAssetUrl(projectId, src);
  } catch (e) {
    console.warn(`[device] screen image "${src}" unresolved:`, e);
  }
  if (!url) return null;
  return <ScreenImageLoaded url={url} {...rest} />;
}

function ScreenImageLoaded(props: {
  url: string;
  material: MeshBasicMaterial;
  screens: Mesh[];
  screenAspect: number;
  turns: ScreenTurns;
  levelRef: MutableRefObject<number>;
}) {
  const { url, material, screens, screenAspect, turns, levelRef } = props;
  const loaded = useImageSource(url);
  const tex = useScreenImageTexture(loaded);

  useLayoutEffect(() => {
    material.map = tex;
    material.color.setScalar(levelRef.current);
    material.needsUpdate = true;
    const image = tex.image as { width?: number; height?: number } | undefined;
    const aspect = image?.width && image?.height ? image.width / image.height : screenAspect;
    const map = screenUvMap(aspect, screenAspect, false, turns);
    for (const mesh of screens) bakeScreenUvs(mesh, map);
  }, [tex, material, screens, screenAspect, turns, levelRef]);

  return null;
}

/** One display's media mount: video, image, or nothing (the material stays black). */
function ScreenMedia(props: {
  media: DeviceMediaSpec | undefined;
  material: MeshBasicMaterial;
  screens: Mesh[];
  screenAspect: number;
  turns: ScreenTurns;
  levelRef: MutableRefObject<number>;
  projectId: string;
  /** Added to a video's own start delay: when a foldable opened, for `startOn: "open"`. */
  startOffsetMs?: number;
}) {
  const { media, projectId, startOffsetMs = 0, ...screen } = props;
  if (media?.kind === "video") {
    // Only a retimed screen leaves the legacy startMs mapping.
    const frameAt = hasPlaybackKeys(media)
      ? (localMs: number, info: { fps: number; frameCount: number }) =>
          deviceClipFrameIndex(localMs, startOffsetMs, media, info.fps, info.frameCount)
      : undefined;
    return (
      <ScreenVideo
        src={media.src}
        startMs={startOffsetMs + (media.startMs ?? 0)}
        frameAt={frameAt}
        {...screen}
      />
    );
  }
  if (media?.kind === "image") {
    return (
      <AssetBoundary key={media.src} label={media.src}>
        <ScreenImage src={media.src} projectId={projectId} {...screen} />
      </AssetBoundary>
    );
  }
  return null;
}

/** The pillar device primitive: the export preamble awaits `preloadCatalogModels` / `prepareExportClips` / `preloadProjectImages` so every frame renders synchronously after load; see docs/determinism.md and docs/decisions.md. */
export function Device(props: DeviceProps) {
  const {
    id,
    model,
    colour,
    media,
    coverMedia,
    placement = {},
    motion = { preset: "none" },
    shadow,
    lit,
    lidDeg,
    foldDeg,
    bothScreensOn = false,
    foldTransition,
    motionBlur,
    finish,
    children,
  } = props;
  // The layout stamp wins over the scalar fields (see DevicePlacement.resolvedLayout).
  const position = placement.resolvedLayout?.position ?? placement.position ?? [0, 0, 0];
  const rotationDeg = placement.resolvedLayout?.rotationDeg ?? placement.rotationDeg ?? [0, 0, 0];
  const scale = placement.resolvedLayout?.scale ?? placement.scale ?? 1;
  const ground = placement.ground ?? false;

  const { localMs } = useTimeline(motionBlurScale(motionBlur));
  const contextProjectId = useContext(ProjectIdContext);
  const storeProjectId = useEditorStore((s) => s.projectId);
  const projectId = contextProjectId ?? storeProjectId;
  const groupRef = useRef<Group>(null);

  const ctx = useSceneContext();
  const sceneIndex = ctx?.index;
  const screenTaps = useHasScreenTaps(id);
  // The gizmo drives the pose through state, not the group directly: the clock re-renders this component every frame, which would stomp a mutated group. Never reaches an export (the gizmo unmounts when `exportPreamble` clears the selection, and `isExporting` is the belt to that brace).
  const [drag, setDrag] = useState<DevicePose | null>(null);
  const [gizmoResetKey, setGizmoResetKey] = useState(0);
  const activeCommitId = useRef<number | null>(null);
  const requestedCommitIds = useRef(new Set<number>());
  const selected = useDeviceEditStore((s) => s.selected);
  const acknowledgements = useDeviceEditStore((s) => s.acknowledgements);
  const sectionOpen = useGizmoSectionOpen("devices");
  const exporting = isExporting();
  // What a click selects, or null for a hand-authored device and for a comparison's B side (which edits through the compare drill, so a write would land on the wrong doc).
  const editTarget =
    id !== undefined && sceneIndex !== undefined && ctx?.side === undefined
      ? { sceneIndex, deviceId: id }
      : null;
  const editable = editTarget !== null;
  const gizmoOn =
    !exporting &&
    editTarget !== null &&
    sectionOpen &&
    selected?.sceneIndex === editTarget.sceneIndex &&
    selected.deviceId === editTarget.deviceId;
  const dragged = drag && !exporting ? drag : null;
  const committed: DevicePose = { position, rotationDeg, scale };
  const raw = dragged ?? committed;
  // `patchDoc` is async, so the drag pose holds until the COMMITTED placement changes (a commit, a slider, a preset or an undo), never on pointer-up.
  const poseKey = `${position.join()}|${rotationDeg.join()}|${scale}`;
  // An animated placement changes poseKey every tick, so only a live drag may queue a render.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the committed pose IS the clear signal
  useEffect(() => {
    if (drag) setDrag(null);
  }, [poseKey]);
  useEffect(() => {
    if (!gizmoOn) {
      activeCommitId.current = null;
      setDrag(null);
    }
  }, [gizmoOn]);
  useEffect(() => {
    if (!editable) return;
    for (const [rawCommitId, acknowledgement] of Object.entries(acknowledgements)) {
      const commitId = Number(rawCommitId);
      const disposition = deviceAcknowledgementDisposition(
        acknowledgement,
        commitId,
        sceneIndex,
        id,
        editable,
        requestedCommitIds.current,
        activeCommitId.current,
      );
      if (disposition === "ignore") continue;
      requestedCommitIds.current.delete(commitId);
      if (disposition === "clear-preview") {
        activeCommitId.current = null;
        setDrag(null);
        setGizmoResetKey((key) => key + 1);
      }
      useDeviceEditStore.getState().clearAcknowledgement(commitId);
    }
  }, [acknowledgements, editable, id, sceneIndex]);
  const renderedMotion = deviceMotionForRender(motion, sectionOpen, exporting);
  const introMs =
    motion.preset === "tilt-reveal"
      ? (motion.durationMs ?? 1000)
      : motion.preset === "push-in"
        ? (motion.durationMs ?? 1200)
        : null;
  useEffect(() => {
    if (sceneIndex === undefined || introMs === null) return;
    return registerPresentTiming(sceneIndex, { kind: "device-motion", toMs: introMs });
  }, [sceneIndex, introMs]);

  // Staged scenes light themselves; the bundled lit set stands down by default.
  const staged = useSceneStaged();
  const isLit = lit ?? !staged;
  // The shared studio environment so the titanium reads as metal (built once, never per frame).
  useStudioEnvironment(isLit);
  // Map-shadowed stages add real cast/receive shadows; the independent presentation shadow remains governed only by shadow.
  const mapShadows = useStageMapShadows();
  const stageFloorY = useStageFloorY();
  const shadowMode = effectiveDeviceShadowMode(shadow);

  const renderModel = resolveAvailableDeviceId(model);
  const activeSpec = DEVICE_CATALOG[renderModel];
  useEffect(() => {
    if (renderModel !== model) {
      console.warn(`Device: model "${model}" is unavailable in this build, using Android`);
    }
  }, [model, renderModel]);

  const { scene, animations } = useGLTF(activeSpec.glbUrl);
  const finishKey = finish === undefined ? "" : JSON.stringify(finish);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the serialised finish is the identity
  const finishSpec = useMemo(() => resolveDeviceFinish(finish), [finishKey]);
  const specularAA = useEffectsStore((s) => s.renderSettings.specularAA === true);
  // Memoised because custom tints mint a fresh spec per call, and colourSpec keys the clone below.
  const colourSpec = useMemo(() => deviceColour(activeSpec, colour), [activeSpec, colour]);

  // The media material is owned here (StrictMode-safe, see VideoClip) and starts black so a device with no media, or frames not yet bound, shows a dark plausible screen.
  // Only a foldable's displays take the blur handover patch; every other device keeps the stock material and its program.
  const foldMainAspect = activeSpec.fold ? activeSpec.screen.aspect : undefined;
  const foldCoverAspect = activeSpec.fold ? activeSpec.coverScreen?.aspect : undefined;
  const screenMaterial = useMemo(() => {
    const m = new MeshBasicMaterial({ color: new Color(0x000000) });
    m.toneMapped = false;
    if (foldMainAspect !== undefined) applyFoldScreenShader(m, foldMainAspect);
    return m;
  }, [foldMainAspect]);
  useLayoutEffect(() => () => screenMaterial.dispose(), [screenMaterial]);
  // A foldable's outside display; black until it has media, like the primary.
  const coverMaterial = useMemo(() => {
    const m = new MeshBasicMaterial({ color: new Color(0x000000) });
    m.toneMapped = false;
    if (foldCoverAspect !== undefined) applyFoldScreenShader(m, foldCoverAspect);
    return m;
  }, [foldCoverAspect]);
  useLayoutEffect(() => () => coverMaterial.dispose(), [coverMaterial]);
  const displays = useMemo(
    () => ({ main: screenMaterial, cover: coverMaterial }),
    [screenMaterial, coverMaterial],
  );
  // Display brightness, 0 off to 1 lit; a foldable's fold angle drives them, every other device holds 1.
  const screenLevel = useRef(1);
  const coverLevel = useRef(1);

  // Clone once per (model, colour) since drei's glTF cache is shared: hide helper nodes, swap the display material, and give every lit material a private clone (Object3D.clone shares materials) so colour overrides and GSAA apply without touching the shared cache that DeviceMockup/HeroObject also read; then recentre + auto-fit.
  const { root, fit, screens, coverScreens, lidNode, lidBaseX, bodySize, foldChannels, foldEye } =
    useMemo(() => {
      // Object3D.clone leaves skinned meshes bound to the cached skeleton; only a foldable pays for the rebinding clone, so every other device keeps its exact path.
      const clone = activeSpec.fold ? cloneSkinned(scene) : scene.clone(true);
      const screens: Mesh[] = [];
      const coverScreens: Mesh[] = [];
      const hide: Object3D[] = [];
      let lidNode: Object3D | null = null;
      const prepared = new Map<Material, Material>();
      clone.traverse((obj: Object3D) => {
        if (HIDDEN_NODES.has(obj.name)) {
          hide.push(obj);
          return;
        }
        if (activeSpec.lid && obj.name === activeSpec.lid.node) lidNode = obj;
        const mesh = obj as Mesh;
        if (!mesh.isMesh) return;
        // A skinned mesh culls against its rest-pose bounds, which a fold leaves far behind.
        if ((mesh as SkinnedMesh).isSkinnedMesh) mesh.frustumCulled = false;
        const name = materialName(mesh.material);
        if (name === activeSpec.screen.material) {
          mesh.material = screenMaterial;
          screens.push(mesh);
          return;
        }
        if (activeSpec.coverScreen && name === activeSpec.coverScreen.material) {
          mesh.material = coverMaterial;
          coverScreens.push(mesh);
          return;
        }
        if (Array.isArray(mesh.material)) return;
        let preparedMaterial = prepared.get(mesh.material);
        if (!preparedMaterial) {
          preparedMaterial = mesh.material.clone();
          const override = name ? colourSpec.overrides[name] : undefined;
          if (override?.color) {
            (preparedMaterial as unknown as { color?: Color }).color?.set(override.color);
          }
          const std = preparedMaterial as MeshStandardMaterial;
          if (override?.roughness !== undefined) std.roughness = override.roughness;
          if (override?.metalness !== undefined) std.metalness = override.metalness;
          const finished = finishSpec
            ? applyDeviceFinish(
                preparedMaterial,
                name,
                activeSpec.id,
                finishSpec,
                clone,
                specularAA,
              )
            : null;
          if (finished) preparedMaterial = finished;
          else applyDeviceGsaa(preparedMaterial, specularAA);
          prepared.set(mesh.material, preparedMaterial);
        }
        mesh.material = preparedMaterial;
      });
      for (const obj of hide) obj.removeFromParent();
      if (finishSpec) addScreenCoats(screens, finishSpec, specularAA);

      clone.updateMatrixWorld(true);
      const box = new Box3().setFromObject(clone);
      const size = box.getSize(new Vector3());
      const center = box.getCenter(new Vector3());
      clone.position.sub(center);
      const fitAxis = activeSpec.fit?.axis ?? "height";
      const fitTarget = activeSpec.fit?.target ?? TARGET_WORLD_HEIGHT;
      const fit =
        fitAxis === "width"
          ? size.x > 1e-6
            ? fitTarget / size.x
            : 1
          : size.y > 1e-6
            ? fitTarget / size.y
            : 1;
      // The hinge's authored rotation; the lid effect scales it by lidDeg / openDeg.
      const lidBaseX = lidNode ? (lidNode as Object3D).rotation.x : 0;
      // Perf-probe marker: the no-devices elimination pass hides these roots.
      clone.userData.kookaburraDevice = true;
      return {
        root: clone,
        fit,
        screens,
        coverScreens,
        lidNode,
        lidBaseX,
        bodySize: [size.x, size.y, size.z] as V3,
        ...bindFoldRig(clone, animations, activeSpec, screens, coverScreens, {
          main: screenMaterial,
          cover: coverMaterial,
        }),
      };
    }, [
      scene,
      animations,
      activeSpec,
      colourSpec,
      screenMaterial,
      coverMaterial,
      finishSpec,
      specularAA,
    ]);
  const fittedHeight = deviceFittedHeight(activeSpec.id);

  // The opt-in keyframe track: a delta on the resolved placement, sampled before the motion presets so both layer.
  const sceneDoc = useContext(SceneDocContext);
  const layoutFormat = useLayoutFormat();
  const track = useMemo(
    () => resolveDeviceTrack(sceneDoc ?? undefined, layoutFormat),
    [sceneDoc, layoutFormat],
  );
  const authoredLidDeg = lidDeg ?? activeSpec.lid?.defaultDeg;
  const authoredFoldDeg = activeSpec.fold ? (foldDeg ?? activeSpec.fold.defaultDeg) : undefined;
  const keyed = deviceTrackPoseAt(track, id ?? "", localMs, authoredLidDeg, authoredFoldDeg);

  // Lid angle: the doc's pose, or the track's when a key holds one; a pure function of the frame either way, applied pre-paint.
  const renderedLidDeg = keyed.lidDeg ?? authoredLidDeg;
  useLayoutEffect(() => {
    if (!lidNode || !activeSpec.lid) return;
    const open = Math.max(
      0,
      Math.min(activeSpec.lid.openDeg, renderedLidDeg ?? activeSpec.lid.defaultDeg),
    );
    (lidNode as Object3D).rotation.x = lidBaseX * (open / activeSpec.lid.openDeg);
  }, [lidNode, lidBaseX, renderedLidDeg, activeSpec]);

  // Fold: the doc's angle, or the track's when a key holds one. The clip is keyed one frame per degree with the camera half baked static, so posing is a lookup, pure per frame and applied pre-paint like the lid.
  const fold = activeSpec.fold;
  const renderedFoldDeg = fold
    ? clampFoldDeg(fold, keyed.foldDeg ?? authoredFoldDeg ?? fold.defaultDeg)
    : undefined;
  useLayoutEffect(() => {
    if (!fold || renderedFoldDeg === undefined) return;
    const time = renderedFoldDeg / fold.degPerSecond;
    for (const channel of foldChannels) {
      channel.node[channel.path].fromArray(channel.evaluate(time) as number[]);
    }
  }, [fold, foldChannels, renderedFoldDeg]);
  // The handover: brightness and the blur front are set here each frame as CPU-written uniforms, and the brightness is read back by the async media binds, which would otherwise force a display to full white after this ran.
  const switchDeg = foldTransition?.switchDeg;
  const handoverOn = foldTransition?.enabled;
  const handoverIntensity = foldTransition?.intensity;
  const handoverBlur = foldTransition?.blur;
  const handoverDarken = foldTransition?.darken;
  // The fold animation in progress, if any: the handover plays against its range and rests otherwise, so a held Book or Flex pose is simply lit and sharp.
  const foldRange = fold
    ? deviceFoldRangeAt(track, id ?? "", localMs, authoredFoldDeg ?? fold.defaultDeg)
    : null;
  const foldClosedDeg = foldRange?.closedDeg;
  const foldOpenDeg = foldRange?.openDeg;
  // Keyed screen power dims each display towards black on top of the handover, the same fade.
  const mainPower = Math.min(1, Math.max(0, keyed.screenPower ?? 1));
  const coverPower = Math.min(1, Math.max(0, keyed.coverPower ?? 1));
  useLayoutEffect(() => {
    if (!fold || !foldEye || renderedFoldDeg === undefined) return;
    const state = foldScreensAt(
      renderedFoldDeg,
      foldClosedDeg !== undefined && foldOpenDeg !== undefined
        ? { closedDeg: foldClosedDeg, openDeg: foldOpenDeg }
        : null,
      {
        switchDeg,
        enabled: handoverOn,
        intensity: handoverIntensity,
        blur: handoverBlur,
        darken: handoverDarken,
      },
      bothScreensOn,
      fold.anchorSide,
      fold.coverHingeEdge === "left",
    );
    screenLevel.current = state.main.level * mainPower;
    coverLevel.current = state.cover.level * coverPower;
    // The eye faces the device's visible centre, which the auto-centre keeps on the origin: the root's shift, undone.
    foldEye.x = -foldCentreOffset(fold, renderedFoldDeg) / fit;
    setFoldScreenState(screenMaterial, state.main, foldEye);
    setFoldScreenState(coverMaterial, state.cover, foldEye);
    // A display with no media stays black, so only a bound map takes the level.
    if (screenMaterial.map) screenMaterial.color.setScalar(screenLevel.current);
    if (coverMaterial.map) coverMaterial.color.setScalar(coverLevel.current);
  }, [
    fold,
    foldEye,
    fit,
    foldClosedDeg,
    foldOpenDeg,
    renderedFoldDeg,
    switchDeg,
    handoverOn,
    handoverIntensity,
    handoverBlur,
    handoverDarken,
    bothScreensOn,
    mainPower,
    coverPower,
    screenMaterial,
    coverMaterial,
  ]);
  useLayoutEffect(() => {
    if (fold) return;
    screenLevel.current = mainPower;
    if (screenMaterial.map) screenMaterial.color.setScalar(mainPower);
  }, [fold, mainPower, screenMaterial]);
  // "Start when opened": a pure function of the track, so preview and export agree on the inside video's first frame.
  const openedAtMs = useMemo(() => {
    if (!fold || media?.startOn !== "open") return 0;
    const own = authoredFoldDeg ?? fold.defaultDeg;
    const untilMs = track?.keys.at(-1)?.tMs ?? 0;
    const foldDegAt = (ms: number) =>
      clampFoldDeg(fold, deviceTrackPoseAt(track, id ?? "", ms, undefined, own).foldDeg ?? own);
    return foldOpenedAtMs(foldDegAt, untilMs, resolveFoldSwitchDeg({ switchDeg }), FPS) ?? 0;
  }, [fold, media?.startOn, authoredFoldDeg, track, id, switchDeg]);
  // Closed, the device covers only its camera half, so it glides back onto its own origin as it folds.
  const foldCentreX =
    fold && renderedFoldDeg !== undefined ? foldCentreOffset(fold, renderedFoldDeg) : 0;

  // Real shadows on map-shadowed stages flip the private clone's meshes; inert (no recompiles, no shadow passes) for unstaged scenes, where no shadow-casting light exists.
  useLayoutEffect(() => {
    root.traverse((obj) => {
      const mesh = obj as Mesh;
      if (mesh.isMesh) {
        mesh.castShadow = mapShadows;
        mesh.receiveShadow = mapShadows;
      }
    });
  }, [root, mapShadows]);

  // Motion presets: pure functions of the timeline value, never the wall clock.
  const t = localMs / 1000;
  let spinY = 0;
  let floatY = 0;
  let introScale = 1;
  let introRotX = 0;
  let introRotY = 0;
  switch (renderedMotion.preset) {
    case "turntable": {
      const rate = (renderedMotion.degPerSec ?? 18) * DEG2RAD;
      // Slideshow holds are open-ended, where an endless 360 spin distracts; sway 45 degrees each way instead, with the peak sway speed matching the authored spin rate. Video playback and export keep the true turntable.
      spinY = presentSlideshowActive()
        ? TURNTABLE_SWAY_RAD * Math.sin((rate / TURNTABLE_SWAY_RAD) * t)
        : rate * t;
      break;
    }
    case "float":
      // Rises from the resting pose to amplitude and back, never below it: devices sit on the stage floor, so the old symmetric sine clipped through on the down half.
      floatY =
        (renderedMotion.amplitude ?? 0.12) *
        0.5 *
        (1 - Math.cos(TWO_PI * (renderedMotion.hz ?? 0.4) * t));
      break;
    case "tilt-reveal": {
      // Entrance: eases from tilted-away to the resting pose, then holds.
      const p = ease("outCubic", Math.min(1, localMs / (renderedMotion.durationMs ?? 1000)));
      introRotX = (1 - p) * -14 * DEG2RAD;
      introRotY = (1 - p) * -40 * DEG2RAD;
      break;
    }
    case "push-in": {
      // Entrance: slightly small and angled, easing up to full framing.
      const p = ease("outCubic", Math.min(1, localMs / (renderedMotion.durationMs ?? 1200)));
      introScale = 0.86 + 0.14 * p;
      introRotY = (1 - p) * -8 * DEG2RAD;
      break;
    }
    default:
      break;
  }

  // The keyed scale carries the device AND its grounding, so a scaled key still stands on the floor.
  const animatedScale = raw.scale * keyed.scale;
  // The floor and grounding follow the pose's lowest point: the placement and keys, never the motion presets, which play above it.
  const posedRotation = (pose: DevicePose): V3 => [
    (pose.rotationDeg[0] + keyed.rotationDeg[0]) * DEG2RAD,
    (pose.rotationDeg[1] + keyed.rotationDeg[1]) * DEG2RAD,
    (pose.rotationDeg[2] + keyed.rotationDeg[2]) * DEG2RAD,
  ];
  const rawRotation = posedRotation(raw);
  const floorShift = (pose: DevicePose): number =>
    devicePoseFloorShift(activeSpec, {
      scale: pose.scale * keyed.scale,
      rotation: pose === raw ? rawRotation : posedRotation(pose),
      offset: [0, 0, 0],
      introScale: 1,
      lidDeg: keyed.lidDeg ?? 0,
      foldDeg: renderedFoldDeg ?? 0,
    });
  const groundY = -(fittedHeight / 2) * animatedScale - GROUND_EPSILON + floorShift(raw);
  // "auto" media reads the same pose, so a device turned on its side shows its media upright.
  const mainMedia = fallbackScreenMedia(model, renderModel, media, coverMedia);
  const mainTurns = screenTurns(mainMedia?.rotateDeg, rawRotation);
  const coverTurns = screenTurns(coverMedia?.rotateDeg, rawRotation);
  // Everything the inner group applies, handed to the shadow projector so the cast follows the pose.
  const shadowPose: ShadowPose = {
    scale: animatedScale,
    rotation: [
      (raw.rotationDeg[0] + keyed.rotationDeg[0]) * DEG2RAD + introRotX,
      (raw.rotationDeg[1] + keyed.rotationDeg[1]) * DEG2RAD + spinY + introRotY,
      (raw.rotationDeg[2] + keyed.rotationDeg[2]) * DEG2RAD,
    ],
    offset: [keyed.offset[0], keyed.offset[1] + floatY, keyed.offset[2]],
    introScale,
    lidDeg: keyed.lidDeg ?? 0,
    foldDeg: renderedFoldDeg ?? 0,
  };
  // Grounded placement: the pure anchor resolver is shared with object-bound camera aims.
  const grounded = (pose: DevicePose): V3 =>
    resolveDeviceWorldAnchor(
      { model: activeSpec.id },
      {
        position: pose.position,
        rotationDeg: pose.rotationDeg,
        scale: pose.scale * keyed.scale,
        ground,
      },
      stageFloorY,
      ground ? floorShift(pose) : 0,
    ) ?? pose.position;
  const renderedCommitted = { ...committed, position: grounded(committed) };
  const groupPosition =
    dragged && deviceGizmoMovedY(dragged, renderedCommitted) ? dragged.position : grounded(raw);

  return (
    <>
      <group ref={groupRef} position={groupPosition}>
        {isLit && (
          <>
            <ambientLight intensity={0.7} />
            <directionalLight position={[4, 6, 5]} intensity={2.4} />
            <directionalLight position={[-5, 2, -3]} intensity={0.9} />
          </>
        )}
        {shadowMode !== "none" && (
          <DeviceShadow spec={activeSpec} mode={shadowMode} pose={shadowPose} groundY={groundY} />
        )}
        {/* Float rides an inner group; the shadow reads its pose instead of riding with it, so the receiver stays on the floor while the occluder lifts. */}
        <group
          position={[keyed.offset[0], keyed.offset[1] + floatY, keyed.offset[2]]}
          rotation={[
            (raw.rotationDeg[0] + keyed.rotationDeg[0]) * DEG2RAD + introRotX,
            (raw.rotationDeg[1] + keyed.rotationDeg[1]) * DEG2RAD + spinY + introRotY,
            (raw.rotationDeg[2] + keyed.rotationDeg[2]) * DEG2RAD,
          ]}
          scale={introScale}
        >
          {(children != null || screenTaps) && (
            <group scale={animatedScale}>
              <DeviceScreenContext.Provider
                value={{ model, renderModel, lidDeg: renderedLidDeg, foldDeg: renderedFoldDeg }}
              >
                <DeviceDisplaysContext.Provider value={displays}>
                  {children}
                  {screenTaps && id !== undefined && <DeviceScreenTaps deviceId={id} />}
                </DeviceDisplaysContext.Provider>
              </DeviceScreenContext.Provider>
            </group>
          )}
          <group scale={animatedScale * fit}>
            {fold ? (
              // The fit scale sits outside, so a fitted-unit shift divides back into model units.
              <group position={[foldCentreX / fit, 0, 0]}>
                <primitive object={root} />
              </group>
            ) : (
              <primitive object={root} />
            )}
            {editTarget && (
              <SceneOutline
                size={
                  fold && renderedFoldDeg !== undefined
                    ? [foldVisibleWidth(fold, renderedFoldDeg) / fit, bodySize[1], bodySize[2]]
                    : bodySize
                }
                domain="devices"
                selected={gizmoOn}
                onSelect={() => useDeviceEditStore.getState().select(editTarget)}
              />
            )}
          </group>
        </group>
        <ScreenMedia
          media={mainMedia}
          material={screenMaterial}
          screens={screens}
          screenAspect={activeSpec.screen.aspect}
          turns={mainTurns}
          levelRef={screenLevel}
          projectId={projectId}
          startOffsetMs={openedAtMs}
        />
        {activeSpec.coverScreen && (
          <ScreenMedia
            media={coverMedia}
            material={coverMaterial}
            screens={coverScreens}
            screenAspect={activeSpec.coverScreen.aspect}
            turns={coverTurns}
            levelRef={coverLevel}
            projectId={projectId}
          />
        )}
      </group>
      {editTarget && gizmoOn && !exporting && (
        <DeviceGizmo
          deviceId={editTarget.deviceId}
          sceneIndex={editTarget.sceneIndex}
          committed={committed}
          rendered={renderedCommitted}
          resetKey={gizmoResetKey}
          onDrag={(pose) => {
            if (pose) activeCommitId.current = null;
            setDrag(pose);
          }}
          onCommitRequested={(commitId) => {
            requestedCommitIds.current.add(commitId);
            activeCommitId.current = commitId;
          }}
        />
      )}
    </>
  );
}

/** Host-side devices for scenes whose TSX never wires `useSceneDevices` (mounted by App's SceneHost, never scene TSX): reads the doc directly so it can't register as a consumer itself, and mirrors the device template's portrait scale so Add device looks the same on any scene kind. A `deviceLayout` block routes through `resolveDeviceLayout` instead; block-less scenes keep the legacy path byte-identically. */
export function DevicesFallback() {
  const doc = useContext(SceneDocContext);
  const sceneIndex = useSceneContext()?.index;
  const consumed = useSceneConsumesDevices(sceneIndex);
  const format = useFormat();
  const portrait = format.aspect < 1;
  const devices = doc?.devices ?? [];
  const layout = doc?.deviceLayout;
  if (consumed || devices.length === 0) return null;
  if (layout) {
    const placements = resolveDeviceLayout(devices, layout, format);
    return (
      <>
        {devices.map((d, i) => (
          <Device key={d.id} {...(d as SceneDeviceProps)} placement={placements[i]} />
        ))}
      </>
    );
  }
  return (
    <>
      {devices.map((d) => (
        <Device
          key={d.id}
          {...(d as SceneDeviceProps)}
          placement={{
            ...d.placement,
            scale: (d.placement?.scale ?? 1) * (portrait ? 0.8 : 0.92),
          }}
        />
      ))}
    </>
  );
}

// Warm drei's cache so the first render has geometry ready; the export preamble awaits `preloadCatalogModels()` for the hard barrier.
{
  const urls = new Set(AVAILABLE_DEVICE_IDS.map((id) => DEVICE_CATALOG[id].glbUrl));
  for (const url of urls) useGLTF.preload(url);
}
