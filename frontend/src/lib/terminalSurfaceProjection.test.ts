import { describe, expect, it } from "vitest";

import { LAYOUT_UNIT, type PaneContent, type RuntimeCell } from "../stores/runtimeLayoutStore";
import type { TerminalRecord } from "../stores/terminalStore";
import type { Rect } from "./layoutTree";
import { projectTerminalSurfaces, sameSurfaceDescriptor } from "./terminalSurfaceProjection";

function rect(id: string, x = 0, y = 0): Rect {
  return { id, x, y, w: LAYOUT_UNIT / 2, h: LAYOUT_UNIT / 2 };
}

function cell(id: string, projectSlug: string, overrides: Partial<RuntimeCell> = {}): RuntimeCell {
  const tabId = `tab-${id}`;
  return {
    id,
    x: 0,
    y: 0,
    w: LAYOUT_UNIT,
    h: LAYOUT_UNIT,
    kind: "codex",
    tabs: [{ id: tabId, sessionId: `session-${id}` }],
    activeTabId: tabId,
    projectSlug,
    ...overrides,
  };
}

function terminal(sessionId: string, projectSlug = "alpha"): TerminalRecord {
  return {
    session_id: sessionId,
    project_slug: projectSlug,
    worktree_id: null,
    kind: "codex",
    created_unix: 1,
    workingState: "idle",
  };
}

describe("terminalSurfaceProjection", () => {
  it("keeps surface keys stable across project switches", () => {
    const alpha = cell("alpha", "alpha");
    const beta = cell("beta", "beta");

    const first = projectTerminalSurfaces({
      cells: [alpha, beta],
      activeRectMap: new Map([["alpha", rect("alpha")]]),
      minimizedPaneIds: new Set(),
      crossProjectMode: null,
      projectedSessionIds: [],
      projectedRectMap: new Map(),
      terminalById: {},
      maximizedPaneId: null,
    });
    const second = projectTerminalSurfaces({
      cells: [alpha, beta],
      activeRectMap: new Map([["beta", rect("beta")]]),
      minimizedPaneIds: new Set(),
      crossProjectMode: null,
      projectedSessionIds: [],
      projectedRectMap: new Map(),
      terminalById: {},
      maximizedPaneId: null,
    });

    expect(first.map((surface) => surface.key).sort()).toEqual(
      second.map((surface) => surface.key).sort(),
    );
    expect(first.find((surface) => surface.key === "tab-alpha")?.visible).toBe(true);
    expect(second.find((surface) => surface.key === "tab-alpha")?.visible).toBe(false);
    expect(second.find((surface) => surface.key === "tab-alpha")?.rect).toBeNull();
    expect(second.find((surface) => surface.key === "tab-beta")?.visible).toBe(true);
  });

  it("reuses layout-owned surfaces in cross-project views", () => {
    const alpha = cell("alpha", "alpha");
    const surfaces = projectTerminalSurfaces({
      cells: [alpha],
      activeRectMap: new Map([["alpha", rect("alpha")]]),
      minimizedPaneIds: new Set(),
      crossProjectMode: "completed",
      projectedSessionIds: ["session-alpha"],
      projectedRectMap: new Map([["session-alpha", rect("session-alpha", 5000, 0)]]),
      terminalById: { "session-alpha": terminal("session-alpha") },
      maximizedPaneId: null,
    });

    expect(surfaces).toHaveLength(1);
    expect(surfaces[0].key).toBe("tab-alpha");
    expect(surfaces[0].visible).toBe(true);
    expect(surfaces[0].rect?.x).toBe(5000);
  });

  it("deduplicates duplicate session ids", () => {
    const primary = cell("primary", "alpha", {
      tabs: [{ id: "tab-primary", sessionId: "shared" }],
      activeTabId: "tab-primary",
    });
    const duplicate = cell("duplicate", "alpha", {
      tabs: [{ id: "tab-duplicate", sessionId: "shared" }],
      activeTabId: "tab-duplicate",
    });

    const surfaces = projectTerminalSurfaces({
      cells: [primary, duplicate],
      activeRectMap: new Map([["duplicate", rect("duplicate")]]),
      minimizedPaneIds: new Set(),
      crossProjectMode: null,
      projectedSessionIds: [],
      projectedRectMap: new Map(),
      terminalById: {},
      maximizedPaneId: null,
    });

    expect(surfaces.filter((surface) => surface.sessionId === "shared")).toHaveLength(1);
    expect(surfaces[0].key).toBe("tab-duplicate");
    expect(surfaces[0].visible).toBe(true);
  });

  it("does not mount unsessioned tabs outside the active projection", () => {
    const alpha = cell("alpha", "alpha", {
      tabs: [{ id: "tab-alpha" }],
      activeTabId: "tab-alpha",
    });
    const beta = cell("beta", "beta", {
      tabs: [{ id: "tab-beta" }],
      activeTabId: "tab-beta",
    });

    const surfaces = projectTerminalSurfaces({
      cells: [alpha, beta],
      activeRectMap: new Map([["alpha", rect("alpha")]]),
      minimizedPaneIds: new Set(),
      crossProjectMode: null,
      projectedSessionIds: [],
      projectedRectMap: new Map(),
      terminalById: {},
      maximizedPaneId: null,
    });

    expect(surfaces.map((surface) => surface.key)).toEqual(["tab-alpha"]);
  });

  it("keeps siblings of a maximized pane visible at their committed rects so the maximize transition can grow over them", () => {
    const alpha = cell("alpha", "alpha");
    const beta = cell("beta", "alpha");

    const surfaces = projectTerminalSurfaces({
      cells: [alpha, beta],
      activeRectMap: new Map([
        ["alpha", rect("alpha")],
        ["beta", rect("beta", 5000, 0)],
      ]),
      minimizedPaneIds: new Set(),
      crossProjectMode: null,
      projectedSessionIds: [],
      projectedRectMap: new Map(),
      terminalById: {},
      maximizedPaneId: "beta",
    });

    // Sibling stays mounted/visible at its rect — the `.pane-maximized`
    // z-index lift on `beta` covers it visually. Hiding it here would snap
    // it out instead of letting the maximize/restore transition grow over
    // and uncover it.
    expect(surfaces.find((surface) => surface.cellId === "alpha")).toMatchObject({
      visible: true,
      maximized: false,
    });
    expect(surfaces.find((surface) => surface.cellId === "beta")).toMatchObject({
      visible: true,
      maximized: true,
    });
  });

  it("routes every cell to its preview rect while a drag preview shows", () => {
    const source = cell("source", "alpha");
    const sibling = cell("sibling", "alpha");
    const committedSourceRect = rect("source");
    const committedSiblingRect = rect("sibling");
    // The preview tree projects the sibling into a different slot (it grew to
    // absorb the space the dragged pane vacated) and the dragged pane into its
    // landing slot: both surfaces follow, as the native grid's panes do.
    const previewSiblingRect: Rect = { id: "sibling", x: 0, y: 0, w: 9000, h: 9000 };
    const previewSourceRect: Rect = { id: "source", x: 9000, y: 0, w: 1000, h: 1000 };

    const surfaces = projectTerminalSurfaces({
      cells: [source, sibling],
      activeRectMap: new Map([
        ["source", committedSourceRect],
        ["sibling", committedSiblingRect],
      ]),
      minimizedPaneIds: new Set(),
      crossProjectMode: null,
      projectedSessionIds: [],
      projectedRectMap: new Map(),
      terminalById: {},
      maximizedPaneId: null,
      previewRectMap: new Map([
        ["sibling", previewSiblingRect],
        ["source", previewSourceRect],
      ]),
    });

    const sourceSurface = surfaces.find((s) => s.cellId === "source");
    const siblingSurface = surfaces.find((s) => s.cellId === "sibling");

    expect(sourceSurface?.rect).toEqual(previewSourceRect);
    expect(siblingSurface?.rect).toEqual(previewSiblingRect);
    // Without a preview each surface sits at its committed rect.
    const settled = projectTerminalSurfaces({
      cells: [source, sibling],
      activeRectMap: new Map([
        ["source", committedSourceRect],
        ["sibling", committedSiblingRect],
      ]),
      minimizedPaneIds: new Set(),
      crossProjectMode: null,
      projectedSessionIds: [],
      projectedRectMap: new Map(),
      terminalById: {},
      maximizedPaneId: null,
      previewRectMap: null,
    });
    expect(settled.find((s) => s.cellId === "source")?.rect).toEqual(committedSourceRect);
  });

  it("lets cross-project projected rects win over drag preview rects", () => {
    const owner = cell("owner", "alpha");
    const projected: Rect = { id: "session-owner", x: 5000, y: 0, w: 5000, h: 5000 };
    const preview: Rect = { id: "owner", x: 0, y: 5000, w: 5000, h: 5000 };

    const surfaces = projectTerminalSurfaces({
      cells: [owner],
      activeRectMap: new Map([["owner", rect("owner")]]),
      minimizedPaneIds: new Set(),
      crossProjectMode: "completed",
      projectedSessionIds: ["session-owner"],
      projectedRectMap: new Map([["session-owner", projected]]),
      terminalById: { "session-owner": terminal("session-owner") },
      maximizedPaneId: null,
      previewRectMap: new Map([["owner", preview]]),
    });

    expect(surfaces[0].rect).toEqual(projected);
  });

  it("emits invisible no-rect surfaces for off-tree minimized panes", () => {
    const offTree: PaneContent = {
      id: "stashed",
      kind: "claude-code",
      tabs: [{ id: "tab-stashed", sessionId: "session-stashed" }],
      activeTabId: "tab-stashed",
      projectSlug: "alpha",
    };
    const surfaces = projectTerminalSurfaces({
      cells: [],
      offTreePanes: [offTree],
      activeRectMap: new Map(),
      minimizedPaneIds: new Set(["stashed"]),
      crossProjectMode: null,
      projectedSessionIds: [],
      projectedRectMap: new Map(),
      terminalById: {},
      maximizedPaneId: null,
    });
    expect(surfaces).toHaveLength(1);
    expect(surfaces[0]).toMatchObject({
      key: "tab-stashed",
      source: "layout",
      cellId: "stashed",
      sessionId: "session-stashed",
      rect: null,
      visible: false,
      maximized: false,
    });
  });

  it("only mounts projected orphan harness sessions", () => {
    const surfaces = projectTerminalSurfaces({
      cells: [],
      activeRectMap: new Map(),
      minimizedPaneIds: new Set(),
      crossProjectMode: "working",
      projectedSessionIds: ["orphan-session", "missing-record"],
      projectedRectMap: new Map([["orphan-session", rect("orphan-session")]]),
      terminalById: {
        "orphan-session": terminal("orphan-session"),
        "hidden-orphan": terminal("hidden-orphan"),
      },
      maximizedPaneId: null,
    });

    expect(surfaces).toHaveLength(1);
    expect(surfaces.find((surface) => surface.key === "orphan:orphan-session")).toMatchObject({
      key: "orphan:orphan-session",
      source: "orphan",
      visible: true,
    });
    expect(surfaces.find((surface) => surface.key === "orphan:hidden-orphan")).toBeUndefined();
  });

  it("carries no focus state: identical inputs minus focus produce identical descriptors", () => {
    const alpha = cell("alpha", "alpha");
    const beta = cell("beta", "alpha");
    const args = {
      cells: [alpha, beta],
      activeRectMap: new Map([
        ["alpha", rect("alpha")],
        ["beta", rect("beta", 5000, 0)],
      ]),
      minimizedPaneIds: new Set<string>(),
      crossProjectMode: null,
      projectedSessionIds: [],
      projectedRectMap: new Map(),
      terminalById: {},
      maximizedPaneId: null,
    };

    const first = projectTerminalSurfaces(args);
    const second = projectTerminalSurfaces(args);

    // `active` is gone from the descriptor entirely — the host derives it from
    // the scalar focused-cell signal, so the projector has nothing focus-shaped
    // left to rerun for.
    expect(first.every((s) => !("active" in s))).toBe(true);
    expect(first).toHaveLength(second.length);
    for (let i = 0; i < first.length; i++) {
      expect(sameSurfaceDescriptor(first[i], second[i])).toBe(true);
    }
  });

  describe("sameSurfaceDescriptor", () => {
    const base = (): ReturnType<typeof projectTerminalSurfaces>[number] =>
      projectTerminalSurfaces({
        cells: [cell("alpha", "alpha")],
        activeRectMap: new Map([["alpha", rect("alpha")]]),
        minimizedPaneIds: new Set(),
        crossProjectMode: null,
        projectedSessionIds: [],
        projectedRectMap: new Map(),
        terminalById: {},
        maximizedPaneId: null,
      })[0];

    it("treats structurally equal descriptors as the same", () => {
      expect(sameSurfaceDescriptor(base(), base())).toBe(true);
    });

    it("notices a moved rect", () => {
      const moved = { ...base(), rect: rect("alpha", 100, 0) };
      expect(sameSurfaceDescriptor(base(), moved)).toBe(false);
    });

    it("notices session, recovery and pending review-spawn changes", () => {
      expect(sameSurfaceDescriptor(base(), { ...base(), sessionId: "other" })).toBe(false);
      expect(sameSurfaceDescriptor(base(), { ...base(), recoverableAfterReboot: true })).toBe(
        false,
      );
      expect(sameSurfaceDescriptor(base(), { ...base(), initialPrompt: "review" })).toBe(false);
      expect(sameSurfaceDescriptor(base(), { ...base(), promptAuthor: "doppel" })).toBe(false);
      expect(sameSurfaceDescriptor(base(), { ...base(), modelOverride: { model: "opus" } })).toBe(
        false,
      );
    });

    it("carries who wrote a tab's initial prompt next to it", () => {
      const launched = cell("alpha", "alpha", {
        tabs: [{ id: "tab-alpha", initialPrompt: "Fix it.", promptAuthor: "doppel" }],
      });
      const [surface] = projectTerminalSurfaces({
        cells: [launched],
        activeRectMap: new Map([["alpha", rect("alpha")]]),
        minimizedPaneIds: new Set(),
        crossProjectMode: null,
        projectedSessionIds: [],
        projectedRectMap: new Map(),
        terminalById: {},
        maximizedPaneId: null,
      });
      expect(surface.initialPrompt).toBe("Fix it.");
      expect(surface.promptAuthor).toBe("doppel");
      expect(base().promptAuthor).toBeUndefined();
    });

    it("notices visibility and maximize changes", () => {
      expect(sameSurfaceDescriptor(base(), { ...base(), visible: false })).toBe(false);
      expect(sameSurfaceDescriptor(base(), { ...base(), maximized: true })).toBe(false);
    });
  });
});
