import { describe, expect, it, vi } from "vitest";
import { choosePanePlacement, windowPointer } from "./panePlacement";
import { cursorPosition, primaryMonitor, getCurrentWindow } from "@tauri-apps/api/window";

vi.mock("@tauri-apps/api/window", () => ({
  cursorPosition: vi.fn(),
  primaryMonitor: vi.fn(),
  getCurrentWindow: vi.fn(),
}));

const full = { id: "a", x: 0, y: 0, w: 10000, h: 10000 };
const columns = [
  { ...full, w: 5000 },
  { ...full, id: "b", x: 5000, w: 5000 },
];
const grid = {
  rects: [full],
  bounds: { left: 200, top: 40, width: 1440, height: 800 },
  focused: "a",
  maximized: null,
  fontSize: 13,
  gap: 10,
  headerHeight: 33,
  bodyInset: 2,
};

describe("automatic pane placement", () => {
  it("uses the displayed aspect ratio to split a full pane", () => {
    expect(choosePanePlacement(grid)?.direction).toBe("right");
    expect(
      choosePanePlacement({ ...grid, bounds: { ...grid.bounds, width: 600 } })?.direction,
    ).toBe("bottom");
  });

  it("splits the hovered column and puts the new pane in the hovered half", () => {
    const input = { ...grid, rects: columns };
    expect(choosePanePlacement({ ...input, pointer: { x: 1100, y: 50 } })).toEqual({
      target: "b",
      direction: "top",
    });
    expect(choosePanePlacement({ ...input, pointer: { x: 1100, y: 700 } })).toEqual({
      target: "b",
      direction: "bottom",
    });
    expect(choosePanePlacement({ ...grid, pointer: { x: 250, y: 60 } })?.direction).toBe("left");
  });

  it("falls back to focus when the pointer is over the sidebar", () => {
    expect(choosePanePlacement({ ...grid, rects: columns, pointer: { x: 150, y: 100 } })).toEqual({
      target: "a",
      direction: "bottom",
    });
  });

  it("prefers splitting the remaining tall column over squeezing a quarter pane", () => {
    const rects = [
      columns[0],
      { ...columns[1], h: 5000 },
      { ...columns[1], id: "c", y: 5000, h: 5000 },
    ];
    expect(
      choosePanePlacement({ ...grid, rects, focused: "c", pointer: { x: 1100, y: 700 } }),
    ).toEqual({ target: "a", direction: "bottom" });
  });

  it("takes terminal zoom into account before splitting a narrower hovered pane", () => {
    const input = {
      ...grid,
      rects: [
        { ...full, w: 4000 },
        { ...full, id: "b", x: 4000, w: 6000 },
      ],
      pointer: { x: 250, y: 60 },
    };
    expect(choosePanePlacement(input)?.target).toBe("a");
    expect(choosePanePlacement({ ...input, fontSize: 20 })?.target).toBe("b");
  });

  it("leaves an empty grid to the root insertion path", () => {
    expect(choosePanePlacement({ ...grid, rects: [] })).toBeUndefined();
  });

  it("hit-tests a maximized pane across the window but scores its restored size", () => {
    expect(
      choosePanePlacement({ ...grid, rects: columns, maximized: "b", pointer: { x: 250, y: 60 } }),
    ).toEqual({ target: "b", direction: "top" });
  });

  it("handles mixed display scales and negative window origins", async () => {
    vi.mocked(getCurrentWindow).mockReturnValue({
      innerPosition: async () => ({ x: -900, y: 40 }),
      scaleFactor: async () => 1,
    } as unknown as ReturnType<typeof getCurrentWindow>);
    vi.mocked(primaryMonitor).mockResolvedValue({ scaleFactor: 2 } as Awaited<
      ReturnType<typeof primaryMonitor>
    >);
    vi.mocked(cursorPosition).mockResolvedValue({ x: -1600, y: 200 } as Awaited<
      ReturnType<typeof cursorPosition>
    >);
    expect(await windowPointer()).toEqual({ x: 100, y: 60 });
    vi.mocked(cursorPosition).mockRejectedValue(new Error("unavailable"));
    expect(await windowPointer()).toBeUndefined();
  });
});
