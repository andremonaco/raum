import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("./nativeGrid", () => ({
  nativeGridActive: vi.fn(() => true),
  isNativeBodySession: vi.fn(() => true),
  nativeGridPerform: vi.fn(),
}));

import { installKeyboardHandoff, releaseKeyboardHandoff } from "./keyboardHandoff";
import { nativeGridActive, nativeGridPerform } from "./nativeGrid";
import {
  LAYOUT_UNIT,
  __resetRuntimeLayoutForTests,
  setFocusedPaneId,
  setRuntimeLayout,
} from "../stores/runtimeLayoutStore";

/** WebKit tells the window when the webview stops or starts being first
 *  responder: a grid terminal took the keyboard, or the webview has it. */
const keyboardTo = (owner: "grid" | "web"): void => {
  window.dispatchEvent(new FocusEvent(owner === "grid" ? "blur" : "focus"));
};
const settled = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 10));
const performed = () => vi.mocked(nativeGridPerform).mock.calls;

/** A modal like Create worktree: a dialog whose name field focuses itself. */
function openDialog(): { dialog: HTMLElement; field: HTMLInputElement; button: HTMLElement } {
  const dialog = document.createElement("div");
  dialog.setAttribute("role", "dialog");
  const field = document.createElement("input");
  const button = document.createElement("button");
  dialog.append(field, button);
  document.body.append(dialog);
  field.focus();
  return { dialog, field, button };
}

describe("keyboard hand-off between grid terminals and the web", () => {
  let uninstall: () => void = () => {};

  beforeEach(() => {
    __resetRuntimeLayoutForTests();
    setRuntimeLayout([
      {
        id: "pane",
        kind: "claude-code",
        x: 0,
        y: 0,
        w: LAYOUT_UNIT,
        h: LAYOUT_UNIT,
        activeTabId: "t",
        tabs: [{ id: "t", sessionId: "raum-claude" }],
      },
    ]);
    setFocusedPaneId("pane");
    vi.mocked(nativeGridActive).mockReturnValue(true);
    uninstall = installKeyboardHandoff();
  });

  afterEach(() => {
    uninstall();
    document.body.replaceChildren();
    vi.clearAllMocks();
  });

  it("gives a dialog opened by a chord the keyboard, and the terminal it back after", async () => {
    // The harness's terminal has the keyboard; ⌘⇧N opens a dialog whose field
    // focuses itself.
    keyboardTo("grid");
    const { dialog, field, button } = openDialog();
    expect(performed()).toEqual([["raum-claude", "blur"]]);

    // Moving around inside the dialog keeps it on the web.
    keyboardTo("web");
    button.focus();
    field.focus();
    await settled();
    expect(performed()).toEqual([["raum-claude", "blur"]]);

    // The dialog closes: back to the focused pane's terminal.
    dialog.remove();
    await settled();
    expect(performed()).toEqual([
      ["raum-claude", "blur"],
      ["raum-claude", "focus"],
    ]);
  });

  it("gives the keyboard back when the field loses focus to nothing that takes keys", async () => {
    keyboardTo("grid");
    const field = document.createElement("input");
    document.body.append(field);
    field.focus();
    expect(performed()).toEqual([["raum-claude", "blur"]]);
    field.blur();
    await settled();
    expect(performed().at(-1)).toEqual(["raum-claude", "focus"]);
  });

  it("leaves a field the user clicked alone: the webview had the keyboard already", async () => {
    keyboardTo("web");
    const { dialog } = openDialog();
    dialog.remove();
    await settled();
    expect(performed()).toEqual([]);
  });

  it("does nothing without the native grid, or for elements that take no keys", async () => {
    keyboardTo("grid");
    const button = document.createElement("button");
    document.body.append(button);
    button.focus();
    expect(performed()).toEqual([]);

    vi.mocked(nativeGridActive).mockReturnValue(false);
    openDialog();
    expect(performed()).toEqual([]);
  });

  it("gives nothing back once an action handed the keyboard to the grid itself", async () => {
    keyboardTo("grid");
    const { dialog } = openDialog();
    // Say, the native rename editor took it.
    releaseKeyboardHandoff();
    dialog.remove();
    await settled();
    expect(performed()).toEqual([["raum-claude", "blur"]]);
  });

  it.each([
    ['<input data-probe type="text">', true],
    ['<input data-probe type="checkbox">', false],
    ["<textarea data-probe></textarea>", true],
    ['<div data-probe tabindex="0" contenteditable="true"></div>', true],
    ["<button data-probe></button>", false],
    ['<div role="menu"><button data-probe></button></div>', true],
    ['<div role="dialog"><button data-probe></button></div>', true],
  ])("takes the keyboard for %s: %s", (html, takes) => {
    keyboardTo("grid");
    const host = document.createElement("div");
    host.innerHTML = html;
    document.body.append(host);
    host.querySelector<HTMLElement>("[data-probe]")!.focus();
    expect(performed().length > 0).toBe(takes);
  });
});
