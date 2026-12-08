/**
 * Dock — orphan selection and the orphan chip.
 *
 * Orphan selection: the pure `selectOrphanRecords` helper is exercised
 * directly so we don't have to render Solid or mock the
 * runtimeLayoutStore. The chip of an exited session is rendered once.
 */

import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn().mockResolvedValue(undefined) }));

import { invoke } from "@tauri-apps/api/core";
import { __resetTerminalStoreForTests, setTerminals } from "../stores/terminalStore";

import type { RuntimeCell } from "../stores/runtimeLayoutStore";
import type { TerminalRecord } from "../stores/terminalStore";

function makeCell(overrides: Partial<RuntimeCell> & { id: string }): RuntimeCell {
  return {
    kind: "claude-code",
    tabs: [],
    activeTabId: "",
    x: 0,
    y: 0,
    w: 100,
    h: 100,
    ...overrides,
  };
}

function makeRecord(overrides: Partial<TerminalRecord> & { session_id: string }): TerminalRecord {
  return {
    project_slug: "alpha",
    worktree_id: null,
    kind: "claude-code",
    created_unix: 0,
    workingState: "idle",
    ...overrides,
  };
}

describe("selectOrphanRecords", () => {
  it("shows only sessions of no project when no project is active", async () => {
    const { selectOrphanRecords } = await import("./dock");
    const byId = {
      "s-1": makeRecord({ session_id: "s-1" }),
      loose: makeRecord({ session_id: "loose", project_slug: null }),
    };
    expect(selectOrphanRecords(undefined, [], byId).map((r) => r.session_id)).toEqual(["loose"]);
  });

  it("excludes sessions that are already mounted in a cell", async () => {
    const { selectOrphanRecords } = await import("./dock");
    const cells = [
      makeCell({
        id: "c-1",
        projectSlug: "alpha",
        tabs: [{ id: "t-1", sessionId: "mounted" }],
        activeTabId: "t-1",
      }),
    ];
    const byId = {
      mounted: makeRecord({ session_id: "mounted" }),
      orphan: makeRecord({ session_id: "orphan" }),
    };
    const got = selectOrphanRecords("alpha", cells, byId);
    expect(got.map((r) => r.session_id)).toEqual(["orphan"]);
  });

  it("excludes sessions mounted in live layout terminals even if the tab has not flushed sessionId yet", async () => {
    const { selectOrphanRecords } = await import("./dock");
    const cells = [
      makeCell({
        id: "c-1",
        projectSlug: "alpha",
        tabs: [{ id: "t-1" }],
        activeTabId: "t-1",
      }),
    ];
    const byId = {
      mounted: makeRecord({ session_id: "mounted" }),
      orphan: makeRecord({ session_id: "orphan" }),
    };
    const got = selectOrphanRecords("alpha", cells, byId, new Set(["mounted"]));
    expect(got.map((r) => r.session_id)).toEqual(["orphan"]);
  });

  it("scopes orphans to the active project, and shows those of no project in every one", async () => {
    const { selectOrphanRecords } = await import("./dock");
    // The boot reconciler adopts a live session that lost its row with no
    // project: it must be reachable (and closable) from whichever project is
    // open.
    const byId = {
      a: makeRecord({ session_id: "a", project_slug: "alpha", created_unix: 2 }),
      b: makeRecord({ session_id: "b", project_slug: "beta", created_unix: 2 }),
      c: makeRecord({ session_id: "c", project_slug: null, created_unix: 1 }),
    };
    expect(selectOrphanRecords("alpha", [], byId).map((r) => r.session_id)).toEqual(["a", "c"]);
    expect(selectOrphanRecords("beta", [], byId).map((r) => r.session_id)).toEqual(["b", "c"]);
    // Once placed back in the grid it is no orphan any more.
    expect(selectOrphanRecords("alpha", [], byId, new Set(["c"])).map((r) => r.session_id)).toEqual(
      ["a"],
    );
  });

  it("filters out closing sessions, then sorts project sessions by created_unix desc", async () => {
    const { selectOrphanRecords } = await import("./dock");
    const byId = {
      "live-old": makeRecord({ session_id: "live-old", created_unix: 100 }),
      "live-new": makeRecord({ session_id: "live-new", created_unix: 300 }),
      dead: makeRecord({ session_id: "dead", created_unix: 200, dead: true }),
      shell: makeRecord({ session_id: "shell", created_unix: 400, kind: "shell" }),
      closing: makeRecord({ session_id: "closing", created_unix: 500 }),
    };
    const got = selectOrphanRecords("alpha", [], byId, new Set(), new Set(["closing"]));
    expect(got.map((r) => r.session_id)).toEqual(["shell", "live-new", "dead", "live-old"]);
  });

  it("lists a dead adopted session of no project in every project's dock, until it is placed", async () => {
    const { selectOrphanRecords } = await import("./dock");
    // The reconciler adopts a tmux session whose program exited as `dead`,
    // with no project: its tmux session is still there, so it must stay
    // visible and closable wherever the user is.
    const byId = {
      zombie: makeRecord({ session_id: "zombie", project_slug: null, dead: true }),
    };
    for (const slug of ["alpha", "beta", undefined]) {
      expect(selectOrphanRecords(slug, [], byId).map((r) => r.session_id)).toEqual(["zombie"]);
    }
    expect(selectOrphanRecords("alpha", [], byId, new Set(["zombie"]))).toEqual([]);
    expect(selectOrphanRecords("alpha", [], byId, new Set(), new Set(["zombie"]))).toEqual([]);
  });
  it("lists a session of a project raum does not know in every project's dock", async () => {
    const { selectOrphanRecords } = await import("./dock");
    const byId = {
      stray: makeRecord({ session_id: "stray", project_slug: "removed" }),
      own: makeRecord({ session_id: "own", project_slug: "beta" }),
    };
    const known = new Set(["alpha", "beta"]);
    expect(
      selectOrphanRecords("alpha", [], byId, new Set(), new Set(), known).map((r) => r.session_id),
    ).toEqual(["stray"]);
    expect(
      selectOrphanRecords("beta", [], byId, new Set(), new Set(), known)
        .map((r) => r.session_id)
        .sort(),
    ).toEqual(["own", "stray"]);
    // Before the project list has loaded, every project counts as known.
    expect(selectOrphanRecords("alpha", [], byId).map((r) => r.session_id)).toEqual([]);
  });
});

describe("the chip of an exited orphan", () => {
  afterEach(() => {
    cleanup();
    __resetTerminalStoreForTests();
    vi.mocked(invoke).mockClear();
  });

  it("says it exited and closes with × and a confirm", async () => {
    const { Dock } = await import("./dock");
    setTerminals([
      {
        session_id: "raum-zombie-123456",
        project_slug: null,
        worktree_id: null,
        kind: "claude-code",
        created_unix: 1,
        dead: true,
      },
    ]);
    render(() => <Dock minimizedPanes={[]} onRestore={() => {}} />);

    expect(screen.getByText("exited")).toBeInTheDocument();
    const close = screen.getByLabelText(/^Close /);
    fireEvent.click(close);
    expect(vi.mocked(invoke)).not.toHaveBeenCalledWith("terminal_kill", expect.anything());
    fireEvent.click(screen.getByLabelText(/^Confirm kill /));
    expect(vi.mocked(invoke)).toHaveBeenCalledWith("terminal_kill", {
      sessionId: "raum-zombie-123456",
    });
  });

  it("places a session of a project raum does not know as one of no project", async () => {
    const { Dock } = await import("./dock");
    const { setProjects, setActiveProjectSlug, __resetProjectStoreForTests } =
      await import("../stores/projectStore");
    const { runtimeLayoutStore, __resetRuntimeLayoutForTests } =
      await import("../stores/runtimeLayoutStore");
    __resetRuntimeLayoutForTests();
    setProjects([
      {
        slug: "alpha",
        name: "Alpha",
        color: "#ff0000",
        sigil: "α",
        rootPath: "/tmp/alpha",
        inRepoSettings: false,
        hasRaumToml: false,
        hidden: false,
      },
    ]);
    setActiveProjectSlug("alpha");
    setTerminals([
      {
        session_id: "stray-1",
        project_slug: "removed",
        worktree_id: "/tmp/removed/wt",
        kind: "claude-code",
        created_unix: 1,
      },
    ]);
    render(() => <Dock minimizedPanes={[]} onRestore={() => {}} />);

    fireEvent.click(screen.getByTitle("Restore to grid"));
    // Bound to the unknown project it would be pruned out of every view while
    // counting as placed: neither in the grid nor in the dock.
    const placed = Object.values(runtimeLayoutStore.panes).find((pane) =>
      pane.tabs.some((tab) => tab.sessionId === "stray-1"),
    );
    expect(placed?.projectSlug).toBeUndefined();
    expect(placed?.worktreeId).toBeUndefined();
    expect(placed?.tabs[0].projectSlug).toBeUndefined();
    expect(runtimeLayoutStore.cells.some((cell) => cell.id === placed?.id)).toBe(true);
    __resetProjectStoreForTests();
    __resetRuntimeLayoutForTests();
  });

  it("says a reboot ghost whose conversation resumes is resumable", async () => {
    const { Dock } = await import("./dock");
    setTerminals([
      {
        session_id: "claude-code-ghost",
        project_slug: null,
        worktree_id: null,
        kind: "claude-code",
        created_unix: 1,
        dead: true,
        recoverable_after_reboot: true,
      },
    ]);
    render(() => <Dock minimizedPanes={[]} onRestore={() => {}} />);

    expect(screen.getByText("resumable")).toBeInTheDocument();
    expect(screen.queryByText("exited")).toBeNull();
  });
});
