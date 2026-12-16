import { describe, expect, it } from "vitest";

import { assignRecentSlots, type TabRoom } from "./projectRecents";

const EMPTY = { slots: [], lastUsed: {} };

/** A row `width` px wide: a tab takes 100 px unless `wider` says otherwise,
 *  the stack button 50. */
function room(width: number, wider: Record<string, number> = {}): TabRoom {
  const tabWidths: Record<string, number> = {};
  for (const slug of "abcdefgh") tabWidths[slug] = wider[slug] ?? 100;
  return { width, tabWidths, stackWidth: 50 };
}

describe("assignRecentSlots", () => {
  it("gives every project a tab, in their order, while they all fit", () => {
    const visible = ["a", "b", "c", "d", "e", "f"];
    expect(assignRecentSlots(EMPTY, visible, "c", 1, room(600)).slots).toEqual(visible);
  });

  it("stacks only the projects there is no room for, keeping the active one", () => {
    // 450 px: four tabs and the stack.
    const next = assignRecentSlots(EMPTY, ["a", "b", "c", "d", "e", "f"], "f", 1, room(450));
    expect(next.slots).toEqual(["f", "a", "b", "c"]);
  });

  it("keeps slot positions when the active project already has a tab", () => {
    const prev = { slots: ["a", "b", "c"], lastUsed: { a: 1, b: 2, c: 3 } };
    const next = assignRecentSlots(prev, ["a", "b", "c", "d", "e"], "a", 9, room(350));
    expect(next.slots).toEqual(["a", "b", "c"]);
    expect(next.lastUsed.a).toBe(9);
  });

  it("replaces the slot used longest ago when a stacked project is picked", () => {
    const prev = { slots: ["a", "b", "c"], lastUsed: { a: 5, b: 2, c: 7 } };
    const next = assignRecentSlots(prev, ["a", "b", "c", "d", "e"], "d", 9, room(350));
    expect(next.slots).toEqual(["a", "d", "c"]);
  });

  it("gives up the tabs used longest ago when the row narrows", () => {
    const prev = { slots: ["a", "b", "c", "d"], lastUsed: { a: 4, b: 1, c: 3, d: 2 } };
    const next = assignRecentSlots(prev, ["a", "b", "c", "d", "e"], "a", 9, room(250));
    expect(next.slots).toEqual(["a", "c"]);
  });

  it("gives stacked projects their tabs back, in their order, when it widens", () => {
    const prev = { slots: ["c", "a"], lastUsed: { a: 4, c: 3 } };
    const next = assignRecentSlots(prev, ["a", "b", "c", "d", "e", "f"], "a", 9, room(450));
    expect(next.slots).toEqual(["c", "a", "b", "d"]);
  });

  it("fits a long name in the room of its own width", () => {
    // 450 px: "b" takes 250, so only one more tab fits beside it.
    const next = assignRecentSlots(EMPTY, ["a", "b", "c", "d"], "b", 1, room(450, { b: 250 }));
    expect(next.slots).toEqual(["b", "a"]);
  });

  it("keeps the active project's tab even when nothing fits beside the stack", () => {
    const prev = { slots: ["a", "b"], lastUsed: { a: 4, b: 3 } };
    const next = assignRecentSlots(prev, ["a", "b", "c"], "b", 9, room(60));
    expect(next.slots).toEqual(["b"]);
  });

  it("gives a stacked project that needs the user the tab used longest ago", () => {
    const prev = { slots: ["a", "b", "c"], lastUsed: { a: 5, b: 2, c: 7 } };
    const visible = ["a", "b", "c", "d", "e"];
    const next = assignRecentSlots(prev, visible, "a", 9, room(350), new Set(["e"]));
    expect(next.slots).toEqual(["a", "e", "c"]);
  });

  it("keeps the tab of a project that needs the user when the row narrows", () => {
    const prev = { slots: ["a", "b", "c", "d"], lastUsed: { a: 4, b: 1, c: 3, d: 2 } };
    const visible = ["a", "b", "c", "d", "e"];
    const next = assignRecentSlots(prev, visible, "a", 9, room(250), new Set(["b"]));
    expect(next.slots).toEqual(["a", "b"]);
  });

  it("leaves a project that needs the user stacked when every tab needs the user too", () => {
    const prev = { slots: ["a", "b"], lastUsed: { a: 4, b: 3 } };
    const next = assignRecentSlots(prev, ["a", "b", "c"], "a", 9, room(250), new Set(["b", "c"]));
    expect(next.slots).toEqual(["a", "b"]);
  });

  it("still gives the active project a tab when every other tab needs the user", () => {
    const prev = { slots: ["a", "b"], lastUsed: { a: 4, b: 3 } };
    const next = assignRecentSlots(prev, ["a", "b", "c"], "c", 9, room(250), new Set(["a", "b"]));
    expect(next.slots).toEqual(["a", "c"]);
  });

  it("drops a slot whose project is no longer visible and refills it", () => {
    const prev = { slots: ["a", "b", "c"], lastUsed: { a: 5, b: 2, c: 7 } };
    const next = assignRecentSlots(prev, ["a", "c", "d", "e", "f"], "a", 9, room(350));
    expect(next.slots).toEqual(["a", "c", "d"]);
    expect(next.lastUsed.b).toBeUndefined();
  });
});
