import { cleanup, render, screen } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn().mockResolvedValue(undefined) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn().mockResolvedValue(() => {}) }));

import { ReviewBracesLayer } from "./review-overlay";
import { __resetProjectStoreForTests, setActiveProjectSlug } from "../../stores/projectStore";
import { __resetReviewLinkStoreForTests, applyReviewLinked } from "../../stores/reviewLinkStore";
import {
  LAYOUT_UNIT,
  __resetRuntimeLayoutForTests,
  setRuntimeLayout,
} from "../../stores/runtimeLayoutStore";

function rect(left: number, width: number): DOMRect {
  return {
    left,
    top: 0,
    right: left + width,
    bottom: 400,
    width,
    height: 400,
    x: left,
    y: 0,
    toJSON: () => ({}),
  } as DOMRect;
}

/** An element carrying `data-cell-id`, laid out at `at` (null: `display:
 *  none`, a zero rect). */
function frame(cellId: string, className: string, at: DOMRect | null): HTMLElement {
  const el = document.createElement("div");
  el.className = className;
  el.dataset.cellId = cellId;
  vi.spyOn(el, "getBoundingClientRect").mockReturnValue(at ?? rect(0, 0));
  document.body.appendChild(el);
  return el;
}

describe("ReviewBracesLayer", () => {
  beforeEach(() => {
    __resetRuntimeLayoutForTests();
    __resetProjectStoreForTests();
    __resetReviewLinkStoreForTests();
    setActiveProjectSlug("alpha");
  });

  afterEach(() => {
    cleanup();
    document.body.innerHTML = "";
    vi.restoreAllMocks();
  });

  it("anchors the tether on the panes' frames, not on a hidden tab's surface", () => {
    setRuntimeLayout([
      {
        id: "cell-reviewed",
        x: 0,
        y: 0,
        w: LAYOUT_UNIT / 2,
        h: LAYOUT_UNIT,
        kind: "codex",
        projectSlug: "alpha",
        // The reviewed session is the pane's second tab, the one shown.
        activeTabId: "tab-2",
        tabs: [
          { id: "tab-1", sessionId: "s-other" },
          { id: "tab-2", sessionId: "s-reviewed" },
        ],
      },
      {
        id: "cell-reviewer",
        x: LAYOUT_UNIT / 2,
        y: 0,
        w: LAYOUT_UNIT / 2,
        h: LAYOUT_UNIT,
        kind: "claude-code",
        projectSlug: "alpha",
        activeTabId: "tab-3",
        tabs: [{ id: "tab-3", sessionId: "s-reviewer" }],
      },
    ]);
    // Document order as the grid renders it: the surfaces (the hidden first
    // tab's comes first), then the overlay frames.
    frame("cell-reviewed", "leaf-frame terminal-surface-frame", null);
    frame("cell-reviewed", "leaf-frame terminal-surface-frame", rect(0, 400));
    frame("cell-reviewer", "leaf-frame terminal-surface-frame", rect(410, 400));
    frame("cell-reviewed", "leaf-frame pane-overlay-frame", rect(0, 400));
    frame("cell-reviewer", "leaf-frame pane-overlay-frame", rect(410, 400));
    applyReviewLinked({ reviewerSessionId: "s-reviewer", reviewedSessionId: "s-reviewed" });

    render(() => <ReviewBracesLayer />);

    const tether = screen.getByTestId("review-tether-s-reviewer::s-reviewed");
    expect(tether.style.left).toBe("405px");
    expect(tether.style.top).toBe("200px");
  });
});
