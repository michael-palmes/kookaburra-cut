import {
  BoxGeometry,
  Color,
  Group,
  Mesh,
  MeshStandardMaterial,
  type Object3D,
  PerspectiveCamera,
  PointLight,
  Scene,
  Texture,
  type WebGLRenderer,
  WebGLRenderTarget,
} from "three";
import { afterEach, describe, expect, it } from "vitest";
import { NONE_SOURCE } from "./environments";
import { setExporting } from "./exportState";
import { registerSceneHost, type SceneHostHandle, unregisterSceneHost } from "./sceneHostRegistry";
import { compileSceneShaders, createShaderWarmup } from "./shaderWarmup";

interface Compiled {
  index: number | null;
  target: WebGLRenderTarget | null;
  shown: number[];
  visited: Object3D[];
  visitedVisible: number;
  environment: Texture | null;
}

interface FakeProgram {
  program: object | undefined;
  ready: boolean;
  reads: number;
  isReady(): boolean;
  getUniforms(): void;
  getAttributes(): void;
}

function stage(count: number) {
  const scene = new Scene();
  const shared = new Texture();
  scene.environment = shared;
  scene.background = new Color("#123456");
  const hosts: SceneHostHandle[] = [];
  for (let index = 0; index < count; index++) {
    const group = new Group();
    group.add(new Mesh(new BoxGeometry(), new MeshStandardMaterial()), new PointLight());
    scene.add(group);
    hosts.push({ index, id: `s${index}`, startMs: index * 1000, durationMs: 1000, group });
  }
  return { scene, shared, hosts, camera: new PerspectiveCamera() };
}

function fakeRenderer(hosts: readonly SceneHostHandle[], scene: Scene, parallel = true) {
  const calls: Compiled[] = [];
  const programs: FakeProgram[] = [];
  const outer = new WebGLRenderTarget(4, 4);
  let target: WebGLRenderTarget | null = outer;
  const gl = {
    info: { programs },
    extensions: { has: (name: string) => parallel && name === "KHR_parallel_shader_compile" },
    getRenderTarget: () => target,
    setRenderTarget: (next: WebGLRenderTarget | null) => {
      target = next;
    },
    compile: (subject: Object3D) => {
      const visited: Object3D[] = [];
      subject.traverse((o) => visited.push(o));
      let visitedVisible = 0;
      subject.traverseVisible(() => visitedVisible++);
      const host = hosts.find((h) => h.group === visited[0]);
      calls.push({
        index: host?.index ?? null,
        target,
        shown: hosts.filter((h) => h.group.visible).map((h) => h.index),
        visited,
        visitedVisible,
        environment: scene.environment,
      });
      const program: FakeProgram = {
        program: {},
        ready: false,
        reads: 0,
        isReady: () => program.ready,
        getUniforms: () => {
          program.reads++;
        },
        getAttributes: () => {},
      };
      programs.push(program);
      return new Set();
    },
  };
  return { gl: gl as unknown as WebGLRenderer, calls, programs, outer, target: () => target };
}

describe("compileSceneShaders", () => {
  it("compiles one host for the canvas and a linear target with only it shown, then restores", () => {
    const { scene, shared, hosts, camera } = stage(3);
    hosts[0].group.visible = true;
    hosts[1].group.visible = false;
    const background = scene.background;
    const { gl, calls, programs, outer, target } = fakeRenderer(hosts, scene);
    const earlier = { program: {} } as FakeProgram;
    programs.push(earlier);

    const fresh = compileSceneShaders(gl, scene, camera, hosts, hosts[1], {
      background: new Color("#ffffff"),
      environmentSource: NONE_SOURCE,
    });

    expect(calls.map((c) => c.index)).toEqual([1, 1]);
    expect(calls[0].target).toBeNull();
    expect(calls[1].target).toBeInstanceOf(WebGLRenderTarget);
    expect(calls[1].target).not.toBe(outer);
    for (const call of calls) {
      expect(call.shown).toEqual([1]);
      expect(call.environment).toBeNull();
      expect(call.visitedVisible).toBe(0);
      expect(call.visited).toContain(hosts[1].group.children[0]);
      expect(call.visited.some((o) => hosts[0].group.children.includes(o))).toBe(false);
    }
    expect(fresh).toEqual(programs.slice(1));
    expect(hosts.map((h) => h.group.visible)).toEqual([true, false, true]);
    expect(scene.environment).toBe(shared);
    expect(scene.background).toBe(background);
    expect(target()).toBe(outer);
  });
});

describe("createShaderWarmup", () => {
  const keys: string[] = [];
  afterEach(() => {
    for (const key of keys.splice(0)) unregisterSceneHost(key);
  });

  function registered(count: number) {
    const s = stage(count);
    s.hosts.forEach((h, i) => {
      keys.push(`warm-${i}`);
      registerSceneHost(`warm-${i}`, h);
    });
    return s;
  }

  it("warms the next scene once, after the current one holds alone for the steady frames", () => {
    const { scene, hosts, camera } = registered(3);
    const { gl, calls } = fakeRenderer(hosts, scene);
    const warm = createShaderWarmup(3);
    const frame = (drawn: number[]) => warm(gl, scene, camera, drawn, () => undefined);

    frame([0]);
    frame([0]);
    expect(calls).toEqual([]);
    frame([0]);
    expect(calls.map((c) => c.index)).toEqual([1, 1]);
    for (let i = 0; i < 5; i++) frame([0]);
    expect(calls).toHaveLength(2);

    frame([0, 1]);
    frame([1]);
    frame([1]);
    frame([1]);
    expect(calls.map((c) => c.index)).toEqual([1, 1, 2, 2]);

    frame([0]);
    frame([0]);
    frame([0]);
    frame([2]);
    frame([2]);
    frame([2]);
    expect(calls).toHaveLength(4);
  });

  it("reads each compiled program back once it is ready, a few a frame", () => {
    const { scene, hosts, camera } = registered(3);
    const { gl, programs } = fakeRenderer(hosts, scene);
    const warm = createShaderWarmup(1);
    const frame = () => warm(gl, scene, camera, [], () => undefined);

    warm(gl, scene, camera, [0], () => undefined);
    warm(gl, scene, camera, [1], () => undefined);
    expect(programs).toHaveLength(4);
    frame();
    expect(programs.map((p) => p.reads)).toEqual([0, 0, 0, 0]);

    for (const p of programs) p.ready = true;
    programs[3].program = undefined;
    frame();
    expect(programs.map((p) => p.reads)).toEqual([1, 1, 0, 0]);
    frame();
    frame();
    expect(programs.map((p) => p.reads)).toEqual([1, 1, 1, 0]);
  });

  it("leaves programs to their first draw without parallel compiles", () => {
    const { scene, hosts, camera } = registered(2);
    const { gl, programs } = fakeRenderer(hosts, scene, false);
    const warm = createShaderWarmup(1);
    warm(gl, scene, camera, [0], () => undefined);
    for (const p of programs) p.ready = true;
    warm(gl, scene, camera, [], () => undefined);
    expect(programs).toHaveLength(2);
    expect(programs.map((p) => p.reads)).toEqual([0, 0]);
  });

  it("never warms while exporting", () => {
    const { scene, hosts, camera } = registered(2);
    const { gl, calls } = fakeRenderer(hosts, scene);
    const warm = createShaderWarmup(1);
    setExporting(true);
    try {
      warm(gl, scene, camera, [0], () => undefined);
    } finally {
      setExporting(false);
    }
    expect(calls).toEqual([]);
  });
});
