import { createRoot } from "solid-js";
/**
 * What doppel learned from the owner's own work, as the frontend reads and
 * answers it: one view per project, read again on every change about it,
 * only the owner's click changes anything (at the revision they saw), and
 * the words the chat and the settings use for it.
 */
import { afterEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn(async (..._args: unknown[]): Promise<unknown> => null);
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
let changed: ((ev: { payload: { projectSlug: string } }) => void) | undefined;
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (_event: string, on: typeof changed) => {
    changed = on;
    return () => {};
  }),
}));

import {
  type DoppelReplyView,
  type DoppelResponsibility,
  type DoppelWorkflowRun,
  type DoppelWorkflowView,
  __resetDoppelWorkflowForTests,
  __setDoppelWorkflowForTests,
  answerDoppelResponsibility,
  changeDoppelReplyDetail,
  doppelCitedLine,
  doppelReplyLine,
  doppelReplyShareable,
  doppelResponsibilityAnswer,
  doppelResponsibilityAsked,
  doppelResponsibilityAsks,
  doppelResponsibilityMenu,
  doppelResponsibilityOfJob,
  doppelResponsibilityPin,
  doppelResponsibilityState,
  doppelWorkflow,
  doppelWorkflowExamples,
  doppelWorkflowPending,
  doppelWorkflowRunLine,
  doppelWorkflowRunState,
  doppelWorkflowWhat,
  refreshDoppelWorkflow,
  watchDoppelWorkflow,
} from "./doppelWorkflow";

const NOW = new Date(2026, 11, 17, 12).getTime();
const DAY = 86_400_000;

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

const responsibility = (over: Partial<DoppelResponsibility> = {}): DoppelResponsibility => ({
  id: "r1",
  workflow: "ci",
  branch: "main",
  repo: "acme/shop",
  status: "offered",
  revision: 2,
  question: "Should I investigate its next failures on `main` on my own?",
  messageSeq: 7,
  actions: ["adopt", "decline", "forget"],
  activeSinceMs: null,
  examples: [],
  history: [],
  runs: [],
  ...over,
});

const run = (over: Partial<DoppelWorkflowRun> = {}): DoppelWorkflowRun => ({
  incidentId: "c1",
  state: "finished",
  itemId: "card1",
  decisionId: "d1",
  note: null,
  atMs: NOW,
  ...over,
});

const workflow = (...responsibilities: DoppelResponsibility[]): DoppelWorkflowView => ({
  responsibilities,
  reply: reply(),
});

const called = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);

afterEach(() => {
  __resetDoppelWorkflowForTests();
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
});

describe("reading what doppel learned", () => {
  it("reads a project once when shown, and again on each change about it", async () => {
    invoke.mockImplementation(async () => workflow(responsibility()));
    watchDoppelWorkflow("p");
    watchDoppelWorkflow("p");
    await vi.waitFor(() => expect(doppelWorkflow("p")?.responsibilities).toHaveLength(1));
    expect(called("doppel_workflow_view")).toEqual([{ projectSlug: "p" }]);

    changed?.({ payload: { projectSlug: "p" } });
    // A project nothing shows is not read.
    changed?.({ payload: { projectSlug: "q" } });
    await vi.waitFor(() => expect(called("doppel_workflow_view")).toHaveLength(2));
    expect(called("doppel_workflow_view")[1]).toEqual({ projectSlug: "p" });
  });

  it("stops refreshing only when the last consumer leaves", async () => {
    const mount = () =>
      createRoot((dispose) => {
        watchDoppelWorkflow("p");
        return dispose;
      });
    const first = mount();
    const last = mount();
    first();
    changed?.({ payload: { projectSlug: "p" } });
    last();
    changed?.({ payload: { projectSlug: "p" } });
    changed?.({ payload: { projectSlug: "" } });
    await Promise.resolve();
    expect(called("doppel_workflow_view")).toHaveLength(2);
  });

  it("drops a read older than one already shown", async () => {
    const answers: ((v: DoppelWorkflowView) => void)[] = [];
    invoke.mockImplementation(
      () => new Promise((resolve) => answers.push(resolve as (v: DoppelWorkflowView) => void)),
    );
    const first = refreshDoppelWorkflow("p");
    const second = refreshDoppelWorkflow("p");
    answers[1]!(workflow(responsibility({ status: "active" })));
    await second;
    answers[0]!(workflow(responsibility({ status: "offered" })));
    await first;
    expect(doppelWorkflow("p")?.responsibilities[0]!.status).toBe("active");
  });

  it("stays empty when the backend cannot answer", async () => {
    invoke.mockImplementation(async () => {
      throw "not registered";
    });
    await refreshDoppelWorkflow("p");
    expect(doppelWorkflow("p")).toBeUndefined();
  });
});

describe("the owner's answer", () => {
  it("names the revision the owner saw and shows what came back", async () => {
    __setDoppelWorkflowForTests("p", workflow(responsibility()));
    invoke.mockImplementation(async () =>
      responsibility({ status: "active", revision: 3, actions: ["stop", "undo", "forget"] }),
    );
    const got = await answerDoppelResponsibility("p", responsibility(), "adopt");
    expect(called("doppel_workflow_answer")).toEqual([
      { projectSlug: "p", id: "r1", action: "adopt", revision: 2 },
    ]);
    expect(got.status).toBe("active");
    expect(doppelWorkflow("p")?.responsibilities[0]!.status).toBe("active");
  });

  it("takes one answer at a time, and none after a refusal changes anything", async () => {
    __setDoppelWorkflowForTests("p", workflow(responsibility()));
    let settle: (v: unknown) => void = () => {};
    invoke.mockImplementation(() => new Promise((resolve) => (settle = resolve)));
    const first = answerDoppelResponsibility("p", responsibility(), "adopt");
    expect(doppelWorkflowPending("r1")).toBe(true);
    await expect(answerDoppelResponsibility("p", responsibility(), "decline")).rejects.toThrow(
      "your last answer is still on its way",
    );
    settle(responsibility({ status: "active" }));
    await first;
    expect(doppelWorkflowPending("r1")).toBe(false);
    expect(called("doppel_workflow_answer")).toHaveLength(1);

    invoke.mockImplementation(async () => {
      throw "That question is gone.";
    });
    await expect(answerDoppelResponsibility("p", responsibility(), "stop")).rejects.toBe(
      "That question is gone.",
    );
    expect(doppelWorkflow("p")?.responsibilities[0]!.status).toBe("active");
    expect(doppelWorkflowPending("r1")).toBe(false);
  });

  it("changes reply detail, and reads every other project again after sharing", async () => {
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_reply_detail" ? reply({ shared: "concise" }) : workflow(),
    );
    watchDoppelWorkflow("p");
    watchDoppelWorkflow("q");
    await vi.waitFor(() => expect(doppelWorkflow("q")).toBeDefined());
    invoke.mockClear();
    await changeDoppelReplyDetail("p", { action: "project", detail: "detailed" });
    expect(called("doppel_reply_detail")).toEqual([
      { projectSlug: "p", change: { action: "project", detail: "detailed" } },
    ]);
    // A project's own choice changes no other project.
    expect(called("doppel_workflow_view")).toEqual([]);
    await changeDoppelReplyDetail("p", { action: "share", detail: "concise" });
    expect(doppelWorkflow("p")?.reply.shared).toBe("concise");
    expect(called("doppel_workflow_view")).toEqual([{ projectSlug: "q" }]);
  });
});

describe("what it says", () => {
  it("finds the question by its message, and asks only while unanswered", () => {
    const view = workflow(responsibility(), responsibility({ id: "r2", messageSeq: 9 }));
    expect(doppelResponsibilityAsked(view, 9)?.id).toBe("r2");
    expect(doppelResponsibilityAsked(view, 8)).toBeUndefined();
    expect(doppelResponsibilityAsks(responsibility())).toBe(true);
    expect(doppelResponsibilityAsks(responsibility({ actions: ["stop", "forget"] }))).toBe(false);
    // Yes and No are the question's buttons, never in a menu.
    expect(doppelResponsibilityMenu(responsibility())).toEqual(["forget"]);
    expect(doppelResponsibilityPin(responsibility({ workflow: "`ci`" }))).toBe(
      "Investigate failures of ci on main on my own?",
    );
    expect(doppelWorkflowWhat(responsibility())).toBe("failures of `ci` on `main`");
  });

  it("ties a job to the newest run on its card or its failure", () => {
    const view = workflow(
      responsibility({
        runs: [
          run({ incidentId: "c1", itemId: null, state: "handed_off", atMs: NOW - DAY }),
          run({ incidentId: "c2", itemId: "card2", state: "finished", atMs: NOW }),
        ],
      }),
    );
    const of = (job: { id: string; item?: { id: string } }) => doppelResponsibilityOfJob(view, job);
    expect(of({ id: "d:c1" })?.run.state).toBe("handed_off");
    expect(of({ id: "i:x", item: { id: "card2" } })?.run.incidentId).toBe("c2");
    expect(of({ id: "i:card9", item: { id: "card9" } })).toBeUndefined();
    expect(doppelResponsibilityOfJob(undefined, { id: "d:c1" })).toBeUndefined();
  });

  it("says what a run did on the job, and never that it fixed anything", () => {
    const r = responsibility();
    expect(doppelWorkflowRunLine(r, run())).toBe(
      "Investigated on its own, as you accepted for failures of `ci` on `main`. Nothing is fixed from it, and the failure stays open until CI passes.",
    );
    expect(doppelWorkflowRunLine(r, run({ state: "handed_off" }))).toBe(
      "Investigations wait for your click here, so this one is yours to start.",
    );
    expect(doppelWorkflowRunLine(r, run({ state: "withheld" }))).toBe(
      "Not investigated: investigations are switched off here.",
    );
    expect(
      doppelWorkflowRunLine(
        r,
        run({ state: "followed", note: "a session is working on this failure" }),
      ),
    ).toBe("Not investigated again: a session is working on this failure.");
    expect(doppelWorkflowRunState(run({ state: "skipped", note: "it could not start." }))).toBe(
      "not investigated: it could not start",
    );
    expect(doppelWorkflowRunState(run({ state: "withheld", note: "ignored" }))).toBe(
      "not investigated: investigations are off",
    );
  });

  it("says where a responsibility stands, and what the question got", () => {
    const at = new Date(2026, 11, 3, 9).getTime();
    expect(
      doppelResponsibilityState(responsibility({ status: "active", activeSinceMs: at }), NOW),
    ).toBe("investigates new failures on its own since 3 Dec");
    expect(doppelResponsibilityState(responsibility(), NOW)).toBe(
      "waiting for your answer in the chat",
    );
    expect(doppelResponsibilityAnswer(responsibility())).toBeUndefined();
    expect(doppelResponsibilityAnswer(responsibility({ status: "declined" }))).toBe("You said no.");
  });

  it("shows only the examples that still count, and what the owner did for each", () => {
    const example = (disposition: "offered" | "forgotten" | "withdrawn") => ({
      incidentId: disposition,
      failedAtMs: NOW,
      runId: 1,
      url: "",
      commit: "abc1234",
      verdict: "fix",
      disposition,
      request: null,
      itemId: "card",
    });
    expect(
      doppelWorkflowExamples(
        responsibility({
          examples: [example("offered"), example("forgotten"), example("withdrawn")],
        }),
      ).map((e) => e.incidentId),
    ).toEqual(["offered"]);
    expect(doppelCitedLine({ id: "E1", atMs: 5, kind: "click", text: "CI fails" })).toBe(
      "you clicked Investigate",
    );
    expect(doppelCitedLine({ id: "S3", atMs: 5, kind: "message", text: "look into ci" })).toBe(
      "you wrote “look into ci”",
    );
    expect(
      doppelCitedLine({ id: "P2", atMs: 5, kind: "prompt", harness: "codex", text: "short pls" }),
    ).toBe("you told Codex “short pls”");
    expect(doppelCitedLine({ id: "P9", atMs: 0, kind: "prompt", text: "(no longer kept)" })).toBe(
      "(no longer kept)",
    );
  });

  it("says how doppel replies and why, and what could go to every project", () => {
    expect(doppelReplyLine(reply())).toBe("As each answer needs: nothing settled yet.");
    expect(doppelReplyLine(reply({ detail: "concise", source: "habit" }))).toBe(
      "Concise replies: learned from what you said here.",
    );
    expect(doppelReplyLine(reply({ detail: "detailed", source: "project" }))).toBe(
      "Detailed replies: you chose it for this project.",
    );
    expect(doppelReplyShareable(reply({ suggestShare: "concise" }))).toBe("concise");
    expect(doppelReplyShareable(reply({ project: "detailed" }))).toBe("detailed");
    expect(doppelReplyShareable(reply({ project: "detailed", shared: "detailed" }))).toBeNull();
    expect(doppelReplyShareable(reply())).toBeNull();
  });
});
