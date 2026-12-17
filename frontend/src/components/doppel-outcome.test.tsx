/**
 * A result doppel owns ("Get raum 0.3.0 ready for release by Friday") as one
 * job in the chat: where it stands, who acts next, the question it asks with
 * its answers, the evidence of every required check, the terms and how they
 * changed, and the owner's controls. Mounting only reads; only a click sends
 * a control, at the terms revision on screen; nothing merges, tags,
 * publishes or deploys.
 */
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn(async (..._args: unknown[]): Promise<unknown> => null);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  Channel: class {},
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
const openUrl = vi.fn(async (..._args: unknown[]) => undefined);
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: (...a: unknown[]) => openUrl(...a) }));

import { DoppelOutcomeJob, DoppelOutcomeJobs } from "./doppel-outcome";
import { DoppelChat } from "./doppel-chat";
import {
  type DoppelOutcomeView,
  DOPPEL_OUTCOME_ENDED_SHOWN_MS,
  __resetDoppelOutcomesForTests,
  __setDoppelOutcomesForTests,
  doppelOutcomeAmend,
  doppelOutcomeChoices,
  doppelOutcomeControlOf,
  doppelOutcomeMenu,
  doppelOutcomeNeeds,
  doppelOutcomeStatus,
  doppelOutcomeTerms,
  doppelOutcomesShown,
} from "../lib/doppelOutcome";
import { __resetDoppelForTests, markDoppelIntroRead } from "../lib/doppel";
import { doppelViewFixture } from "../lib/doppel.testkit";
import type { ProjectListItem } from "../stores/projectStore";

const PROJECT: ProjectListItem = {
  slug: "p",
  name: "raum",
  color: "#888",
  sigil: "α",
  rootPath: "/repo",
  inRepoSettings: false,
  hasRaumToml: false,
  hidden: false,
};

/** Thursday 17 Dec 2026, noon, local; Friday ends a day and a half later. */
const NOW = new Date(2026, 11, 17, 12, 0).getTime();
const FRIDAY_END = new Date(2026, 11, 18, 23, 59, 59, 999).getTime();
const MONDAY_END = new Date(2026, 11, 21, 23, 59, 59, 999).getTime();
const ID = "o0123456789";
const PREPARE_KEY = "prepare@0.3.0@abc1234";
const SHIPPING = /\b(merge|tag|publish|deploy|ship)\b/i;

/** raum's release pull request proposes 0.2.2; fixes wait for a click. */
const outcome = (over: Partial<DoppelOutcomeView> = {}): DoppelOutcomeView => ({
  id: ID,
  projectSlug: "p",
  title: "raum 0.3.0 ready for release",
  state: "waiting",
  revision: 1,
  version: "0.3.0",
  blockers: [],
  dueDate: "2026-12-18",
  dueMs: FRIDAY_END,
  dueLabel: "Fri 18 Dec",
  overdue: false,
  scope:
    "the release pull request into `main`, the version in `src-tauri/Cargo.toml`, the newest heading of `src-tauri/CHANGELOG.md` and every check at its newest commit",
  stop: "I stop at ready: merging it, tagging and publishing stay with you, and this gives me no new permissions.",
  said: "Get raum 0.3.0 ready for release by Friday",
  candidate: {
    number: 42,
    url: "https://github.com/o/raum/pull/42",
    headRef: "release/v0.2.2",
    base: "main",
    head: "abc1234",
    state: "open",
    draft: false,
  },
  checks: [
    {
      key: "candidate",
      label: "the release pull request",
      status: "satisfied",
      nextActor: "outside",
      text: "#42 (`release/v0.2.2` into `main`) is open at abc1234",
      url: "https://github.com/o/raum/pull/42",
      observedAtMs: NOW - 60_000,
      at: "abc1234",
      held: false,
    },
    {
      key: "version",
      label: "the version in `src-tauri/Cargo.toml`",
      status: "failed",
      nextActor: "doppel",
      text: "`src-tauri/Cargo.toml` says 0.2.2 at abc1234, not 0.3.0",
      observedAtMs: NOW - 60_000,
      at: "abc1234",
      held: false,
    },
    {
      key: "changelog",
      label: "the newest heading of `src-tauri/CHANGELOG.md`",
      status: "failed",
      nextActor: "doppel",
      text: "`src-tauri/CHANGELOG.md` has no heading for 0.3.0 at abc1234; the newest is 0.2.1",
      observedAtMs: NOW - 60_000,
      at: "abc1234",
      held: false,
    },
    {
      key: "ci",
      label: "the checks",
      status: "waiting",
      nextActor: "outside",
      text: "2 still running at abc1234",
      url: "https://github.com/o/raum/actions/runs/7",
      observedAtMs: NOW - 60_000,
      at: "abc1234",
      held: false,
    },
  ],
  nextActor: "developer",
  nextStep: "It needs your answer.",
  nextDueMs: NOW + 20 * 60_000,
  blocker:
    "#42 proposes 0.2.2 at abc1234, not 0.3.0: the version in `src-tauri/Cargo.toml` and the newest heading of `src-tauri/CHANGELOG.md` need changing. Shall I prepare the correction in a worktree of my own from that commit? It stays there: nothing is pushed to `release/v0.2.2`.",
  decision: {
    key: `ask@${PREPARE_KEY}`,
    kind: "prepare",
    text: "#42 proposes 0.2.2 at abc1234, not 0.3.0: the version in `src-tauri/Cargo.toml` and the newest heading of `src-tauri/CHANGELOG.md` need changing. Shall I prepare the correction in a worktree of my own from that commit? It stays there: nothing is pushed to `release/v0.2.2`.",
    choices: [`prepare:${PREPARE_KEY}`, `decline:${PREPARE_KEY}`],
    askedAtMs: NOW - 60_000,
  },
  actions: [
    "amend",
    "pause",
    "take_over:candidate",
    "take_over:version",
    "take_over:changelog",
    "take_over:ci",
    `prepare:${PREPARE_KEY}`,
    `decline:${PREPARE_KEY}`,
    "close",
    "cancel",
  ],
  updatedAtMs: NOW - 60_000,
  ...over,
});

/** The same outcome once every required check holds at abc1234. */
const ready = (over: Partial<DoppelOutcomeView> = {}): DoppelOutcomeView =>
  outcome({
    state: "verified",
    title: "raum 0.3.0 ready for release",
    candidate: { ...outcome().candidate!, headRef: "release/v0.3.0" },
    checks: outcome().checks.map((c) => ({
      ...c,
      status: "satisfied" as const,
      text: `${c.key} holds`,
    })),
    nextActor: "developer",
    nextStep: "Ready: merging it is yours.",
    blocker: undefined,
    decision: {
      key: "ship@r1@abc1234",
      kind: "ship",
      text: "Ready: raum 0.3.0 holds every check at abc1234 on #42 (https://github.com/o/raum/pull/42). Merging it is yours; I merge no release.",
      askedAtMs: NOW,
    },
    verified: { candidate: 42, head: "abc1234", atMs: NOW - 5 * 60_000, confirmedAtMs: NOW },
    actions: [
      "amend",
      "pause",
      "take_over:candidate",
      "take_over:version",
      "take_over:changelog",
      "take_over:ci",
      "close",
      "cancel",
    ],
    ...over,
  });

const called = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);
const controls = () => called("doppel_outcome_control");

/** The jobs of project `p`, as the chat mounts them. */
function jobs(hint = vi.fn()) {
  render(() => (
    <ol>
      <DoppelOutcomeJobs projects={[PROJECT]} named={false} onHint={hint} now={NOW} />
    </ol>
  ));
  return hint;
}

async function openMenu() {
  await fireEvent.keyDown(screen.getByTestId("doppel-outcome-menu"), { key: "Enter" });
  return (await screen.findAllByRole("menuitem")).map((i) => i.textContent ?? "");
}

async function pick(label: string) {
  await fireEvent.keyDown(screen.getByText(label), { key: "Enter" });
}

beforeEach(() => {
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
  openUrl.mockClear();
});

afterEach(() => {
  cleanup();
  __resetDoppelOutcomesForTests();
});

// ── The contract ────────────────────────────────────────────────────────

describe("doppelOutcomeControlOf mirrors Control::from_action", () => {
  it("reads every action string the backend offers", () => {
    expect(doppelOutcomeControlOf("pause")).toEqual({ action: "pause" });
    expect(doppelOutcomeControlOf("resume")).toEqual({ action: "resume" });
    expect(doppelOutcomeControlOf("cancel")).toEqual({ action: "cancel" });
    expect(doppelOutcomeControlOf("close")).toEqual({ action: "close" });
    expect(doppelOutcomeControlOf("take_over:ci")).toEqual({ action: "take_over", check: "ci" });
    expect(doppelOutcomeControlOf("hand_back:blocker:2")).toEqual({
      action: "hand_back",
      check: "blocker:2",
    });
    expect(doppelOutcomeControlOf(`prepare:${PREPARE_KEY}`)).toEqual({
      action: "allow_prepare",
      key: PREPARE_KEY,
    });
    expect(doppelOutcomeControlOf(`decline:${PREPARE_KEY}`)).toEqual({
      action: "decline_prepare",
      key: PREPARE_KEY,
    });
    expect(doppelOutcomeControlOf("bind:12")).toEqual({ action: "bind", number: 12 });
    expect(doppelOutcomeControlOf("resolve:2")).toEqual({ action: "resolve_blocker", n: 2 });
    expect(doppelOutcomeControlOf("keep:closed@12")).toEqual({ action: "keep", key: "closed@12" });
  });

  it("takes nothing else: amend carries terms, and no action ships", () => {
    for (const action of [
      "amend",
      "pause:now",
      "take_over",
      "bind:x",
      "bind:-1",
      "resolve:1.5",
      "merge",
      "merge:42",
      "tag:v0.3.0",
      "publish",
      "deploy",
      "ship",
      "",
    ]) {
      expect(doppelOutcomeControlOf(action), action).toBeNull();
    }
  });

  it("sends amend's date as `dueDate`, the name Control renames it to", () => {
    const got = doppelOutcomeAmend(
      doppelOutcomeTerms(outcome()),
      { version: "0.3.0", dueDate: "2026-12-21", blockers: "" },
      NOW,
    );
    expect(got).toEqual({ control: { action: "amend", dueDate: "2026-12-21" } });
    expect(JSON.parse(JSON.stringify("control" in got ? got.control : null))).toEqual({
      action: "amend",
      dueDate: "2026-12-21",
    });
  });
});

describe("doppelOutcomeAmend", () => {
  const initial = doppelOutcomeTerms(outcome());

  it("reads the terms in force from the record", () => {
    expect(initial).toEqual({ version: "0.3.0", dueDate: "2026-12-18", blockers: [] });
  });

  it("keeps the original terms across wording and time zone changes", () => {
    const changed = outcome({ title: "Release", dueMs: MONDAY_END, blockers: ["Owner review"] });
    expect(doppelOutcomeTerms(changed)).toEqual({ ...initial, blockers: ["Owner review"] });
  });

  it("holds only what changed", () => {
    const form = { version: "v0.3.1", dueDate: "2026-12-18", blockers: "" };
    expect(doppelOutcomeAmend(initial, form, NOW)).toEqual({
      control: { action: "amend", version: "0.3.1" },
    });
    expect(
      doppelOutcomeAmend(initial, { version: "0.3.0", dueDate: "", blockers: "" }, NOW),
    ).toEqual({ control: { action: "amend", dueDate: "" } });
    expect(
      doppelOutcomeAmend(
        initial,
        { version: "0.3.0", dueDate: "2026-12-18", blockers: " Docs reviewed \n\n" },
        NOW,
      ),
    ).toEqual({ control: { action: "amend", blockers: ["Docs reviewed"] } });
  });

  it("refuses what is no change of terms", () => {
    const form = (over: object) => ({
      version: "0.3.0",
      dueDate: "2026-12-18",
      blockers: "",
      ...over,
    });
    expect(doppelOutcomeAmend(initial, form({}), NOW)).toEqual({ error: "That changes nothing." });
    expect(doppelOutcomeAmend(initial, form({ version: "v0.3" }), NOW)).toEqual({
      error: "Say the version as 0.3.0.",
    });
    expect(doppelOutcomeAmend(initial, form({ dueDate: "Friday" }), NOW)).toEqual({
      error: "Pick a day, or leave it empty for no date.",
    });
    expect(doppelOutcomeAmend(initial, form({ dueDate: "2026-12-16" }), NOW)).toEqual({
      error: "That day has passed.",
    });
    expect(doppelOutcomeAmend(initial, form({ blockers: "a\nb\nc\nd\ne\nf" }), NOW)).toEqual({
      error: "At most five blockers.",
    });
  });
});

describe("where an outcome stands", () => {
  it("names who acts next and keeps unverified closure apart from done", () => {
    const label = (over: Partial<DoppelOutcomeView>) => doppelOutcomeStatus(outcome(over)).label;
    expect(label({})).toBe("Needs you");
    expect(
      label({ state: "active", nextActor: "doppel", decision: undefined, blocker: undefined }),
    ).toBe("Working");
    expect(label({ nextActor: "outside", decision: undefined })).toBe("Waiting on GitHub");
    expect(label({ nextActor: "agent", decision: undefined })).toBe("Waiting on an agent");
    expect(label({ state: "paused", decision: undefined })).toBe("Paused");
    expect(doppelOutcomeStatus(ready()).label).toBe("Ready");
    const ended = (state: DoppelOutcomeView["state"], verified: boolean) =>
      label({ state, closure: { by: "developer", verified, candidate: 42 }, actions: [] });
    expect(ended("closed", false)).toBe("Closed, not verified");
    expect(ended("closed", true)).toBe("Closed, verified");
    expect(ended("done", true)).toBe("Done");
    expect(ended("done", false)).toBe("Merged, not verified");
    expect(ended("cancelled", false)).toBe("Cancelled");
  });

  it("needs the owner for a question, never for ready alone", () => {
    expect(doppelOutcomeNeeds(outcome())).toBe(true);
    expect(doppelOutcomeNeeds(ready())).toBe(false);
    expect(doppelOutcomeNeeds(outcome({ state: "paused" }))).toBe(false);
  });

  it("shows every live outcome and an ended one for a day", () => {
    const old = outcome({
      id: "oaaaaaaaaaa",
      state: "cancelled",
      updatedAtMs: NOW - DOPPEL_OUTCOME_ENDED_SHOWN_MS - 1,
    });
    const recent = outcome({ id: "obbbbbbbbbb", state: "closed", updatedAtMs: NOW - 1000 });
    const live = outcome({ id: "occcccccccc", updatedAtMs: NOW - 10 * 60_000 });
    expect(doppelOutcomesShown([old, recent, live], NOW).map((o) => o.id)).toEqual([
      "occcccccccc",
      "obbbbbbbbbb",
    ]);
  });

  it("offers no control on an ended outcome, and none that ships", () => {
    const ended = outcome({ state: "closed", closure: { by: "developer", verified: false } });
    expect(doppelOutcomeMenu(ended)).toEqual([]);
    expect(doppelOutcomeChoices(ended)).toEqual([]);
    const odd = outcome({
      actions: ["amend", "merge", "merge:42", "tag:v0.3.0", "publish", "deploy", "close"],
      decision: { ...outcome().decision!, choices: ["merge", `prepare:${PREPARE_KEY}`] },
    });
    const labels = [
      ...doppelOutcomeMenu(odd)
        .flat()
        .map((i) => i.label),
      ...doppelOutcomeChoices(odd).map((c) => c.label),
    ];
    expect(labels).toEqual(["Change the terms…", "Close without verifying", "Prepare it"]);
  });
});

// ── The job ─────────────────────────────────────────────────────────────

describe("the outcome job", () => {
  it("reads the outcomes on mount and sends no control", async () => {
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_outcomes" ? [outcome()] : null,
    );
    jobs();
    expect(await screen.findByTestId("doppel-outcome-job")).toBeInTheDocument();
    expect(called("doppel_outcomes")).toEqual([{ projectSlug: "p" }]);
    expect(controls()).toEqual([]);
    // Opening the terms and the menu only shows them.
    await fireEvent.click(screen.getByTestId("doppel-outcome-terms-toggle"));
    await openMenu();
    expect(controls()).toEqual([]);
  });

  it("says where it stands, who acts next, the question and the evidence", async () => {
    __setDoppelOutcomesForTests("p", [outcome()]);
    jobs();
    const job = await screen.findByTestId("doppel-outcome-job");
    expect(within(job).getByTestId("doppel-outcome-title")).toHaveTextContent(
      "raum 0.3.0 ready for release",
    );
    expect(within(job).getByTestId("doppel-outcome-state")).toHaveTextContent("Needs you");
    expect(job).toHaveAttribute("data-state", "needs");
    expect(within(job).getByTestId("doppel-outcome-due")).toHaveTextContent(
      "By Fri 18 Dec, end of day",
    );
    expect(within(job).getByTestId("doppel-outcome-next")).toHaveTextContent(
      "Next: It needs your answer. I look again at 12:20.",
    );
    // The blocker is the question itself: said once.
    expect(within(job).queryByTestId("doppel-outcome-held")).toBeNull();
    expect(within(job).getByTestId("doppel-outcome-decision")).toHaveTextContent(
      "#42 proposes 0.2.2 at abc1234, not 0.3.0",
    );
    expect(within(job).getByTestId("doppel-outcome-pr")).toHaveTextContent(
      "#42release/v0.2.2 into main at abc1234",
    );
    const checks = within(job).getAllByTestId("doppel-outcome-check");
    expect(checks.map((c) => [c.dataset.key, c.dataset.status])).toEqual([
      ["candidate", "satisfied"],
      ["version", "failed"],
      ["changelog", "failed"],
      ["ci", "waiting"],
    ]);
    expect(checks[1]).toHaveTextContent(
      "The version in src-tauri/Cargo.toml: does not hold — src-tauri/Cargo.toml says 0.2.2 at abc1234, not 0.3.0 · next: doppel",
    );
    expect(checks[3]).toHaveTextContent("2 still running at abc1234 · next: GitHub");
    expect(within(job).getByTestId("doppel-outcome-stop")).toHaveTextContent(
      "merging it, tagging and publishing stay with you",
    );
    // An evidence link opens where it came from.
    await fireEvent.click(within(checks[3]!).getByTestId("doppel-outcome-evidence-link"));
    expect(openUrl).toHaveBeenCalledWith("https://github.com/o/raum/actions/runs/7");
  });

  it("unfolds the terms: what the owner said, what is checked, where it stops", async () => {
    __setDoppelOutcomesForTests("p", [outcome()]);
    jobs();
    expect(screen.queryByTestId("doppel-outcome-terms")).toBeNull();
    await fireEvent.click(await screen.findByTestId("doppel-outcome-terms-toggle"));
    const terms = screen.getByTestId("doppel-outcome-terms");
    expect(within(terms).getByTestId("doppel-outcome-said")).toHaveTextContent(
      "“Get raum 0.3.0 ready for release by Friday”",
    );
    expect(within(terms).getByTestId("doppel-outcome-scope")).toHaveTextContent(
      "the release pull request into main, the version in src-tauri/Cargo.toml",
    );
    expect(terms).toHaveTextContent("Fri 18 Dec, end of day");
    expect(terms).toHaveTextContent("I stop at ready");
    expect(within(terms).getByTestId("doppel-outcome-revision")).toHaveTextContent("1");
  });

  it("answers the question with a click, at the revision on screen", async () => {
    __setDoppelOutcomesForTests("p", [outcome()]);
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_outcome_control"
        ? outcome({
            state: "active",
            nextActor: "doppel",
            nextStep: "I prepare the correction next.",
            decision: undefined,
            blocker: undefined,
            actions: outcome().actions.filter((a) => !a.includes(PREPARE_KEY)),
          })
        : null,
    );
    jobs();
    const choices = within(await screen.findByTestId("doppel-outcome-choices"))
      .getAllByRole("button")
      .map((b) => [b.textContent, b.hasAttribute("data-primary")]);
    expect(choices).toEqual([
      ["Prepare it", true],
      ["I'll change them", false],
    ]);
    await fireEvent.click(screen.getByText("Prepare it"));
    await waitFor(() =>
      expect(controls()).toEqual([
        {
          projectSlug: "p",
          id: ID,
          revision: 1,
          control: { action: "allow_prepare", key: PREPARE_KEY },
        },
      ]),
    );
    await waitFor(() =>
      expect(screen.getByTestId("doppel-outcome-state")).toHaveTextContent("Working"),
    );
    expect(screen.queryByTestId("doppel-outcome-choices")).toBeNull();
    expect(screen.getByTestId("doppel-outcome-next")).toHaveTextContent(
      "I prepare the correction next.",
    );
  });

  it("sends one answer at a time", async () => {
    __setDoppelOutcomesForTests("p", [outcome()]);
    let answer!: (v: unknown) => void;
    invoke.mockImplementation((cmd: unknown) =>
      cmd === "doppel_outcome_control"
        ? new Promise((resolve) => (answer = resolve))
        : Promise.resolve(null),
    );
    jobs();
    await fireEvent.click(await screen.findByText("Prepare it"));
    expect(screen.getByText("Prepare it")).toBeDisabled();
    expect(screen.getByText("I'll change them")).toBeDisabled();
    await fireEvent.click(screen.getByText("I'll change them"));
    expect(controls()).toHaveLength(1);
    answer(outcome({ decision: undefined }));
    await waitFor(() => expect(screen.queryByTestId("doppel-outcome-choices")).toBeNull());
  });

  it("says why a control was refused", async () => {
    __setDoppelOutcomesForTests("p", [outcome()]);
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_outcome_control") throw "the terms changed: revision 2 is in force";
      return null;
    });
    const hint = jobs();
    await screen.findByTestId("doppel-outcome-job");
    await openMenu();
    await pick("Pause");
    await waitFor(() =>
      expect(hint).toHaveBeenCalledWith(
        "Could not pause it: the terms changed: revision 2 is in force",
      ),
    );
  });

  it("keeps the ⋯ menu to the owner's controls; the question's answers stay under it", async () => {
    __setDoppelOutcomesForTests("p", [
      outcome({ actions: [...outcome().actions, "merge", "publish", "tag:v0.3.0", "deploy"] }),
    ]);
    jobs();
    await screen.findByTestId("doppel-outcome-job");
    const items = await openMenu();
    expect(items).toEqual([
      "Change the terms…",
      "Pause",
      "Take over the release pull request",
      "Take over the version in src-tauri/Cargo.toml",
      "Take over the newest heading of src-tauri/CHANGELOG.md",
      "Take over the checks",
      "Close without verifying",
      "Cancel this outcome",
    ]);
    expect(items.filter((i) => SHIPPING.test(i))).toEqual([]);
    await pick("Take over the checks");
    await waitFor(() =>
      expect(controls()).toEqual([
        { projectSlug: "p", id: ID, revision: 1, control: { action: "take_over", check: "ci" } },
      ]),
    );
  });

  it("shows a check the owner took over as theirs, with its hand-back", async () => {
    const o = outcome({
      checks: outcome().checks.map((c) =>
        c.key === "ci" ? { ...c, held: true, nextActor: "developer" as const } : c,
      ),
      actions: outcome().actions.map((a) => (a === "take_over:ci" ? "hand_back:ci" : a)),
    });
    __setDoppelOutcomesForTests("p", [o]);
    jobs();
    const ci = (await screen.findAllByTestId("doppel-outcome-check")).at(-1)!;
    expect(within(ci).getByTestId("doppel-outcome-held-check")).toHaveTextContent(
      "yours until you hand it back",
    );
    expect(await openMenu()).toContain("Hand back the checks");
    await pick("Hand back the checks");
    await waitFor(() =>
      expect(controls()).toEqual([
        { projectSlug: "p", id: ID, revision: 1, control: { action: "hand_back", check: "ci" } },
      ]),
    );
  });

  it("pauses and resumes from the menu", async () => {
    __setDoppelOutcomesForTests("p", [
      outcome({
        state: "paused",
        decision: undefined,
        blocker: undefined,
        nextDueMs: undefined,
        actions: outcome().actions.map((a) => (a === "pause" ? "resume" : a)),
      }),
    ]);
    jobs();
    expect(await screen.findByTestId("doppel-outcome-state")).toHaveTextContent("Paused");
    expect(screen.getByTestId("doppel-outcome-next")).toHaveTextContent(
      "Paused: I read nothing and start nothing for it until you resume it.",
    );
    const items = await openMenu();
    expect(items).toContain("Resume");
    expect(items).not.toContain("Pause");
    await pick("Resume");
    await waitFor(() =>
      expect(controls()).toEqual([
        { projectSlug: "p", id: ID, revision: 1, control: { action: "resume" } },
      ]),
    );
  });

  it("reports ready with its proof and leaves the release to the owner", async () => {
    __setDoppelOutcomesForTests("p", [ready()]);
    jobs();
    const job = await screen.findByTestId("doppel-outcome-job");
    expect(within(job).getByTestId("doppel-outcome-state")).toHaveTextContent("Ready");
    expect(job).toHaveAttribute("data-state", "done");
    expect(within(job).getByTestId("doppel-outcome-verified")).toHaveTextContent(
      "Verified at abc1234 on #42; last confirmed at 12:00.",
    );
    expect(within(job).getByTestId("doppel-outcome-decision")).toHaveTextContent(
      "Merging it is yours; I merge no release.",
    );
    expect(within(job).queryByTestId("doppel-outcome-choices")).toBeNull();
    const items = await openMenu();
    expect(items).toContain("Close: it is ready");
    expect(items.filter((i) => SHIPPING.test(i))).toEqual([]);
  });

  it("ends without controls, and an unverified closure says so", async () => {
    __setDoppelOutcomesForTests("p", [
      outcome({
        state: "closed",
        decision: undefined,
        nextActor: "developer",
        nextStep: "Nothing: it has ended.",
        nextDueMs: undefined,
        closure: { by: "developer", verified: false, candidate: 42, head: "abc1234def" },
        actions: [],
      }),
    ]);
    jobs();
    const job = await screen.findByTestId("doppel-outcome-job");
    expect(within(job).getByTestId("doppel-outcome-state")).toHaveTextContent(
      "Closed, not verified",
    );
    expect(within(job).getByTestId("doppel-outcome-closure")).toHaveTextContent(
      "You closed it without verification: it was not proven ready.",
    );
    expect(within(job).queryByTestId("doppel-outcome-menu")).toBeNull();
    expect(within(job).queryByTestId("doppel-outcome-choices")).toBeNull();
    expect(within(job).queryByTestId("doppel-outcome-next")).toBeNull();
    expect(within(job).queryByTestId("doppel-outcome-stop")).toBeNull();
  });

  it("says when the date has passed, as the owner said it", async () => {
    __setDoppelOutcomesForTests("p", [outcome({ overdue: true })]);
    jobs();
    expect(await screen.findByTestId("doppel-outcome-overdue")).toHaveTextContent(
      "the date has passed; it stays as you said it",
    );
  });
});

describe("changed terms", () => {
  /** The owner moved the release to 0.3.1 by Monday: revision 2, read again. */
  const amended = (over: Partial<DoppelOutcomeView> = {}) =>
    outcome({
      revision: 2,
      state: "active",
      title: "raum 0.3.1 ready for release",
      version: "0.3.1",
      dueDate: "2026-12-21",
      dueMs: MONDAY_END,
      dueLabel: "Mon 21 Dec",
      nextActor: "doppel",
      nextStep: "I read it again.",
      nextDueMs: NOW,
      decision: undefined,
      blocker: undefined,
      checks: outcome().checks.map((c) => ({ ...c, status: "unknown" as const, text: "" })),
      actions: outcome().actions.filter((a) => !a.includes(PREPARE_KEY)),
      updatedAtMs: NOW,
      ...over,
    });

  it("says what changed and withdraws the question asked under the old terms", async () => {
    __setDoppelOutcomesForTests("p", [outcome()]);
    jobs();
    expect(await screen.findByTestId("doppel-outcome-choices")).toBeInTheDocument();
    expect(screen.queryByTestId("doppel-outcome-terms-changed")).toBeNull();

    __setDoppelOutcomesForTests("p", [amended()]);
    await waitFor(() =>
      expect(screen.getByTestId("doppel-outcome-terms-changed")).toHaveTextContent(
        "Terms changed: the version from 0.3.0 to 0.3.1 and the date from Fri 18 Dec to Mon 21 Dec. Only evidence read under these terms counts toward ready.",
      ),
    );
    expect(screen.queryByTestId("doppel-outcome-choices")).toBeNull();
    expect(screen.queryByTestId("doppel-outcome-decision")).toBeNull();
    expect(screen.getByTestId("doppel-outcome-job")).toHaveAttribute("data-revision", "2");
  });

  it("names the revision of terms changed before the chat opened", async () => {
    __setDoppelOutcomesForTests("p", [amended({ revision: 3 })]);
    jobs();
    expect(await screen.findByTestId("doppel-outcome-terms-changed")).toHaveTextContent(
      "Terms changed (revision 3). Only evidence read under these terms counts toward ready.",
    );
  });

  it("saves new terms at the revision the form was opened at", async () => {
    __setDoppelOutcomesForTests("p", [outcome()]);
    const saved = amended({ dueDate: "2026-12-18", dueMs: FRIDAY_END, dueLabel: "Fri 18 Dec" });
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_outcome_control" ? saved : null,
    );
    jobs();
    await screen.findByTestId("doppel-outcome-job");
    await openMenu();
    await pick("Change the terms…");
    const form = await screen.findByTestId("doppel-outcome-amend");
    const version = await within(form).findByRole("textbox", { name: "Version" });
    expect(version).toHaveValue("0.3.0");
    expect(within(form).getByRole("textbox", { name: /Ready by/ })).toHaveValue("2026-12-18");
    await fireEvent.input(version, { target: { value: "v0.3.1" } });
    await fireEvent.click(within(form).getByTestId("doppel-outcome-amend-save"));
    await waitFor(() =>
      expect(controls()).toEqual([
        { projectSlug: "p", id: ID, revision: 1, control: { action: "amend", version: "0.3.1" } },
      ]),
    );
    await waitFor(() => expect(screen.queryByTestId("doppel-outcome-amend")).toBeNull());
  });

  it("sends nothing when the terms did not change", async () => {
    __setDoppelOutcomesForTests("p", [outcome()]);
    jobs();
    await screen.findByTestId("doppel-outcome-job");
    await openMenu();
    await pick("Change the terms…");
    await fireEvent.click(await screen.findByTestId("doppel-outcome-amend-save"));
    expect(screen.getByTestId("doppel-outcome-amend-error")).toHaveTextContent(
      "That changes nothing.",
    );
    expect(controls()).toEqual([]);
  });

  it("will not save a form opened under terms that changed since", async () => {
    __setDoppelOutcomesForTests("p", [outcome()]);
    jobs();
    await screen.findByTestId("doppel-outcome-job");
    await openMenu();
    await pick("Change the terms…");
    const form = await screen.findByTestId("doppel-outcome-amend");
    await fireEvent.input(await within(form).findByRole("textbox", { name: "Version" }), {
      target: { value: "0.4.0" },
    });

    // Meanwhile the owner's own message changed them elsewhere.
    __setDoppelOutcomesForTests("p", [amended()]);
    await waitFor(() =>
      expect(screen.getByTestId("doppel-outcome-amend-stale")).toHaveTextContent(
        "The terms changed while this was open (revision 2 now)",
      ),
    );
    expect(screen.getByTestId("doppel-outcome-amend-save")).toBeDisabled();
    await fireEvent.submit(screen.getByTestId("doppel-outcome-amend"));
    expect(controls()).toEqual([]);

    // Starting again starts from the terms in force.
    await fireEvent.click(screen.getByText("Start again from them"));
    const fresh = await screen.findByTestId("doppel-outcome-amend");
    expect(await within(fresh).findByRole("textbox", { name: "Version" })).toHaveValue("0.3.1");
    expect(within(fresh).getByRole("textbox", { name: /Ready by/ })).toHaveValue("2026-12-21");
    expect(screen.queryByTestId("doppel-outcome-amend-stale")).toBeNull();
    expect(screen.getByTestId("doppel-outcome-amend-save")).not.toBeDisabled();
  });
});

describe("in the chat", () => {
  afterEach(() => {
    cleanup();
    __resetDoppelForTests();
  });

  it("shows each outcome as one job in the conversation, read on mount", async () => {
    markDoppelIntroRead();
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_outcomes" ? [outcome({ updatedAtMs: Date.now() })] : null,
    );
    render(() => <DoppelChat view={doppelViewFixture()} project={PROJECT} />);
    const row = await screen.findByTestId("doppel-outcome-row");
    expect(row.closest("ol")).toHaveAttribute("aria-label", "Conversation");
    expect(row).toHaveAttribute("data-kind", "outcome");
    expect(screen.getAllByTestId("doppel-outcome-job")).toHaveLength(1);
    expect(called("doppel_outcomes")).toContainEqual({ projectSlug: "p" });
    expect(controls()).toEqual([]);
  });

  it("names the project once more than one project's work is shown", async () => {
    const hint = vi.fn();
    render(() => (
      <DoppelOutcomeJob view={outcome()} project={PROJECT} named now={NOW} onHint={hint} />
    ));
    expect(screen.getByTestId("doppel-outcome-project")).toHaveTextContent("raum");
    expect(controls()).toEqual([]);
    expect(called("doppel_outcomes")).toEqual([]);
  });
});
