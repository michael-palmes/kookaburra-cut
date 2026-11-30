import {
  type Camera,
  type Group,
  HalfFloatType,
  type Object3D,
  type Scene,
  type WebGLProgram,
  type WebGLRenderer,
  WebGLRenderTarget,
} from "three";
import { getLoadedEnvironment } from "./environments";
import { isExporting } from "./exportState";
import { getSceneHosts, type SceneHostHandle } from "./sceneHostRegistry";
import { applySceneRenderState, type SceneRenderState } from "./sceneState";

type Program = WebGLProgram & { isReady(): boolean };

/** Programs a frame reads back once compiled (each read is a run of synchronous GL queries); only with parallel compiles, which say when a program is ready. */
const SETTLE_PER_FRAME = 2;

/** Frames a scene holds the screen alone before the one after it warms. */
export const WARM_STEADY_FRAMES = 30;

const linearTargets = new WeakMap<WebGLRenderer, WebGLRenderTarget>();

/** A 1×1 linear target: three compiles a target draw (a mirror, glass or effects pass) without tone mapping or the output encode, a second program per material. */
function linearTarget(gl: WebGLRenderer): WebGLRenderTarget {
  let target = linearTargets.get(gl);
  if (!target) {
    target = new WebGLRenderTarget(1, 1, { type: HalfFloatType, depthBuffer: false });
    linearTargets.set(gl, target);
  }
  return target;
}

/** Compiles `host`'s programs for the canvas and a linear target under the lights and render state it draws with (only it shown, its environment applied), then restores every value it touched. */
export function compileSceneShaders(
  gl: WebGLRenderer,
  scene: Scene,
  camera: Camera,
  hosts: readonly SceneHostHandle[],
  host: SceneHostHandle,
  state: SceneRenderState | undefined,
): Program[] {
  const known = new Set(gl.info.programs ?? []);
  const visible = hosts.map((h) => h.group.visible);
  const background = scene.background;
  const environment = scene.environment;
  const intensity = scene.environmentIntensity;
  const rotationYRad = scene.environmentRotation.y;
  const target = gl.getRenderTarget();
  // three gathers lights from the target scene's visible tree and again from the subject's, so the subject walks the host's materials and none of its lights.
  const subject = {
    traverse: (visit: (object: Object3D) => void) => host.group.traverse(visit),
    traverseVisible: () => {},
  } as unknown as Object3D;
  try {
    for (const h of hosts) h.group.visible = h === host;
    if (state) {
      applySceneRenderState(scene, state, { environment, intensity, rotationYRad }, (key) =>
        getLoadedEnvironment(gl, key),
      );
    }
    gl.setRenderTarget(null);
    gl.compile(subject, camera, scene);
    gl.setRenderTarget(linearTarget(gl));
    gl.compile(subject, camera, scene);
  } finally {
    gl.setRenderTarget(target);
    hosts.forEach((h, i) => {
      h.group.visible = visible[i];
    });
    scene.background = background;
    scene.environment = environment;
    scene.environmentIntensity = intensity;
    scene.environmentRotation.set(0, rotationYRad, 0);
  }
  return (gl.info.programs ?? []).filter((p) => !known.has(p)) as Program[];
}

/** A preview's shader warm-up: once one scene has held the screen alone for `steadyFrames` frames, the scene after it compiles its programs, each host once, so its first frame never stalls on them. Exports never warm. Call after each frame's render with the scenes it drew. */
export function createShaderWarmup(
  steadyFrames = WARM_STEADY_FRAMES,
): (
  gl: WebGLRenderer,
  scene: Scene,
  camera: Camera,
  drawn: readonly number[],
  stateFor: (index: number) => SceneRenderState | undefined,
) => void {
  const warmed = new WeakSet<Group>();
  let pending: Program[] = [];
  let shown = -1;
  let frames = 0;
  return (gl, scene, camera, drawn, stateFor) => {
    if (pending.length > 0 && !isExporting()) {
      let settled = 0;
      pending = pending.filter((program) => {
        if (!program.program) return false;
        if (settled >= SETTLE_PER_FRAME || !program.isReady()) return true;
        program.getUniforms();
        program.getAttributes();
        settled++;
        return false;
      });
    }
    const current = drawn.length === 1 && !isExporting() ? drawn[0] : -1;
    if (current !== shown) {
      shown = current;
      frames = 0;
    }
    if (current < 0 || ++frames !== steadyFrames) return;
    const hosts = getSceneHosts();
    const host = hosts.find((h) => h.index === current + 1 && h.side === undefined);
    if (!host || warmed.has(host.group)) return;
    warmed.add(host.group);
    const fresh = compileSceneShaders(gl, scene, camera, hosts, host, stateFor(host.index));
    if (gl.extensions.has("KHR_parallel_shader_compile")) pending.push(...fresh);
  };
}
