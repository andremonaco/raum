import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { nudgeTerminalFontSize, resetTerminalFontSize, terminalFontSize } from "./terminalFont";

/** The zoom range and its default (`terminalFont.ts`). */
const DEFAULT = 13;
const MIN = 8;
const MAX = 32;

describe("terminal font zoom store", () => {
  beforeEach(() => {
    try {
      localStorage.removeItem("raum.terminal.fontSize");
    } catch {
      /* jsdom always has localStorage; ignore otherwise */
    }
    resetTerminalFontSize();
  });

  afterEach(() => {
    resetTerminalFontSize();
  });

  it("resets to the default", () => {
    nudgeTerminalFontSize(7);
    expect(terminalFontSize()).toBe(DEFAULT + 7);
    expect(resetTerminalFontSize()).toBe(DEFAULT);
    expect(terminalFontSize()).toBe(DEFAULT);
  });

  it("nudges up and down within bounds", () => {
    expect(nudgeTerminalFontSize(2)).toBe(DEFAULT + 2);
    expect(terminalFontSize()).toBe(DEFAULT + 2);
    expect(nudgeTerminalFontSize(-2)).toBe(DEFAULT);
  });

  it("never zooms past the supported range, and rounds to whole pixels", () => {
    expect(nudgeTerminalFontSize(100)).toBe(MAX);
    expect(nudgeTerminalFontSize(10)).toBe(MAX);
    expect(nudgeTerminalFontSize(-100)).toBe(MIN);
    expect(nudgeTerminalFontSize(-10)).toBe(MIN);
    resetTerminalFontSize();
    expect(nudgeTerminalFontSize(0.6)).toBe(DEFAULT + 1);
  });

  it("falls back to the default for a size that is not a number", () => {
    expect(nudgeTerminalFontSize(Number.NaN)).toBe(DEFAULT);
  });

  it("persists the level to localStorage", () => {
    nudgeTerminalFontSize(5);
    expect(localStorage.getItem("raum.terminal.fontSize")).toBe(String(DEFAULT + 5));
  });
});
