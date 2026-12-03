/**
 * Sessions doppel started run in the background, so they show up in the dock
 * before anywhere else. Their chips say where they came from (a monochrome
 * mark and "Started by doppel for: …") and are not lumped in with the
 * sessions recovered after a restart.
 */
import { cleanup, render, screen } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async () => null),
  Channel: class {},
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));

import { Dock } from "./dock";
import { DoppelSessionMark, doppelItemForSessions } from "./doppel-session-mark";
import { __resetDoppelForTests, __setDoppelViewForTests } from "../lib/doppel";
import { doppelItem, doppelViewFixture } from "../lib/doppel.testkit";
import { type ProjectListItem, setActiveProjectSlug, setProjects } from "../stores/projectStore";
import { setTerminals } from "../stores/terminalStore";

const PROJECT: ProjectListItem = {
  slug: "alpha",
  name: "Alpha",
  color: "#888",
  sigil: "α",
  rootPath: "/repo",
  inRepoSettings: false,
  hasRaumToml: false,
  hidden: false,
};

const session = (session_id: string, created_unix: number) => ({
  session_id,
  project_slug: "alpha",
  worktree_id: null,
  kind: "codex" as const,
  created_unix,
});

beforeEach(() => {
  setProjects([PROJECT]);
  setActiveProjectSlug("alpha");
  __setDoppelViewForTests(
    doppelViewFixture({
      projectSlug: "alpha",
      items: [
        doppelItem({
          title: "Bump tauri for the CSP fix",
          status: "claimed",
          claimedBy: "raum-codex-fix",
          dispatched: true,
        }),
      ],
    }),
  );
});

afterEach(() => {
  cleanup();
  __resetDoppelForTests();
  setTerminals([]);
});

describe("dock attribution", () => {
  it("marks a session doppel started and keeps it out of the recovered group", () => {
    setTerminals([session("raum-codex-fix", 2), session("raum-codex-old", 1)]);
    render(() => <Dock minimizedPanes={[]} onRestore={() => {}} />);
    const chips = screen.getAllByTestId("dock-orphan-chip");
    expect(chips).toHaveLength(2);
    const [doppel, recovered] = chips;
    expect(doppel!.querySelector('[data-testid="doppel-mark"]')!.getAttribute("aria-label")).toBe(
      "Started by doppel for: Bump tauri for the CSP fix",
    );
    // No warning ring: it is not a survivor of a restart.
    expect(doppel!.className).not.toContain("border-dashed");
    expect(recovered!.querySelector('[data-testid="doppel-mark"]')).toBeNull();
    expect(recovered!.className).toContain("border-dashed");
    // The "Recovered" label sits between them, in front of the survivors only.
    const label = screen.getByText("Recovered");
    expect(doppel!.compareDocumentPosition(label) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(
      label.compareDocumentPosition(recovered!) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  it("does not call a lone doppel session recovered", () => {
    setTerminals([session("raum-codex-fix", 2)]);
    render(() => <Dock minimizedPanes={[]} onRestore={() => {}} />);
    expect(screen.getAllByTestId("dock-orphan-chip")).toHaveLength(1);
    expect(screen.queryByText("Recovered")).toBeNull();
  });

  it("gives the pane header the same mark, with the attribution as its tooltip", () => {
    render(() => (
      <>
        <DoppelSessionMark item={doppelItemForSessions(["raum-codex-fix"])} titled />
        <DoppelSessionMark item={doppelItemForSessions(["someone-else"])} titled />
      </>
    ));
    const marks = screen.getAllByTestId("doppel-mark");
    expect(marks).toHaveLength(1);
    expect(marks[0]!.getAttribute("title")).toBe(
      "Started by doppel for: Bump tauri for the CSP fix",
    );
    // The mark is doppel's x², flat and still at this size.
    const figure = marks[0]!.querySelector('[data-testid="doppel-figure"]')!;
    expect(figure.getAttribute("data-mood")).toBe("mark");
    expect(figure.querySelectorAll("use")).toHaveLength(1);
  });
});
