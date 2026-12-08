/**
 * The pure helpers behind the compact sidebar rows: how a diffstat splits into
 * two segments, and which parts of a pane tab's label the tree drops.
 */
import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => null) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn(), openPath: vi.fn() }));

import { diffBarSegments } from "./diff-bar";
import { sidebarSessionLabel } from "./session-rows";

describe("diffBarSegments", () => {
  it("splits the width in proportion", () => {
    expect(diffBarSegments(30, 10, 40)).toEqual({ ins: 30, del: 10 });
  });

  it("keeps a lopsided side visible", () => {
    expect(diffBarSegments(1, 999, 40)).toEqual({ ins: 3, del: 37 });
    expect(diffBarSegments(999, 1, 40)).toEqual({ ins: 37, del: 3 });
  });

  it("gives a one-sided change the whole bar, and no churn nothing", () => {
    expect(diffBarSegments(5, 0, 40)).toEqual({ ins: 40, del: 0 });
    expect(diffBarSegments(0, 5, 40)).toEqual({ ins: 0, del: 40 });
    expect(diffBarSegments(0, 0, 40)).toEqual({ ins: 0, del: 0 });
  });
});

describe("sidebarSessionLabel", () => {
  const redundant = ["slidemind", "Slidemind", "intern-slidemind", "dev", "slidemind/dev"];

  it("drops the parts the tree already shows", () => {
    expect(sidebarSessionLabel("Shell · intern-slidemind", "shell", redundant)).toBe("Shell");
    expect(sidebarSessionLabel("Shell · intern-slidemind · vim", "shell", redundant)).toBe(
      "Shell · vim",
    );
    expect(sidebarSessionLabel("Codex · slidemind/dev", "codex", redundant)).toBe("Codex");
  });

  it("falls back to the harness name when nothing is left", () => {
    expect(sidebarSessionLabel("intern-slidemind", "codex", redundant)).toBe("Codex");
  });

  it("drops a harness's leading status glyph and keeps a real title", () => {
    expect(sidebarSessionLabel("✳ Subagent greeting test", "claude-code", redundant)).toBe(
      "Subagent greeting test",
    );
    expect(sidebarSessionLabel("Refactor slide parser", "codex", redundant)).toBe(
      "Refactor slide parser",
    );
  });
});
