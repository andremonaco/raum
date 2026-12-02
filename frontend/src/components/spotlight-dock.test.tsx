import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tauri-apps/api/core")>()),
  invoke: vi.fn().mockResolvedValue([]),
}));
vi.mock("@tauri-apps/api/event", () => ({
  emit: vi.fn().mockResolvedValue(undefined),
  listen: vi.fn().mockResolvedValue(() => undefined),
}));

import { KeymapProvider, type KeymapEntry } from "../lib/keymapContext";
import { replayNativeKey } from "../lib/nativeGrid";
import { closeSpotlight, spotlightOpen } from "../lib/spotlightState";
import SpotlightDock from "./spotlight-dock";

/** ⌘F bound to the global search, as the default keymap binds it on macOS. */
const KEYS: KeymapEntry[] = [
  { action: "global-search", accelerator: "Meta+F", description: "Search" },
];

const FIND = { key: "f", code: "KeyF", metaKey: true, bubbles: true, cancelable: true };

/** ⌘F as the keyboard delivers it: to the focused element (or the body). */
function pressFind(): void {
  const target = document.activeElement ?? document.body;
  target.dispatchEvent(new KeyboardEvent("keydown", FIND));
}

describe("⌘F in the spotlight dock: find in the pane, or the global dock", () => {
  let paneFinds = 0;
  const onPaneFind = (): void => {
    paneFinds += 1;
  };

  beforeEach(() => {
    paneFinds = 0;
    window.addEventListener("raum:pane-find-requested", onPaneFind);
    render(() => (
      <KeymapProvider initial={KEYS} initialDefaults={KEYS}>
        <SpotlightDock />
      </KeymapProvider>
    ));
  });

  afterEach(() => {
    window.removeEventListener("raum:pane-find-requested", onPaneFind);
    cleanup();
    closeSpotlight();
    document.body.innerHTML = "";
  });

  /** An element `className` with a focusable `tag` in it, focused. */
  function focusIn(className: string, tag: "textarea" | "button" | "input" = "textarea") {
    const frame = document.createElement("div");
    frame.className = className;
    frame.dataset.paneId = "pane-1";
    const el = document.createElement(tag);
    frame.appendChild(el);
    document.body.appendChild(frame);
    el.focus();
    expect(document.activeElement).toBe(el);
    return el;
  }

  it("asks the pane for its find box when focus is in its surface", () => {
    focusIn("leaf-frame terminal-surface-frame", "button");
    pressFind();
    expect(paneFinds).toBe(1);
    expect(spotlightOpen()).toBe(false);
  });

  it("asks the pane when focus is in its overlay frame", () => {
    focusIn("leaf-frame pane-overlay-frame", "button");
    pressFind();
    expect(paneFinds).toBe(1);
    expect(spotlightOpen()).toBe(false);
  });

  it("asks the focused pane when its native terminal hands the chord back", () => {
    // The native terminal has the keyboard: no web element has focus.
    expect(document.activeElement).toBe(document.body);
    replayNativeKey({ key: "f", code: "KeyF", meta: true });
    expect(paneFinds).toBe(1);
    expect(spotlightOpen()).toBe(false);
  });

  it("opens the global dock with focus anywhere else", () => {
    // Nowhere in particular.
    pressFind();
    expect(spotlightOpen()).toBe(true);
    closeSpotlight();
    // A ⌘F aimed at the window that a native terminal did not hand back.
    window.dispatchEvent(new KeyboardEvent("keydown", FIND));
    expect(spotlightOpen()).toBe(true);
    closeSpotlight();
    // The sidebar.
    focusIn("sidebar", "button");
    pressFind();
    expect(spotlightOpen()).toBe(true);
    // The dock's own input: ⌘F goes to the dock (it toggles), not to a pane.
    const input = document.querySelector<HTMLInputElement>("input");
    expect(input).not.toBeNull();
    input?.focus();
    expect(document.activeElement).toBe(input);
    pressFind();
    expect(spotlightOpen()).toBe(false);
    expect(paneFinds).toBe(0);
  });
});
