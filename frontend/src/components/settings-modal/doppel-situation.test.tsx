/**
 * Where a project stands, in its settings under doppel: every line says what
 * doppel saw and where it came from, a guess says it is one, and the only
 * thing to do here is ⋯ → Not right (and Why? on the focus). Everything else
 * is said in the chat.
 */
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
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

import { DoppelProjectSituation } from "./doppel-situation";
import type {
  DoppelCommitment,
  DoppelFocus,
  DoppelProjectPicture,
  DoppelSituation,
} from "../../lib/doppel";

const DAY = 86_400_000;
/** 4 Dec 2026, noon, local time: the panel's clock in every test. */
const NOW = new Date(2026, 11, 4, 12, 0).getTime();
const AGO_2 = NOW - 2 * DAY; // 2 Dec
const AGO_6 = NOW - 6 * DAY; // 28 Nov

const guess = (over: Partial<DoppelFocus> = {}): DoppelFocus => ({
  id: "abc123",
  text: "Get the importer working",
  kind: "evolve",
  setBy: "drafted",
  origin: "model_from_project",
  evidence: [
    { kind: "prompt", atMs: AGO_6, excerpt: "start on the CSV importer" },
    { kind: "commit", atMs: AGO_2, excerpt: "importer: parse dates", reference: "1a2b3c4" },
  ],
  atMs: AGO_2,
  expiresMs: NOW + 5 * DAY,
  ...over,
});
const release = (over: Partial<DoppelCommitment> = {}): DoppelCommitment => ({
  id: "release",
  kind: "release",
  subject: "v2.1.0",
  atMs: AGO_6,
  seenMs: NOW,
  origin: "observed_by_code",
  support: { state: "unasked" },
  ...over,
});
const situation = (over: Partial<DoppelSituation> = {}): DoppelSituation => ({
  commitments: [],
  state: { state: "unknown" },
  blind: {},
  ...over,
});
const picture = (s: DoppelSituation): DoppelProjectPicture => ({
  projectSlug: "p",
  owed: [],
  settled: [],
  checkedAtMs: {},
  blind: {},
  situation: s,
});

/** The panel for project `p`, reading `s` as its picture. */
async function panel(s: DoppelSituation) {
  invoke.mockImplementation(async (cmd: unknown) =>
    cmd === "doppel_project_picture" ? picture(s) : null,
  );
  render(() => <DoppelProjectSituation slug="p" />);
  return screen.findByTestId("doppel-situation");
}
const called = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);
const text = (id: string) => screen.getAllByTestId(id).map((el) => el.textContent);
/** The ⋯ menu beside a row, opened; its items. */
async function menu(row: HTMLElement) {
  await fireEvent.keyDown(within(row).getByTestId("doppel-situation-menu"), { key: "Enter" });
  await screen.findAllByRole("menuitem");
  return screen.getAllByRole("menuitem");
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(NOW);
});

afterEach(() => {
  vi.useRealTimers();
  cleanup();
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
  changed = undefined;
});

describe("<DoppelProjectSituation>", () => {
  it("situation panel shows guess label and Not right", async () => {
    await panel(situation({ focus: guess() }));
    expect(screen.getByText("Where this project stands")).toBeTruthy();
    const focus = screen.getByTestId("doppel-situation-focus");
    expect(focus.textContent).toBe(
      `Working toward: “Get the importer working”A guess from what you typed on 2 Dec. Tell doppel in the chat if it is wrong.`,
    );
    const items = await menu(focus);
    expect(items.map((el) => el.textContent)).toEqual(["Why?", "Not right"]);
    await fireEvent.keyDown(screen.getByText("Not right"), { key: "Enter" });
    expect(called("doppel_situation_forget")).toEqual([{ projectSlug: "p", id: "focus" }]);
  });

  it("lists the guess's evidence with dates under Why?", async () => {
    await panel(situation({ focus: guess() }));
    const focus = screen.getByTestId("doppel-situation-focus");
    await menu(focus);
    await fireEvent.keyDown(screen.getByText("Why?"), { key: "Enter" });
    const why = await screen.findByTestId("doppel-situation-why");
    expect([...why.querySelectorAll("li")].map((li) => li.textContent)).toEqual([
      `28 Nov: start on the CSV importer`,
      `2 Dec: importer: parse dates`,
    ]);
  });

  it("says who said what, in the exact words", async () => {
    await panel(
      situation({
        focus: guess({ setBy: "owner", origin: "developer_typed", atMs: AGO_2 }),
        commitments: [
          release({ support: { state: "confirmed", atMs: AGO_2 } }),
          {
            id: "service:production",
            kind: "service",
            subject: "production",
            atMs: AGO_2,
            seenMs: NOW,
            origin: "observed_by_code",
            support: { state: "confirmed", atMs: AGO_2 },
          },
          {
            id: "promise:aa11bb",
            kind: "promise",
            subject: "ship the importer",
            atMs: AGO_2,
            seenMs: 0,
            dueMs: NOW + 3 * DAY,
            origin: "developer_typed",
            support: { state: "unasked" },
          },
        ],
        outside: { people: 3, sinceMs: NOW - 90 * DAY, newestMs: AGO_6, newestNumber: 88 },
        state: { state: "idle", lastWorkMs: AGO_6 },
        blind: { deployments: "gh is not logged in.", authors: "GitHub did not answer" },
        next: {
          rung: "demand",
          kind: "respond",
          action: { action: "look" },
          subject: "pull_requests:review:41#d41",
          reason: "pull request #41, opened on 2 Dec, waits for your review",
          because: "pull request #41, opened on 2 Dec, waits for the developer's review",
          evidenceAtMs: AGO_2,
          guess: false,
        },
        last: {
          rung: "focus",
          kind: "evolve",
          action: { action: "look" },
          subject: "focus:abc123",
          reason: "you are working toward “Get the importer working”",
          because: "the developer is working toward “Get the importer working”",
          evidenceAtMs: AGO_6,
          guess: false,
          atMs: AGO_2,
        },
      }),
    );
    expect(text("doppel-situation-focus")).toEqual([
      `Working toward: “Get the importer working”You said so on 2 Dec.`,
    ]);
    expect(text("doppel-situation-commitment")).toEqual([
      `Published: v2.1.0 on 28 NovPeople rely on it (you said so on 2 Dec).`,
      `Runs at: production, last deployed 2 DecPeople use it (you said so).`,
      `Promised: “ship the importer” by 7 DecYou said so on 2 Dec.`,
    ]);
    expect(text("doppel-situation-outside")).toEqual([
      `3 people outside the project opened issues or pull requests in the last 90 days (newest #88 on 28 Nov).`,
    ]);
    expect(text("doppel-situation-activity")).toEqual([`Last worked on: 28 Nov`]);
    expect(text("doppel-situation-blind")).toEqual([
      "Could not check deployments: gh is not logged in.",
      "Could not check issues: GitHub did not answer.",
    ]);
    expect(text("doppel-situation-next")).toEqual([
      "Next on its own: pull request #41, opened on 2 Dec, waits for your review.",
    ]);
    expect(text("doppel-situation-last")).toEqual([
      `Last on its own: you are working toward “Get the importer working” (2 Dec).`,
    ]);
    expect(screen.getByText("To change any of this, tell doppel in the chat.")).toBeTruthy();
  });

  it("says what it does not know as such, and offers nothing to switch", async () => {
    const root = await panel(situation({ commitments: [release()] }));
    expect(text("doppel-situation-focus")).toEqual([
      "Working toward: not knownTell doppel in the chat what you are working toward.",
    ]);
    expect(text("doppel-situation-commitment")).toEqual([
      `Published: v2.1.0 on 28 NovNot asked yet whether people rely on it.`,
    ]);
    expect(text("doppel-situation-activity")).toEqual([
      "Could not tell when it was last worked on.",
    ]);
    expect(text("doppel-situation-next")).toEqual(["Nothing to do on its own right now."]);
    expect(screen.queryByTestId("doppel-situation-last")).toBeNull();
    expect(screen.queryByTestId("doppel-situation-outside")).toBeNull();
    // No focus: nothing to correct. No switch and no text entry anywhere.
    const focus = screen.getByTestId("doppel-situation-focus");
    expect(within(focus).queryByTestId("doppel-situation-menu")).toBeNull();
    expect(root.querySelector('[role="switch"], input, textarea, select')).toBeNull();
  });

  it("asks before dropping what the user said people rely on", async () => {
    await panel(
      situation({ commitments: [release({ support: { state: "confirmed", atMs: AGO_2 } })] }),
    );
    const row = screen.getByTestId("doppel-situation-commitment");
    const items = await menu(row);
    expect(items.map((el) => el.textContent)).toEqual(["Not right"]);
    await fireEvent.keyDown(screen.getByText("Not right"), { key: "Enter" });
    const confirm = await screen.findByTestId("doppel-confirm");
    expect(confirm.textContent).toContain("You said people rely on this. Drop it anyway?");
    expect(called("doppel_situation_forget")).toEqual([]);
    await fireEvent.click(within(confirm).getByText("Keep it"));
    expect(screen.queryByTestId("doppel-confirm")).toBeNull();
    expect(called("doppel_situation_forget")).toEqual([]);

    await menu(row);
    await fireEvent.keyDown(screen.getByText("Not right"), { key: "Enter" });
    await fireEvent.click(within(await screen.findByTestId("doppel-confirm")).getByText("Drop it"));
    expect(called("doppel_situation_forget")).toEqual([{ projectSlug: "p", id: "release" }]);
  });

  it("drops an unconfirmed entry at once and says why when it could not", async () => {
    await panel(situation({ commitments: [release()] }));
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_situation_forget") throw "That is no longer there.";
      return cmd === "doppel_project_picture" ? picture(situation()) : null;
    });
    await menu(screen.getByTestId("doppel-situation-commitment"));
    await fireEvent.keyDown(screen.getByText("Not right"), { key: "Enter" });
    expect(called("doppel_situation_forget")).toEqual([{ projectSlug: "p", id: "release" }]);
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toBe(
        "Could not drop it: That is no longer there.",
      ),
    );
  });

  it("reads the picture again when doppel changes the project", async () => {
    await panel(situation());
    expect(called("doppel_project_picture")).toHaveLength(1);
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_project_picture" ? picture(situation({ focus: guess() })) : null,
    );
    changed?.({ payload: { projectSlug: "other" } });
    expect(called("doppel_project_picture")).toHaveLength(1);
    changed?.({ payload: { projectSlug: "p" } });
    await waitFor(() =>
      expect(screen.getByTestId("doppel-situation-focus").textContent).toContain(
        "Get the importer working",
      ),
    );
  });

  it("shows nothing while the picture cannot be read", async () => {
    render(() => <DoppelProjectSituation slug="p" />);
    await waitFor(() => expect(called("doppel_project_picture")).toHaveLength(1));
    expect(screen.queryByTestId("doppel-situation")).toBeNull();
  });
});
