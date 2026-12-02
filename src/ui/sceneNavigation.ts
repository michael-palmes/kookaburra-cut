/** Chrome-only maths for long scene lists: which scene label is cut short, when the list may scroll itself to the viewed scene, and how fast a drag near an edge scrolls it. Never read by the export path. */

export const USER_SCROLL_HOLD_MS = 2000;
export const DRAG_EDGE_PX = 40;
export const DRAG_SCROLL_MAX_PX = 16;
export const LABEL_TIP_DELAY_MS = 120;
export const LABEL_TIP_WARM_MS = 400;

export function isLabelTruncated(scrollWidth: number, clientWidth: number): boolean {
  return scrollWidth - clientWidth > 0.5;
}

export function userScrollHolds(lastUserScrollMs: number | null, nowMs: number): boolean {
  return lastUserScrollMs !== null && nowMs - lastUserScrollMs < USER_SCROLL_HOLD_MS;
}

/** The scrollTop that centres a row the viewport does not fully show, or null when it already shows all of it. Rows taller than the viewport align to their top. */
export function revealScrollTop(
  row: { top: number; height: number },
  view: { scrollTop: number; height: number; scrollHeight: number },
): number | null {
  const visibleTop = view.scrollTop;
  const visibleBottom = view.scrollTop + view.height;
  if (row.top >= visibleTop && row.top + row.height <= visibleBottom) return null;
  const centred = row.height >= view.height ? row.top : row.top - (view.height - row.height) / 2;
  const max = Math.max(0, view.scrollHeight - view.height);
  return Math.round(Math.min(max, Math.max(0, centred)));
}

/** Pixels a frame to scroll while a dragged row sits within `DRAG_EDGE_PX` of the viewport's top or bottom: negative scrolls up, zero leaves it, full speed at and beyond the edge. */
export function dragEdgeScroll(pointerY: number, viewTop: number, viewBottom: number): number {
  const edge = Math.min(DRAG_EDGE_PX, (viewBottom - viewTop) / 4);
  if (edge <= 0) return 0;
  const intoTop = viewTop + edge - pointerY;
  if (intoTop > 0) return -Math.round(DRAG_SCROLL_MAX_PX * Math.min(1, intoTop / edge));
  const intoBottom = pointerY - (viewBottom - edge);
  if (intoBottom > 0) return Math.round(DRAG_SCROLL_MAX_PX * Math.min(1, intoBottom / edge));
  return 0;
}

/** A tip's left edge centred on `anchorX`, kept inside `[0, containerWidth]`. */
export function clampTipLeft(anchorX: number, tipWidth: number, containerWidth: number): number {
  const left = anchorX - tipWidth / 2;
  return Math.max(0, Math.min(Math.max(0, containerWidth - tipWidth), left));
}
