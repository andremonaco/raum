import { describe, expect, it } from "vitest";

import { RECENT_SLOTS, assignRecentSlots } from "./projectRecents";

const EMPTY = { slots: [], lastUsed: {} };

describe("assignRecentSlots", () => {
  it("gives every project a tab while a stack would hold at most one", () => {
    const visible = ["a", "b", "c", "d"];
    expect(assignRecentSlots(EMPTY, visible, "c", 1).slots).toEqual(visible);
  });

  it("fills the slots from the head of the list and includes the active project", () => {
    const next = assignRecentSlots(EMPTY, ["a", "b", "c", "d", "e"], "e", 1);
    expect(next.slots).toHaveLength(RECENT_SLOTS);
    expect(next.slots).toEqual(["e", "a", "b"]);
  });

  it("keeps slot positions when the active project already has a tab", () => {
    const prev = { slots: ["a", "b", "c"], lastUsed: { a: 1, b: 2, c: 3 } };
    const next = assignRecentSlots(prev, ["a", "b", "c", "d", "e"], "a", 9);
    expect(next.slots).toEqual(["a", "b", "c"]);
    expect(next.lastUsed.a).toBe(9);
  });

  it("replaces the slot used longest ago when a stacked project is picked", () => {
    const prev = { slots: ["a", "b", "c"], lastUsed: { a: 5, b: 2, c: 7 } };
    const next = assignRecentSlots(prev, ["a", "b", "c", "d", "e"], "d", 9);
    expect(next.slots).toEqual(["a", "d", "c"]);
  });

  it("drops a slot whose project is no longer visible and refills it", () => {
    const prev = { slots: ["a", "b", "c"], lastUsed: { a: 5, b: 2, c: 7 } };
    const next = assignRecentSlots(prev, ["a", "c", "d", "e", "f"], "a", 9);
    expect(next.slots).toEqual(["a", "c", "d"]);
    expect(next.lastUsed.b).toBeUndefined();
  });
});
