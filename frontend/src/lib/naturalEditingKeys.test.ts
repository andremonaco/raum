import { describe, expect, it } from "vitest";

import { naturalEditingKeys, type EditingKeyEvent } from "./naturalEditingKeys";

function key(key: string, mods: Partial<EditingKeyEvent> = {}): EditingKeyEvent {
  return { key, altKey: false, metaKey: false, ctrlKey: false, shiftKey: false, ...mods };
}

describe("naturalEditingKeys", () => {
  it("moves and deletes by word on Option, like a native macOS terminal", () => {
    expect(naturalEditingKeys(key("ArrowLeft", { altKey: true }), true)).toBe("\x1bb");
    expect(naturalEditingKeys(key("ArrowRight", { altKey: true }), true)).toBe("\x1bf");
    expect(naturalEditingKeys(key("Backspace", { altKey: true }), true)).toBe("\x1b\x7f");
    expect(naturalEditingKeys(key("Delete", { altKey: true }), true)).toBe("\x1bd");
  });

  it("moves and deletes by line on Command", () => {
    expect(naturalEditingKeys(key("ArrowLeft", { metaKey: true }), true)).toBe("\x01");
    expect(naturalEditingKeys(key("ArrowRight", { metaKey: true }), true)).toBe("\x05");
    expect(naturalEditingKeys(key("Backspace", { metaKey: true }), true)).toBe("\x15");
  });

  it("leaves plain keys, other chords and app shortcuts to xterm", () => {
    expect(naturalEditingKeys(key("ArrowLeft"), true)).toBeNull();
    expect(naturalEditingKeys(key("ArrowUp", { altKey: true }), true)).toBeNull();
    // Cmd+Option+Left is a raum pane-navigation shortcut.
    expect(naturalEditingKeys(key("ArrowLeft", { altKey: true, metaKey: true }), true)).toBeNull();
    expect(naturalEditingKeys(key("ArrowLeft", { altKey: true, shiftKey: true }), true)).toBeNull();
    expect(naturalEditingKeys(key("ArrowLeft", { altKey: true, ctrlKey: true }), true)).toBeNull();
  });

  it("does nothing off macOS, where Alt+arrow sequences are the convention", () => {
    expect(naturalEditingKeys(key("ArrowLeft", { altKey: true }), false)).toBeNull();
  });
});
