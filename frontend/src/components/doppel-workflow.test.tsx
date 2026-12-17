/**
 * Recurring work doppel learned from the owner, where it already speaks:
 * its question in the chat has Yes and No under it and nothing else does;
 * stop, ask again, undo and forget sit in the ⋯ menu of that question and of
 * each failure's job; the failures it rests on can be inspected; a failure's
 * job says what the accepted responsibility did there; and the project's
 * settings list it all with how detailed the replies are and why. Every
 * click sends exactly the owner's answer, and the chat's own receipt is the
 * only thing that tells it.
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

import { DoppelChat } from "./doppel-chat";
import { DoppelProjectKnowledge } from "./settings-modal/doppel-project";
import {
  type DoppelDuty,
  type DoppelMessage,
  type DoppelView,
  __resetDoppelForTests,
  __setDoppelViewForTests,
  markDoppelIntroRead,
} from "../lib/doppel";
import { doppelItem as item, doppelViewFixture as view } from "../lib/doppel.testkit";
import {
  type DoppelReplyView,
  type DoppelResponsibility,
  type DoppelWorkflowView,
  __resetDoppelWorkflowForTests,
} from "../lib/doppelWorkflow";
import type { ProjectListItem } from "../stores/projectStore";

const PROJECT: ProjectListItem = {
  slug: "p",
  name: "Project",
  color: "#888",
  sigil: "α",
  rootPath: "/repo",
  inRepoSettings: false,
  hasRaumToml: false,
  hidden: false,
};

/** 3 Dec of this year, so it reads "3 Dec". */
const DEC_3 = new Date(new Date().getFullYear(), 11, 3, 9).getTime();
const QUESTION =
  "In Project, you asked me to investigate failures of `ci` on `main` 3 times. Should I investigate its next failures on `main` on my own?";

const reply = (over: Partial<DoppelReplyView> = {}): DoppelReplyView => ({
  detail: null,
  source: null,
  project: null,
  learned: null,
  learnedKind: null,
  evidence: [],
  shared: null,
  suggestShare: null,
  ...over,
});

const example = (n: number) => ({
  incidentId: `c${n}`,
  failedAtMs: DEC_3,
  runId: 100 + n,
  url: `https://github.com/acme/shop/actions/runs/${100 + n}`,
  commit: `abc123${n}`,
  verdict: n === 2 ? "unfounded" : "fix",
  disposition: "offered" as const,
  request:
    n === 3
      ? { id: "S4", atMs: DEC_3, kind: "message" as const, text: "look into the ci failure" }
      : { id: `E${n}`, atMs: DEC_3, kind: "click" as const, text: "CI fails on main" },
  itemId: `card${n}`,
});

const responsibility = (over: Partial<DoppelResponsibility> = {}): DoppelResponsibility => ({
  id: "r1",
  workflow: "ci",
  branch: "main",
  repo: "acme/shop",
  status: "offered",
  revision: 2,
  question: QUESTION,
  messageSeq: 7,
  actions: ["adopt", "decline", "forget"],
  activeSinceMs: null,
  examples: [example(1), example(2), example(3)],
  history: [],
  runs: [],
  ...over,
});

const ACTIVE: Partial<DoppelResponsibility> = {
  status: "active",
  revision: 3,
  activeSinceMs: DEC_3,
  actions: ["stop", "undo", "forget"],
};

const message = (over: Partial<DoppelMessage> & Pick<DoppelMessage, "seq">): DoppelMessage => ({
  atMs: Date.now() - 60_000,
  role: "doppel",
  text: `message ${over.seq}`,
  ...over,
});

const duty = (over: Partial<DoppelDuty> = {}): DoppelDuty => ({
  id: "c9",
  kind: "condition",
  state: "open",
  nextActor: "outside",
  title: "CI fails on main: ci",
  result: null,
  dueMs: null,
  retryAtMs: null,
  itemId: null,
  createdAtMs: 1,
  updatedAtMs: 1,
  closedAtMs: null,
  link: null,
  checkedAtMs: 1,
  actions: [],
  standing: true,
  coveredBy: null,
  ...over,
});

const called = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);

/** The backend: this project's workflow view, and what an answer returns. */
function backend(
  workflow: DoppelWorkflowView,
  answered: (args: { action: string }) => unknown = () => responsibility(ACTIVE),
) {
  invoke.mockImplementation(async (cmd: unknown, args: unknown) => {
    if (cmd === "doppel_workflow_view") return workflow;
    if (cmd === "doppel_workflow_answer") return answered(args as { action: string });
    if (cmd === "doppel_reply_detail") return workflow.reply;
    return null;
  });
}

const chat = (v: DoppelView) => render(() => <DoppelChat view={v} project={PROJECT} />);

/** The question's row, once the workflow view is read. */
async function questionRow(): Promise<HTMLElement> {
  const text = await screen.findByText(/Should I investigate its next failures/);
  return text.closest("li")!;
}

async function choose(trigger: HTMLElement, choice: string): Promise<void> {
  await fireEvent.keyDown(trigger, { key: "Enter" });
  await fireEvent.keyDown(await screen.findByText(choice), { key: "Enter" });
}

beforeEach(() => markDoppelIntroRead());

afterEach(() => {
  cleanup();
  __resetDoppelForTests();
  __resetDoppelWorkflowForTests();
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
  openUrl.mockClear();
});

describe("the question in the chat", () => {
  const asked = () => view({ thread: [message({ seq: 7, text: QUESTION })] });

  it("has Yes and No under it, waits pinned, and sends only the owner's click", async () => {
    backend({ responsibilities: [responsibility()], reply: reply() });
    chat(asked());
    const row = await questionRow();
    const buttons = await within(row).findAllByRole("button", { name: /investigating failures/ });
    expect(buttons.map((b) => b.textContent)).toEqual(["Yes, on your own", "No"]);
    expect(buttons[0]!.hasAttribute("data-primary")).toBe(true);
    expect(buttons[0]!.getAttribute("aria-label")).toBe(
      "Yes, on your own: investigating failures of ci on main",
    );
    expect(screen.getByTestId("doppel-pinned").textContent).toContain(
      "Investigate failures of ci on main on my own?",
    );
    // Reading it starts nothing and answers nothing.
    expect(called("doppel_workflow_answer")).toEqual([]);

    await fireEvent.click(buttons[0]!);
    expect(called("doppel_workflow_answer")).toEqual([
      { projectSlug: "p", id: "r1", action: "adopt", revision: 2 },
    ]);
    await waitFor(() => expect(within(row).queryByTestId("doppel-choices")).toBeNull());
    expect(within(row).getByTestId("doppel-outcome").textContent).toBe(
      "You said yes: its new failures are investigated on their own, up to the decision.",
    );
    expect(screen.queryByTestId("doppel-pinned")).toBeNull();
    // The backend's receipt in the chat says it; nothing here says it again.
    expect(screen.queryByTestId("doppel-hint")).toBeNull();
  });

  it("No records the refusal at the revision shown", async () => {
    backend({ responsibilities: [responsibility()], reply: reply() }, () =>
      responsibility({ status: "declined", revision: 3, actions: ["reopen", "undo", "forget"] }),
    );
    chat(asked());
    const row = await questionRow();
    await fireEvent.click(await within(row).findByRole("button", { name: /^No:/ }));
    expect(called("doppel_workflow_answer")).toEqual([
      { projectSlug: "p", id: "r1", action: "decline", revision: 2 },
    ]);
    await waitFor(() =>
      expect(within(row).getByTestId("doppel-outcome").textContent).toBe("You said no."),
    );
  });

  it("says why an answer was refused, and keeps the question", async () => {
    backend({ responsibilities: [responsibility()], reply: reply() }, () => {
      throw "That question changed; answer it again.";
    });
    chat(asked());
    const row = await questionRow();
    await fireEvent.click(await within(row).findByRole("button", { name: /^Yes, on your own:/ }));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain(
        "Could not take it over: That question changed; answer it again.",
      ),
    );
    expect(within(row).getByTestId("doppel-choices")).toBeTruthy();
  });

  it("shows the failures behind it from its menu, each with what the owner did", async () => {
    backend({ responsibilities: [responsibility()], reply: reply() });
    chat(asked());
    const row = await questionRow();
    await within(row).findByTestId("doppel-choices");
    await choose(within(row).getByTestId("doppel-message-menu"), "Show the failures behind it");
    const shown = within(row).getAllByTestId("doppel-workflow-example");
    expect(shown.map((li) => li.textContent)).toEqual([
      "3 Dec · run 101 · commit abc1231 · worth fixing · you clicked Investigate",
      "3 Dec · run 102 · commit abc1232 · not a real problem · you clicked Investigate",
      "3 Dec · run 103 · commit abc1233 · worth fixing · you wrote “look into the ci failure”",
    ]);
    await fireEvent.click(within(shown[0]!).getByText("run 101"));
    expect(openUrl).toHaveBeenCalledWith("https://github.com/acme/shop/actions/runs/101");
    // Forgetting is in the menu; Yes and No never are.
    await choose(within(row).getByTestId("doppel-message-menu"), "Forget this pattern");
    expect(called("doppel_workflow_answer")).toEqual([
      { projectSlug: "p", id: "r1", action: "forget", revision: 2 },
    ]);
    expect(screen.queryByRole("menuitem", { name: "Yes, on your own" })).toBeNull();
  });

  it("once accepted, offers stop and undo in its menu and no buttons", async () => {
    backend({ responsibilities: [responsibility(ACTIVE)], reply: reply() }, () =>
      responsibility({ ...ACTIVE, revision: 4 }),
    );
    chat(asked());
    const row = await questionRow();
    await waitFor(() =>
      expect(within(row).getByTestId("doppel-outcome").textContent).toContain("You said yes"),
    );
    expect(within(row).queryByTestId("doppel-choices")).toBeNull();
    const menu = within(row).getByTestId("doppel-message-menu");
    await fireEvent.keyDown(menu, { key: "Enter" });
    const items = await screen.findAllByTestId("doppel-workflow-action");
    expect(items.map((i) => i.textContent)).toEqual([
      "Stop investigating these on your own",
      "Undo my last answer",
      "Forget this pattern",
    ]);
    await fireEvent.keyDown(screen.getByText("Undo my last answer"), { key: "Enter" });
    expect(called("doppel_workflow_answer")).toEqual([
      { projectSlug: "p", id: "r1", action: "undo", revision: 3 },
    ]);
  });

  it("leaves every other message alone", async () => {
    backend({ responsibilities: [responsibility()], reply: reply() });
    chat(view({ thread: [message({ seq: 6, text: "Something else" })] }));
    await waitFor(() => expect(called("doppel_workflow_view")).toEqual([{ projectSlug: "p" }]));
    expect(screen.queryByTestId("doppel-choices")).toBeNull();
    expect(screen.queryByTestId("doppel-pinned")).toBeNull();
  });
});

describe("a failure's job", () => {
  it("says what the accepted responsibility did, with its actions in the job's menu", async () => {
    backend({
      responsibilities: [
        responsibility({
          ...ACTIVE,
          runs: [
            {
              incidentId: "c9",
              state: "finished",
              itemId: null,
              decisionId: "d1",
              note: null,
              atMs: Date.now(),
            },
          ],
        }),
      ],
      reply: reply(),
    });
    chat(
      view({
        duties: [duty()],
        thread: [message({ seq: 9, dutyId: "c9", text: "`ci` fails on `main`." })],
      }),
    );
    const note = await screen.findByTestId("doppel-workflow-run");
    expect(note.dataset.state).toBe("finished");
    expect(note.textContent).toBe(
      "Investigated on its own, as you accepted for failures of ci on main. Nothing is fixed from it, and the failure stays open until CI passes.",
    );
    const job = note.closest("[data-testid=doppel-job]") as HTMLElement;
    await choose(
      within(job).getByTestId("doppel-message-menu"),
      "Stop investigating these on your own",
    );
    expect(called("doppel_workflow_answer")).toEqual([
      { projectSlug: "p", id: "r1", action: "stop", revision: 3 },
    ]);
  });

  it("on a card, says the investigation was left with the owner", async () => {
    backend({
      responsibilities: [
        responsibility({
          ...ACTIVE,
          runs: [
            {
              incidentId: "c9",
              state: "handed_off",
              itemId: "card9",
              decisionId: null,
              note: null,
              atMs: Date.now(),
            },
          ],
        }),
      ],
      reply: reply(),
    });
    chat(view({ items: [item({ id: "card9", title: "CI fails on main: ci" })] }));
    const note = await screen.findByTestId("doppel-workflow-run");
    expect(note.textContent).toBe(
      "Investigations wait for your click here, so this one is yours to start.",
    );
    expect(note.closest("[data-testid=doppel-item]")).toBeTruthy();
  });

  it("is untouched where no responsibility acted", async () => {
    backend({ responsibilities: [responsibility(ACTIVE)], reply: reply() });
    chat(view({ items: [item({ id: "card9" })] }));
    await waitFor(() => expect(called("doppel_workflow_view")).toHaveLength(1));
    expect(screen.queryByTestId("doppel-workflow-run")).toBeNull();
  });
});

describe("the project's settings", () => {
  const settings = (workflow: DoppelWorkflowView) => {
    backend(workflow);
    __setDoppelViewForTests(view());
    return render(() => <DoppelProjectKnowledge slug="p" />);
  };

  it("lists the work it asked to take over under what it learned, without Yes or No", async () => {
    settings({
      responsibilities: [
        responsibility({
          ...ACTIVE,
          runs: [
            {
              incidentId: "c9",
              state: "followed",
              itemId: null,
              decisionId: null,
              note: "a session is working on this failure",
              atMs: DEC_3,
            },
          ],
        }),
      ],
      reply: reply(),
    });
    const row = await screen.findByTestId("doppel-responsibility");
    expect(row.closest("[data-testid=doppel-lessons]")).toBeTruthy();
    expect(row.dataset.status).toBe("active");
    expect(within(row).getByTestId("doppel-responsibility-state").textContent).toBe(
      "acme/shop · investigates new failures on its own since 3 Dec",
    );
    // No section of its own: what it learned is one panel.
    const section = screen.getByTestId("doppel-project-section");
    expect([...section.querySelectorAll("h3")].map((h) => h.textContent)).toEqual([
      "What it knows about this project",
      "What it has learned about you",
    ]);
    expect(within(row).queryByRole("button", { name: /^Yes, on your own/ })).toBeNull();
    expect(within(row).queryByRole("button", { name: /^No:/ })).toBeNull();

    await fireEvent.click(within(row).getByRole("button", { expanded: false }));
    expect(within(row).getAllByTestId("doppel-workflow-example")).toHaveLength(3);
    expect(within(row).getByTestId("doppel-responsibility-run").textContent).toBe(
      "3 Dec · not investigated again: a session is working on this failure",
    );
    await fireEvent.click(
      within(row).getByLabelText("Stop investigating these on your own: failures of ci on main"),
    );
    expect(called("doppel_workflow_answer")).toEqual([
      { projectSlug: "p", id: "r1", action: "stop", revision: 3 },
    ]);
  });

  it("says how doppel replies here and why, and only the owner's click changes it", async () => {
    settings({
      responsibilities: [],
      reply: reply({
        detail: "concise",
        source: "habit",
        learned: "concise",
        learnedKind: "habit",
        evidence: [
          { id: "P1", atMs: DEC_3, kind: "prompt", harness: "claude-code", text: "keep it short" },
          { id: "S2", atMs: DEC_3, kind: "message", text: "shorter replies please" },
        ],
        suggestShare: "concise",
      }),
    });
    const detail = await screen.findByTestId("doppel-reply-detail");
    expect(within(detail).getByTestId("doppel-reply-line").textContent).toBe(
      "Concise replies: learned from what you said here.",
    );
    const evidence = within(detail).getAllByTestId("doppel-reply-evidence");
    expect(evidence.map((li) => li.textContent)).toEqual([
      "3 Dec · you told Claude “keep it short”",
      "3 Dec · you wrote “shorter replies please”",
    ]);
    const here = within(within(detail).getByRole("group", { name: "Replies in this project" }));
    expect(here.getByRole("button", { name: "as learned" }).getAttribute("aria-pressed")).toBe(
      "true",
    );
    // The one in force is not written again.
    await fireEvent.click(here.getByRole("button", { name: "as learned" }));
    expect(called("doppel_reply_detail")).toEqual([]);

    await fireEvent.click(here.getByRole("button", { name: "detailed" }));
    await fireEvent.click(
      within(detail).getByLabelText("Forget what it learned about replies here"),
    );
    // Only the choice goes to every project, and it says so.
    expect(within(detail).getByTestId("doppel-reply-share").textContent).toContain(
      "Only that choice goes there: nothing you said here and nothing about this project.",
    );
    await fireEvent.click(within(detail).getByRole("button", { name: "Use everywhere" }));
    expect(called("doppel_reply_detail")).toEqual([
      { projectSlug: "p", change: { action: "project", detail: "detailed" } },
      { projectSlug: "p", change: { action: "forget" } },
      { projectSlug: "p", change: { action: "share", detail: "concise" } },
    ]);
    expect(called("doppel_workflow_answer")).toEqual([]);
  });

  it("shows the choice for every project, which the owner can take back", async () => {
    settings({
      responsibilities: [],
      reply: reply({ detail: "concise", source: "shared", shared: "concise" }),
    });
    const shared = await screen.findByTestId("doppel-reply-shared");
    expect(screen.getByTestId("doppel-reply-line").textContent).toBe(
      "Concise replies: your choice for every project.",
    );
    expect(screen.queryByTestId("doppel-reply-evidence")).toBeNull();
    expect(screen.queryByTestId("doppel-reply-share")).toBeNull();
    await fireEvent.click(within(shared).getByLabelText("Stop using it in every project"));
    expect(called("doppel_reply_detail")).toEqual([
      { projectSlug: "p", change: { action: "unshare" } },
    ]);
  });

  it("says when a change could not be saved", async () => {
    settings({ responsibilities: [], reply: reply() });
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_reply_detail") throw "the store is locked";
      if (cmd === "doppel_workflow_view") return { responsibilities: [], reply: reply() };
      return null;
    });
    const detail = await screen.findByTestId("doppel-reply-detail");
    await fireEvent.click(within(detail).getByRole("button", { name: "concise" }));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toBe(
        "Could not change it: the store is locked",
      ),
    );
  });

  it("shows nothing of it until the backend answered", async () => {
    __setDoppelViewForTests(view());
    render(() => <DoppelProjectKnowledge slug="p" />);
    await waitFor(() => expect(called("doppel_workflow_view")).toEqual([{ projectSlug: "p" }]));
    expect(screen.queryByTestId("doppel-workflow-learned")).toBeNull();
  });
});
