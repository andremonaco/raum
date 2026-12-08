import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../../lib/nativeGrid", () => ({
  nativeGridActive: vi.fn(() => false),
  isNativeBodySession: vi.fn(() => false),
  nativeGridPerform: vi.fn(),
}));
vi.mock("../../lib/sessionReference", () => ({
  copySessionReference: vi.fn(async () => true),
}));
vi.mock("./review-spawn", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./review-spawn")>()),
  startReview: vi.fn(() => true),
}));

import { installKeyboardHandoff } from "../../lib/keyboardHandoff";
import { isNativeBodySession, nativeGridActive, nativeGridPerform } from "../../lib/nativeGrid";
import { copySessionReference } from "../../lib/sessionReference";
import {
  LAYOUT_UNIT,
  __resetRuntimeLayoutForTests,
  setFocusedPaneId,
  setRuntimeLayout,
  type CellTab,
  type RuntimeCell,
} from "../../stores/runtimeLayoutStore";
import { startReview } from "./review-spawn";
import { TabMenuHost } from "./tab-menu";
import {
  __resetTabMenuForTests,
  openTabMenu,
  tabMenu,
  type TabMenuRequest,
} from "./tab-menu-store";

/**
 * The tab menu (`tab-menu.tsx`): opened from a native tab's `context-menu`
 * event, with no web header or tab. The keyboard rule it relies on
 * (`keyboardHandoff.ts`) is installed as the grid installs it.
 */

function cell(id: string, kind: RuntimeCell["kind"], tabs: CellTab[], x: number): RuntimeCell {
  return { id, kind, x, y: 0, w: LAYOUT_UNIT / 3, h: LAYOUT_UNIT, tabs, activeTabId: tabs[0].id };
}

function request(extra: Partial<TabMenuRequest> = {}): TabMenuRequest {
  return { cellId: "a", tabId: "a1", x: 120, y: 60, ...extra };
}

const menu = (): HTMLElement | null => document.querySelector('[role="menu"]');
const items = (): string[] =>
  Array.from(document.querySelectorAll('[role="menuitem"]')).map((el) => el.textContent ?? "");
const item = (label: string): HTMLButtonElement =>
  Array.from(document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')).find(
    (el) => el.textContent === label,
  )!;

/** The webview gives the keyboard up to a native view (a grid terminal), or
 *  takes it back: WebKit tells the window. */
const keyboardTo = (owner: "grid" | "web"): void => {
  window.dispatchEvent(new FocusEvent(owner === "grid" ? "blur" : "focus"));
};

/** Let a focus change settle (the keyboard rule decides after it). */
const settled = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 10));

describe("tab menu", () => {
  let setPlacement: (value: string) => void = () => {};
  let uninstall: () => void = () => {};

  beforeEach(() => {
    __resetRuntimeLayoutForTests();
    __resetTabMenuForTests();
    setRuntimeLayout([
      cell("a", "claude-code", [{ id: "a1", sessionId: "raum-a1", autoLabel: "Fixing tests" }], 0),
      cell("s", "shell", [{ id: "s1", sessionId: "raum-s1", label: "logs" }], 3333),
      cell("n", "codex", [{ id: "n1" }], 6666),
    ]);
    vi.mocked(nativeGridActive).mockReturnValue(false);
    vi.mocked(isNativeBodySession).mockReturnValue(false);
    uninstall = installKeyboardHandoff();
    const [placement, set] = createSignal("p|*|layout|box");
    setPlacement = set;
    render(() => <TabMenuHost placement={placement} />);
  });

  afterEach(() => {
    cleanup();
    uninstall();
    __resetTabMenuForTests();
    vi.clearAllMocks();
  });

  it("opens at the point with the items the tab's pane offers", () => {
    openTabMenu(request());
    expect(menu()).not.toBeNull();
    expect(menu()?.style.left).toBe("120px");
    expect(menu()?.style.top).toBe("60px");
    // An agent tab with a session: all three.
    expect(items()).toEqual(["Rename…", "Copy session reference", "Review…"]);
    // A shell: rename only.
    openTabMenu(request({ cellId: "s", tabId: "s1" }));
    expect(items()).toEqual(["Rename…"]);
    // An agent tab without a session yet: nothing to rename (the grid's
    // editor finds a tab by its session) and nothing to review.
    openTabMenu(request({ cellId: "n", tabId: "n1" }));
    expect(items()).toEqual(["Copy session reference"]);
    // Not a layout tab: no menu.
    __resetTabMenuForTests();
    expect(openTabMenu(request({ cellId: "orphan:raum-x", tabId: "x" }))).toBe(false);
    expect(menu()).toBeNull();
  });

  it("runs the tab's actions and closes", () => {
    openTabMenu(request());
    fireEvent.click(item("Copy session reference"));
    expect(copySessionReference).toHaveBeenCalledWith("raum-a1");
    expect(menu()).toBeNull();
    openTabMenu(request());
    fireEvent.click(item("Review…"));
    expect(startReview).toHaveBeenCalledWith("a", "a1");
    expect(tabMenu()).toBeNull();
  });

  it("renames with the grid's own editor on the tab", () => {
    openTabMenu(request({ cellId: "s", tabId: "s1" }));
    fireEvent.click(item("Rename…"));
    expect(menu()).toBeNull();
    expect(vi.mocked(nativeGridPerform).mock.calls).toEqual([["raum-s1", "rename"]]);
    expect(document.querySelector("input")).toBeNull();
  });

  it("moves through its items with the keyboard and closes on Escape", () => {
    openTabMenu(request());
    const el = menu()!;
    expect(document.activeElement).toBe(el);
    const focused = (): string | null => document.activeElement?.textContent ?? null;
    fireEvent.keyDown(el, { key: "ArrowDown" });
    expect(focused()).toBe("Rename…");
    fireEvent.keyDown(el, { key: "ArrowDown" });
    expect(focused()).toBe("Copy session reference");
    fireEvent.keyDown(el, { key: "End" });
    expect(focused()).toBe("Review…");
    fireEvent.keyDown(el, { key: "ArrowDown" });
    expect(focused()).toBe("Rename…");
    fireEvent.keyDown(el, { key: "ArrowUp" });
    expect(focused()).toBe("Review…");
    fireEvent.keyDown(el, { key: "Tab" });
    expect(focused()).toBe("Rename…");
    fireEvent.keyDown(el, { key: "Tab", shiftKey: true });
    expect(focused()).toBe("Review…");
    fireEvent.keyDown(el, { key: "Home" });
    expect(focused()).toBe("Rename…");
    fireEvent.keyDown(el, { key: "Escape" });
    expect(menu()).toBeNull();
  });

  it("closes on a click or right-click beside it, not on one inside", () => {
    openTabMenu(request());
    fireEvent.pointerDown(menu()!);
    expect(menu()).not.toBeNull();
    fireEvent.pointerDown(document.querySelector('[data-testid="tab-menu-backdrop"]')!);
    expect(menu()).toBeNull();
    openTabMenu(request());
    fireEvent.contextMenu(document.querySelector('[data-testid="tab-menu-backdrop"]')!);
    expect(menu()).toBeNull();
  });

  it("over the native grid, holds the keyboard while open and gives it back after", async () => {
    vi.mocked(nativeGridActive).mockReturnValue(true);
    vi.mocked(isNativeBodySession).mockReturnValue(true);
    setFocusedPaneId("s");
    // A grid terminal holds the keyboard.
    keyboardTo("grid");
    const perform = vi.mocked(nativeGridPerform);
    openTabMenu(request());
    // A right-click leaves the keyboard where it was: the menu takes it.
    expect(perform.mock.calls).toEqual([["raum-s1", "blur"]]);
    // The backdrop is a veil for the overlay scan (translucent, not clear).
    expect(
      document.querySelector<HTMLElement>('[data-testid="tab-menu-backdrop"]')?.style
        .backgroundColor,
    ).toBe("rgba(0, 0, 0, 0.02)");
    fireEvent.keyDown(menu()!, { key: "Escape" });
    await settled();
    // Back to the focused pane's terminal.
    expect(perform.mock.calls.at(-1)).toEqual(["raum-s1", "focus"]);

    // Rename hands it to the grid's editor: nothing gives it back after.
    keyboardTo("grid");
    perform.mockClear();
    openTabMenu(request());
    fireEvent.click(item("Rename…"));
    await settled();
    expect(perform.mock.calls).toEqual([
      ["raum-s1", "blur"],
      ["raum-a1", "rename"],
    ]);

    // A review hands it to its picker, a dialog that takes focus: it keeps
    // the keyboard until the picker closes.
    keyboardTo("grid");
    perform.mockClear();
    const picker = document.createElement("div");
    picker.setAttribute("role", "dialog");
    picker.append(document.createElement("button"));
    vi.mocked(startReview).mockImplementationOnce(() => {
      document.body.append(picker);
      picker.querySelector("button")!.focus();
      return true;
    });
    openTabMenu(request());
    fireEvent.click(item("Review…"));
    await settled();
    expect(perform.mock.calls).toEqual([["raum-s1", "blur"]]);
    picker.remove();
    await settled();
    expect(perform.mock.calls.at(-1)).toEqual(["raum-s1", "focus"]);
  });

  it("leaves the keyboard with a web input that had it, never handing it to a terminal", async () => {
    vi.mocked(nativeGridActive).mockReturnValue(true);
    vi.mocked(isNativeBodySession).mockReturnValue(true);
    setFocusedPaneId("a");
    const perform = vi.mocked(nativeGridPerform);
    // The focused agent pane's find bar is open and holds the keyboard.
    const findInput = document.createElement("input");
    document.body.appendChild(findInput);
    try {
      keyboardTo("web");
      findInput.focus();

      // Escape: the caret goes back into the find bar; the terminal is not
      // asked to take the keyboard.
      openTabMenu(request());
      expect(document.activeElement).toBe(menu());
      fireEvent.keyDown(menu()!, { key: "Escape" });
      await settled();
      expect(document.activeElement).toBe(findInput);

      // An item that leaves the keyboard alone does the same.
      openTabMenu(request());
      fireEvent.click(item("Copy session reference"));
      await settled();
      expect(document.activeElement).toBe(findInput);
      expect(perform.mock.calls).toEqual([]);
    } finally {
      findInput.remove();
    }
  });

  it("closes when its tab goes away", () => {
    openTabMenu(request({ cellId: "s", tabId: "s1" }));
    setRuntimeLayout([cell("a", "claude-code", [{ id: "a1", sessionId: "raum-a1" }], 0)]);
    expect(menu()).toBeNull();
  });

  it("closes when the view or the layout moves", () => {
    // A project switch (or a pane added, the sidebar toggled) under the menu.
    openTabMenu(request());
    setPlacement("other|*|layout|box");
    expect(menu()).toBeNull();
  });
});
