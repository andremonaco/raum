/**
 * What doppel owes, in a project's settings under doppel: read-only lines in
 * fixed groups, refetched when the project changes. Nothing to click but a
 * line's link.
 */
import { cleanup, render, screen, waitFor } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn(async (..._args: unknown[]): Promise<unknown> => null);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  Channel: class {},
}));
let changed: ((ev: { payload: { projectSlug?: string } }) => void) | undefined;
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (_name: string, cb: typeof changed) => {
    changed = cb;
    return () => {};
  }),
}));
const opened = vi.fn(async (_url: string) => undefined);
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: (url: string) => opened(url) }));

import { DoppelOwed } from "./doppel-owed";
import type { DoppelDuty, DoppelProjectPicture } from "../../lib/doppel";

/** 4 Dec 2026, noon, local time. */
const NOW = new Date(2026, 11, 4, 12, 0).getTime();

const duty = (over: Partial<DoppelDuty> = {}): DoppelDuty => ({
  id: "d1",
  kind: "verify",
  state: "blocked",
  nextActor: "developer",
  title: "cargo test on main",
  result: "No CI workflow runs cargo test.",
  dueMs: null,
  retryAtMs: null,
  itemId: null,
  createdAtMs: NOW - 3 * 3600_000,
  updatedAtMs: NOW - 3600_000,
  closedAtMs: null,
  link: null,
  checkedAtMs: NOW - 4 * 60_000,
  actions: ["done", "drop"],
  standing: false,
  coveredBy: null,
  ...over,
});
const picture = (over: Partial<DoppelProjectPicture> = {}): DoppelProjectPicture => ({
  projectSlug: "p",
  owed: [],
  settled: [],
  checkedAtMs: {},
  blind: {},
  situation: { commitments: [], state: { state: "unknown" }, blind: {} },
  ...over,
});

function serve(p: DoppelProjectPicture | null) {
  invoke.mockImplementation(async (cmd: unknown) => {
    if (cmd !== "doppel_project_picture") return null;
    if (!p) throw "doppel is not running";
    return p;
  });
}
const lines = () => screen.getAllByTestId("doppel-owed-group").map((g) => g.textContent);

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(NOW);
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  invoke.mockReset();
  opened.mockClear();
  changed = undefined;
});

describe("<DoppelOwed>", () => {
  it("lists each duty under its group, in order, as plain text", async () => {
    serve(
      picture({
        owed: [
          duty(),
          duty({ id: "d2", nextActor: "doppel", title: "bun run test:e2e", result: null }),
          duty({ id: "d3", kind: "fix", nextActor: "agent", title: "Fix: retry storm" }),
          duty({ id: "d4", nextActor: "outside", title: "cargo clippy on fix-1" }),
        ],
        settled: [
          duty({
            id: "d5",
            state: "done",
            title: "typos on main",
            result: "CI ran it and passed.",
            closedAtMs: NOW - 86_400_000,
          }),
        ],
      }),
    );
    render(() => <DoppelOwed slug="p" />);
    await screen.findByTestId("doppel-owed");
    expect(lines()).toEqual([
      "Waiting on youcargo test on main — No CI workflow runs cargo test.",
      "doppel is followingbun run test:e2e — doppel is following it",
      "An agent is on itFix: retry storm — an agent is on it",
      "Waiting on otherscargo clippy on fix-1 — waiting on CI",
      "Settled this weektypos on main — CI ran it and passed.",
    ]);
    // Read-only: no switch, no field, no button but a link.
    expect(screen.queryByRole("switch")).toBeNull();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("says when nothing is owed and shows nothing while it cannot be read", async () => {
    serve(picture());
    render(() => <DoppelOwed slug="p" />);
    expect((await screen.findByTestId("doppel-owed")).textContent).toBe("Nothing is owed.");
    cleanup();
    serve(null);
    render(() => <DoppelOwed slug="p" />);
    await waitFor(() => expect(invoke).toHaveBeenCalled());
    expect(screen.queryByTestId("doppel-owed")).toBeNull();
  });

  it("a line with a link opens it", async () => {
    serve(picture({ owed: [duty({ link: "https://github.com/o/r/pull/12" })] }));
    render(() => <DoppelOwed slug="p" />);
    const link = await screen.findByRole("button", {
      name: "cargo test on main — No CI workflow runs cargo test.",
    });
    link.click();
    expect(opened).toHaveBeenCalledWith("https://github.com/o/r/pull/12");
  });

  it("reads again when its project changes, not another", async () => {
    serve(picture());
    render(() => <DoppelOwed slug="p" />);
    await screen.findByText("Nothing is owed.");
    serve(picture({ owed: [duty()] }));
    changed?.({ payload: { projectSlug: "q" } });
    await Promise.resolve();
    expect(screen.queryByText("Nothing is owed.")).not.toBeNull();
    changed?.({ payload: { projectSlug: "p" } });
    await waitFor(() => expect(lines()).toHaveLength(1));
  });
});
