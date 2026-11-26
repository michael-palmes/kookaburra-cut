import { createHash } from "node:crypto";
import { ShaderLib, UniformsUtils } from "three";
import { describe, expect, it } from "vitest";
import { createStaggerTextMaterial, type StaggerMaterialFeatures } from "./staggerMaterial";

/** The derived GLSL a mount compiles, through the same onBeforeCompile chain three runs. */
function programOf(features: StaggerMaterialFeatures): { vertex: string; fragment: string } {
  const mat = createStaggerTextMaterial(features);
  const info = {
    vertexShader: ShaderLib.basic.vertexShader,
    fragmentShader: ShaderLib.basic.fragmentShader,
    uniforms: UniformsUtils.clone(ShaderLib.basic.uniforms),
  };
  (
    mat.material as unknown as { onBeforeCompile: (s: typeof info, r: unknown) => void }
  ).onBeforeCompile(info, {});
  mat.dispose();
  return { vertex: info.vertexShader, fragment: info.fragmentShader };
}

const hashOf = (features: StaggerMaterialFeatures) => {
  const { vertex, fragment } = programOf(features);
  return createHash("sha1").update(`${vertex}\n----\n${fragment}`).digest("hex").slice(0, 12);
};

// Pinned before the emphasis and typewriter features landed: gated features must leave these programs byte-identical.
const LEGACY_PROGRAMS: Array<[string, StaggerMaterialFeatures, string]> = [
  ["none", {}, "0e7e25f886e4"],
  ["shine", { shine: true }, "a60007647749"],
  ["axisY", { axis: "-y" }, "5877f31c2fa9"],
  ["twist", { twist: true }, "247f2636f437"],
  ["scatter", { scatter: true }, "2b6215152299"],
  ["pack", { pack: true }, "83f1204bae52"],
  ["echo +1", { echo: 1 }, "5a5f921c7d8d"],
  ["echo -1", { echo: -1 }, "ab41ac612b30"],
  ["glint", { shineTint: true, pack: true, shine: true }, "f84edc184b0e"],
  ["gradient", { gradient: true }, "6a7899381e3c"],
  ["arc", { arc: true }, "441df2d8097e"],
  ["exactText", { exactText: true }, "0e7e25f886e4"],
  ["shine + pack", { shine: true, pack: true }, "7ef5f127aa16"],
  ["pack + gradient", { pack: true, gradient: true }, "75cc798ed6c7"],
  ["twist + shine", { twist: true, shine: true }, "0460e0b0b62c"],
];

describe("stagger material programs", () => {
  it.each(LEGACY_PROGRAMS)("%s compiles its legacy source", (_name, features, hash) => {
    expect(hashOf(features)).toBe(hash);
    expect(hashOf({ ...features, emphasis: false, typeMask: false })).toBe(hash);
  });

  it("lines swaps only the walk key, on both chains", () => {
    for (const features of [{ lines: true }, { lines: true, pack: true }]) {
      const { vertex } = programOf(features);
      expect(vertex).toContain("uniform vec3 uGanLine;");
      expect(vertex).toContain("uGanLine.z * max(0.0, floor(");
    }
    expect(programOf({ lines: true, axis: "-y" }).vertex).not.toContain("uGanLine");
  });

  it("emphasis rewrites troika's edge offset per glyph on both chains", () => {
    for (const features of [{ emphasis: true }, { emphasis: true, pack: true }]) {
      const { vertex, fragment } = programOf(features);
      expect(vertex.indexOf("float ganEmphG;")).toBeGreaterThan(-1);
      expect(vertex.indexOf("float ganEmphG;")).toBeLessThan(
        vertex.indexOf("void troikaVertexTransform"),
      );
      expect(vertex).toContain("bounds.xy - (uTroikaEdgeOffset + ganEmphG) - uTroikaBlurRadius");
      expect(vertex).toContain("bounds.zw + (uTroikaEdgeOffset + ganEmphG) + uTroikaBlurRadius");
      expect(fragment).toContain("troikaGetEdgeAlpha(fragDistance, uTroikaEdgeOffset + vGanEmphW,");
      expect(fragment).toContain("gl_FragColor.rgb = uGanEmphColor;");
    }
    const pack = programOf({ emphasis: true, pack: true });
    expect(pack.fragment).toContain("uTroikaEdgeOffset + vGanMixWS.y + vGanEmphW");
    expect(pack.fragment).not.toMatch(/if \(edgeAlpha == 0\.0\) \{\s*discard;\s*\}/);
  });

  it("the typewriter mask gates fragments on the head", () => {
    for (const features of [{ typeMask: true }, { typeMask: true, pack: true }]) {
      const { vertex, fragment } = programOf(features);
      expect(vertex).toContain("vGanType = (ganTypeC.y > uGanType.z");
      expect(fragment).toContain("if (vGanType < 0.5) discard;");
    }
  });
});
