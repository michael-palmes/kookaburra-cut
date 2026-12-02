import { describe, expect, it } from "vitest";
import {
  clampTipLeft,
  DRAG_SCROLL_MAX_PX,
  dragEdgeScroll,
  isLabelTruncated,
  revealScrollTop,
  USER_SCROLL_HOLD_MS,
  userScrollHolds,
} from "./sceneNavigation";

describe("isLabelTruncated", () => {
  it("counts a label as cut short only when its text is wider than its box", () => {
    expect(isLabelTruncated(80, 40)).toBe(true);
    expect(isLabelTruncated(40, 40)).toBe(false);
    expect(isLabelTruncated(30, 40)).toBe(false);
  });

  it("ignores subpixel rounding", () => {
    expect(isLabelTruncated(40.4, 40)).toBe(false);
    expect(isLabelTruncated(41, 40)).toBe(true);
  });
});

describe("userScrollHolds", () => {
  it("holds the auto-reveal while the user scrolled recently", () => {
    expect(userScrollHolds(null, 5000)).toBe(false);
    expect(userScrollHolds(5000, 5000 + USER_SCROLL_HOLD_MS - 1)).toBe(true);
    expect(userScrollHolds(5000, 5000 + USER_SCROLL_HOLD_MS)).toBe(false);
  });
});

describe("revealScrollTop", () => {
  const view = { scrollTop: 100, height: 300, scrollHeight: 2000 };

  it("leaves a fully visible row alone", () => {
    expect(revealScrollTop({ top: 120, height: 30 }, view)).toBeNull();
    expect(revealScrollTop({ top: 370, height: 30 }, view)).toBeNull();
  });

  it("centres a row that is off screen or cut by an edge", () => {
    expect(revealScrollTop({ top: 900, height: 30 }, view)).toBe(765);
    expect(revealScrollTop({ top: 90, height: 30 }, view)).toBe(0);
    expect(revealScrollTop({ top: 385, height: 30 }, view)).toBe(250);
  });

  it("never scrolls past either end", () => {
    expect(revealScrollTop({ top: 1980, height: 20 }, view)).toBe(1700);
    expect(revealScrollTop({ top: 10, height: 20 }, view)).toBe(0);
  });
});

describe("dragEdgeScroll", () => {
  it("does nothing away from the edges", () => {
    expect(dragEdgeScroll(300, 100, 600)).toBe(0);
  });

  it("scrolls up near the top and down near the bottom, faster closer in", () => {
    expect(dragEdgeScroll(130, 100, 600)).toBeLessThan(0);
    expect(dragEdgeScroll(105, 100, 600)).toBeLessThan(dragEdgeScroll(130, 100, 600));
    expect(dragEdgeScroll(580, 100, 600)).toBeGreaterThan(0);
  });

  it("runs at full speed at and beyond the edge", () => {
    expect(dragEdgeScroll(40, 100, 600)).toBe(-DRAG_SCROLL_MAX_PX);
    expect(dragEdgeScroll(700, 100, 600)).toBe(DRAG_SCROLL_MAX_PX);
  });

  it("narrows the edge band on a short list", () => {
    expect(dragEdgeScroll(130, 100, 180)).toBe(0);
    expect(dragEdgeScroll(110, 100, 180)).toBeLessThan(0);
  });
});

describe("clampTipLeft", () => {
  it("centres the tip on its scene", () => {
    expect(clampTipLeft(300, 100, 800)).toBe(250);
  });

  it("keeps the tip inside the bar at either end", () => {
    expect(clampTipLeft(10, 100, 800)).toBe(0);
    expect(clampTipLeft(790, 100, 800)).toBe(700);
  });
});
