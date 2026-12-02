import { useLayoutEffect, useMemo, useRef } from "react";

type Callback = (...args: never[]) => unknown;

/** Stable wrappers that always call the latest props' callbacks, so a memoised child keeps its identity while the host re-renders every clock tick. */
export function useLatestCallbacks<T extends { [K in keyof T]: Callback }>(callbacks: T): T {
  const latest = useRef(callbacks);
  useLayoutEffect(() => {
    latest.current = callbacks;
  });
  const keys = Object.keys(callbacks).sort().join(",");
  return useMemo(() => {
    const out: Record<string, Callback> = {};
    for (const key of keys.split(",")) {
      if (!key) continue;
      out[key] = (...args: never[]) => (latest.current as Record<string, Callback>)[key](...args);
    }
    return out as T;
  }, [keys]);
}
