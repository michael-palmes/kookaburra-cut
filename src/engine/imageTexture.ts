import { useLoader, useThree } from "@react-three/fiber";
import { useEffect } from "react";
import { type Texture, TextureLoader } from "three";
import { useSceneContext } from "./sceneContext";
import { registerSceneTextures } from "./sceneRelease";

/** A loaded image on drei's `useTexture` loader and cache (its `preload` and `clear` still apply), never uploaded itself: for a source only its copies draw, which `useSceneTextures` takes. */
export function useImageSource(url: string): Texture {
  return useLoader(TextureLoader, url) as Texture;
}

/** The textures a scene draws reach the GPU on its first draw, or just before (`warmSceneTextures`), and go with its release, so a long project holds only nearby scenes' images; outside a scene they upload on mount, as drei's `useTexture` did. An array must keep its identity across renders. */
export function useSceneTextures(textures: Texture | readonly Texture[]): void {
  const gl = useThree((s) => s.gl);
  const index = useSceneContext()?.index;
  useEffect(() => {
    const list: readonly Texture[] = Array.isArray(textures) ? textures : [textures as Texture];
    if (index !== undefined) return registerSceneTextures(index, list);
    for (const texture of list) gl.initTexture(texture);
  }, [gl, textures, index]);
}

/** A loaded image the scene draws as it is: `useImageSource` plus `useSceneTextures`. */
export function useImageTexture(url: string): Texture;
export function useImageTexture(urls: string[]): Texture[];
export function useImageTexture(input: string | string[]): Texture | Texture[] {
  const loaded = useLoader(TextureLoader, input) as Texture | Texture[];
  useSceneTextures(loaded);
  return loaded;
}
