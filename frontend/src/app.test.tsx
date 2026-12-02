import { describe, it, expect } from "vitest";
import { countRecoveredSessions } from "./app";

// The app shell itself mounts only once the native library loaded:
// `components/native-library-error.test.tsx`.

describe("countRecoveredSessions", () => {
  it("counts live sessions not placed into the hydrated layout", () => {
    const placed = new Set(["mounted"]);
    const live = [
      { session_id: "mounted" },
      { session_id: "orphan-a" },
      { session_id: "orphan-b" },
    ];
    expect(countRecoveredSessions(placed, live)).toBe(2);
  });

  it("counts dead sessions too, as the dock lists them", () => {
    const placed = new Set<string>();
    const live = [{ session_id: "alive" }, { session_id: "ghost", dead: true }];
    expect(countRecoveredSessions(placed, live)).toBe(2);
  });

  it("returns 0 when every live session is already in the grid", () => {
    const placed = new Set(["a", "b"]);
    const live = [{ session_id: "a" }, { session_id: "b" }];
    expect(countRecoveredSessions(placed, live)).toBe(0);
  });

  it("returns 0 for an empty live list", () => {
    expect(countRecoveredSessions(new Set(["a"]), [])).toBe(0);
  });
});
