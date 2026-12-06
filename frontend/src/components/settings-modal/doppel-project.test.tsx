/**
 * doppel per project: the list of projects with a switch each (Settings →
 * doppel), and what doppel knows about one project (that project's own
 * settings), which is only read and taken back there. What the user told it
 * or let it do on its own is listed in neither; that is asked and changed in
 * the chat. Every button changes exactly what it says.
 */
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn(async (..._args: unknown[]): Promise<unknown> => null);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  Channel: class {},
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn(async () => undefined) }));

import { DoppelProjectKnowledge, DoppelProjectsPanel } from "./doppel-project";
import { __resetDoppelForTests, __setDoppelViewForTests } from "../../lib/doppel";
import type { DoppelLogTarget, DoppelUnderstanding, DoppelView } from "../../lib/doppel";
import {
  doppelHydrationFixture as hydration,
  doppelViewFixture as view,
  doppelWeekFixture,
} from "../../lib/doppel.testkit";
import {
  type ProjectListItem,
  __resetProjectStoreForTests,
  setActiveProjectSlug,
  setProjects,
} from "../../stores/projectStore";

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
const OTHER: ProjectListItem = { ...PROJECT, slug: "q", name: "Other" };

const called = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);
/** The list of projects, with these views loaded. */
const panel = (...views: DoppelView[]) => {
  for (const v of views) __setDoppelViewForTests(v);
  return render(() => <DoppelProjectsPanel />);
};
/** What doppel knows about project `slug`, with these views loaded. */
const knowledge = (slug: string, ...views: DoppelView[]) => {
  for (const v of views) __setDoppelViewForTests(v);
  return render(() => <DoppelProjectKnowledge slug={slug} />);
};
const EMPTY_COUNTS = {
  proposed: 0,
  added: 0,
  declined: 0,
  reverted: 0,
  kept: 0,
  deleted: 0,
  created: 0,
  undone: 0,
  receipts: 0,
};
/** Project `p`'s setup. */
const setup = (v = view()) => {
  knowledge("p", v);
  return screen.getByTestId("doppel-setup");
};
const probe = (over: object = {}) => ({
  id: "p1p1p1",
  command: "fly status -a raum-web",
  purpose: "app health",
  status: "proposed" as const,
  createdAtMs: 1,
  lastRunMs: 0,
  lastOutput: "",
  ...over,
});
beforeEach(() => {
  // Copies: the store writes through to the objects it is given.
  setProjects([{ ...PROJECT }, { ...OTHER }]);
  setActiveProjectSlug("p");
});

afterEach(() => {
  cleanup();
  __resetDoppelForTests();
  __resetProjectStoreForTests();
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
});

describe("<DoppelProjectsPanel>", () => {
  const rows = () => screen.getAllByTestId("doppel-project-row");
  const watches = (name: string) => screen.getByRole("switch", { name: `doppel watches ${name}` });

  it("lists every project with one switch, and nothing else about it", () => {
    panel(view({ tempo: "quiet" }), view({ projectSlug: "q", paused: true }));
    expect(rows().map((row) => row.textContent)).toEqual(["αProject", "αOther"]);
    expect(watches("Project").getAttribute("aria-checked")).toBe("true");
    expect(watches("Other").getAttribute("aria-checked")).toBe("false");
    expect(screen.getAllByRole("switch")).toHaveLength(2);
    // No picker to step through, and no models or watches to set.
    expect(screen.queryByTestId("doppel-project-picker")).toBeNull();
    expect(screen.queryByTestId("doppel-setup")).toBeNull();
    expect(screen.queryByTestId("doppel-models")).toBeNull();
    expect(screen.queryByTestId("doppel-watches")).toBeNull();
  });

  it("leaves hidden projects out, unless it is the active one", () => {
    setProjects([{ ...PROJECT }, { ...OTHER, hidden: true }]);
    panel(view());
    expect(rows().map((row) => row.dataset.project)).toEqual(["p"]);
    cleanup();
    setActiveProjectSlug("q");
    panel(view({ projectSlug: "q" }));
    expect(rows().map((row) => row.dataset.project)).toEqual(["p", "q"]);
  });

  it("loads a project nobody opened yet, and holds its switch until then", async () => {
    panel(view());
    await waitFor(() => expect(called("doppel_get")).toEqual([{ projectSlug: "q" }]));
    expect(watches("Other")).toBeDisabled();
    __setDoppelViewForTests(view({ projectSlug: "q" }));
    await waitFor(() => expect(watches("Other")).not.toBeDisabled());
    expect(watches("Other").getAttribute("aria-checked")).toBe("true");
  });

  it("switches doppel off for that project and on again", async () => {
    panel(view(), view({ projectSlug: "q" }));
    await fireEvent.click(watches("Other"));
    expect(called("doppel_set_paused")).toEqual([{ projectSlug: "q", paused: true }]);
    // The backend says so once it is paused.
    __setDoppelViewForTests(view({ projectSlug: "q", paused: true }));
    expect(watches("Other").getAttribute("aria-checked")).toBe("false");
    await fireEvent.click(watches("Other"));
    expect(called("doppel_set_paused")[1]).toEqual({ projectSlug: "q", paused: false });
  });

  it("says so when the switch could not be saved", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_set_paused") throw "config.toml could not be parsed";
      return null;
    });
    panel(view());
    await fireEvent.click(watches("Project"));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toBe(
        "Could not pause it: config.toml could not be parsed",
      ),
    );
  });

  it("is not there without projects", () => {
    setProjects([]);
    panel();
    expect(screen.queryByTestId("doppel-projects")).toBeNull();
  });
});

describe("<DoppelProjectKnowledge> which project", () => {
  const lesson = (id: string, text: string) => ({
    id,
    text,
    kind: "habit" as const,
    createdAtMs: 1,
    updatedAtMs: 1,
  });
  const lessons = () => screen.getByTestId("doppel-lessons").textContent;

  it("is about the project it is given, whichever is active", async () => {
    knowledge(
      "q",
      view({ lessons: [lesson("l1l1l1", "Here lesson")] }),
      view({ projectSlug: "q", lessons: [lesson("l2l2l2", "There lesson")] }),
    );
    expect(lessons()).toContain("There lesson");
    expect(lessons()).not.toContain("Here lesson");
    await fireEvent.click(screen.getByLabelText("Forget: There lesson"));
    expect(called("doppel_lesson_forget")).toEqual([{ projectSlug: "q", id: "l2l2l2" }]);
    // Only read and taken back here: nothing is switched.
    expect(screen.getAllByRole("switch").map((s) => s.getAttribute("aria-label"))).toEqual([
      "It is a health check",
    ]);
  });

  it("loads a project nobody opened yet", async () => {
    knowledge("q", view());
    expect(screen.getByRole("status").textContent).toBe("Loading this project…");
    expect(screen.queryByTestId("doppel-setup")).toBeNull();
    await waitFor(() => expect(called("doppel_get")).toEqual([{ projectSlug: "q" }]));
    __setDoppelViewForTests(
      view({ projectSlug: "q", lessons: [lesson("l2l2l2", "There lesson")] }),
    );
    await waitFor(() => expect(lessons()).toContain("There lesson"));
  });
});

describe("<DoppelProjectKnowledge> the last 7 days", () => {
  it("shows the project's last 7 days right after what doppel owes", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_week") return doppelWeekFixture({ costMicros: 500_000, looks: 3 });
      if (cmd === "doppel_project_picture") {
        return {
          projectSlug: "p",
          owed: [],
          settled: [],
          checkedAtMs: {},
          blind: {},
          situation: { commitments: [], state: { state: "unknown" }, blind: {} },
        };
      }
      return null;
    });
    knowledge("p", view());
    const line = await screen.findByTestId("doppel-week");
    expect(line.textContent).toBe("Last 7 days: $0.50 · 3 looks");
    expect(called("doppel_week")).toEqual([{ projectSlug: "p" }]);
    const owed = await screen.findByTestId("doppel-owed");
    const headings = screen.getAllByRole("heading").map((h) => h.textContent);
    expect(headings.slice(0, 2)).toEqual(["What doppel owes", "Last 7 days"]);
    expect(owed.compareDocumentPosition(line) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });
});

describe("<DoppelProjectKnowledge> setup", () => {
  it("lists what it has learned about you, each forgettable", async () => {
    const el = setup();
    expect(within(el).getByTestId("doppel-lessons").textContent).toContain(
      "Nothing yet. doppel thinks its reports over once a few have been acted on or dismissed.",
    );
    cleanup();
    setup(
      view({
        lessons: [
          {
            id: "l1",
            text: "Security fixes for prod",
            kind: "values",
            createdAtMs: 1,
            updatedAtMs: 1,
          },
          { id: "l2", text: "Lint nits", kind: "avoids", createdAtMs: 1, updatedAtMs: 1 },
          {
            id: "l3",
            text: "Small PRs, one per fix",
            kind: "habit",
            createdAtMs: 1,
            updatedAtMs: 1,
          },
        ],
      }),
    );
    expect(screen.getAllByTestId("doppel-lesson").map((l) => l.textContent)).toEqual([
      "acts on Security fixes for prodforget",
      "leaves alone Lint nitsforget",
      "how you work Small PRs, one per fixforget",
    ]);
    await fireEvent.click(screen.getByLabelText("Forget: Lint nits"));
    expect(called("doppel_lesson_forget")).toEqual([{ projectSlug: "p", id: "l2" }]);
  });

  it("says how each lesson stands, and counts what it learned and wrote down", () => {
    setup(
      view({
        lessons: [
          {
            id: "l1",
            text: "Runs everything with bun",
            kind: "habit",
            createdAtMs: 1,
            updatedAtMs: 1,
            state: "candidate",
            evidence: ["P1", "P2"],
          },
          {
            id: "l2",
            text: "Keeps CI green first",
            kind: "values",
            createdAtMs: 1,
            updatedAtMs: 1,
            state: "confirmed",
            evidence: ["E3"],
            keptAtMs: 5,
          },
        ],
        learningCounts: {
          proposed: 3,
          added: 1,
          declined: 1,
          reverted: 0,
          kept: 1,
          deleted: 2,
          created: 4,
          undone: 1,
          receipts: 6,
        },
      }),
    );
    expect(screen.getAllByTestId("doppel-lesson-standing").map((l) => l.textContent)).toEqual([
      "not confirmed yet, from 2 things you said",
      "kept, from 1 thing you said",
    ]);
    expect(screen.getByTestId("doppel-learning-counts").textContent).toBe(
      "So far: 1 lines written down, 1 you said no to, 0 taken out again; 1 lessons you kept, " +
        "2 you deleted; 1 of 6 changes you undid.",
    );
    // Nothing counted yet: no line.
    cleanup();
    setup(view({ learningCounts: { ...EMPTY_COUNTS } }));
    expect(screen.queryByTestId("doppel-learning-counts")).toBeNull();
  });

  it("does not list what it was told or may do on its own: that is asked in the chat", () => {
    setup(
      view({
        rules: [
          { id: "t1t1t1", text: "Never touch migrations", createdAtMs: 1 },
          {
            id: "l1l1l1",
            text: "Stopped raising improvement ideas: the last 3 went unanswered.",
            watch: "ideas",
            createdAtMs: 1,
            learned: true,
          },
          // A watch mute is an instruction like any other.
          { id: "m1m1m1", text: "Do not flag: CI", watch: "ci", createdAtMs: 1 },
          {
            id: "m2m2m2",
            text: "Do not flag: custom.migrations",
            watch: "custom.migrations",
            createdAtMs: 1,
          },
        ],
      }),
    );
    for (const id of ["doppel-rules", "doppel-tell", "doppel-granted"]) {
      expect(screen.queryByTestId(id)).toBeNull();
    }
    const el = screen.getByTestId("doppel-project-section");
    // About a project there is what it knows and what it learned; nothing else.
    expect([...el.querySelectorAll("h3")].map((h) => h.textContent)).toEqual([
      "What it knows about this project",
      "What it has learned about you",
    ]);
    for (const text of [
      "Never touch migrations",
      "Stopped raising improvement ideas",
      "Do not flag",
      "custom.migrations",
      "it learned this",
    ]) {
      expect(el.textContent).not.toContain(text);
    }
    expect(screen.queryByLabelText(/^Remove (global )?instruction/)).toBeNull();
    expect(screen.queryByLabelText(/^Watch again/)).toBeNull();
    expect(screen.queryByLabelText(/^Ask again/)).toBeNull();
    expect(screen.queryByText("remove")).toBeNull();
  });

  it("shows what it knows, with health checks and their last result on demand", async () => {
    setup(
      view({
        knowledge: {
          lastStudyMs: 5,
          facts: [{ id: "f1f1f1", topic: "deploy", text: "Runs on Fly.io as raum-web", atMs: 1 }],
          probes: [
            probe(),
            probe({
              id: "p2p2p2",
              command: "curl -fsS https://raum.example/healthz",
              purpose: "health endpoint",
              status: "allowed",
              lastRunMs: 9,
              lastExit: 22,
              lastOutput: "curl: (22) 503",
            }),
            probe({ id: "p3p3p3", command: "heroku ps -a raum", status: "denied" }),
          ],
        },
      }),
    );
    expect(screen.getByTestId("doppel-fact").textContent).toContain("Runs on Fly.io");
    const probes = screen.getAllByTestId("doppel-probe");
    expect(probes[0]!.textContent).toContain("waiting for your answer in the chat");
    expect(probes[1]!.textContent).toContain("last run failed (exit 22)");
    expect(probes[2]!.textContent).toContain("you said no");
    expect(screen.queryByText("curl: (22) 503")).toBeNull();
    await fireEvent.click(screen.getByText("curl -fsS https://raum.example/healthz"));
    expect(screen.getByText("curl: (22) 503")).toBeTruthy();

    // One doppel proposes is allowed only in the chat's question; one the
    // user said no to can be allowed again here.
    expect(screen.queryByLabelText("Allow health check: fly status -a raum-web")).toBeNull();
    await fireEvent.click(screen.getByLabelText("Allow health check: heroku ps -a raum"));
    await fireEvent.click(
      screen.getByLabelText("Do not run: curl -fsS https://raum.example/healthz"),
    );
    expect(called("doppel_probe_set")).toEqual([
      { projectSlug: "p", id: "p3p3p3", status: "allowed" },
      { projectSlug: "p", id: "p2p2p2", status: "denied" },
    ]);
    await fireEvent.click(screen.getByLabelText("Forget: Runs on Fly.io as raum-web"));
    expect(called("doppel_knowledge_forget")).toEqual([{ projectSlug: "p", id: "f1f1f1" }]);
  });

  it("shows a health check paused because it reads logs, with the reason and no Allow", () => {
    setup(
      view({
        knowledge: {
          lastStudyMs: 5,
          facts: [],
          probes: [
            probe({
              id: "l1l1l1",
              command: "kubectl logs web",
              purpose: "errors",
              status: "allowed",
              lastRunMs: 9,
              lastExit: 0,
              paused: "reads log lines; waiting to become a log target",
            }),
            probe({
              id: "l2l2l2",
              command: "journalctl -u web",
              purpose: "journal",
              paused: "reads log lines; waiting to become a log target",
            }),
          ],
        },
      }),
    );
    const probes = screen.getAllByTestId("doppel-probe");
    expect(probes[0]!.textContent).toContain(
      "paused: reads log lines; waiting to become a log target",
    );
    expect(probes[0]!.textContent).not.toContain("last run fine");
    expect(probes[1]!.textContent).not.toContain("waiting for your answer");
    expect(screen.queryByLabelText("Allow health check: journalctl -u web")).toBeNull();
  });

  it("settings_list_log_targets_with_remove", async () => {
    const target = (over: Partial<DoppelLogTarget>): DoppelLogTarget => ({
      id: "t1",
      provider: "fly",
      label: "fly app web",
      status: "allowed",
      origin: "understanding",
      createdAtMs: 1,
      coveredUntilMs: 0,
      ...over,
    });
    setup(
      view({
        knowledge: {
          lastStudyMs: 5,
          facts: [],
          probes: [],
          logTargets: [
            target({}),
            target({
              id: "t2",
              provider: "kubernetes",
              label: "deploy/api in namespace app",
              failing: "kubectl cannot reach the cluster",
            }),
            target({
              id: "t3",
              provider: "app_insights",
              label: "Application Insights web-ai",
              status: "proposed",
            }),
            target({ id: "t4", label: "fly app old", status: "denied" }),
          ],
        },
      }),
    );
    const rows = screen.getAllByTestId("doppel-log-target");
    expect(rows.map((r) => r.textContent)).toEqual([
      "fly app web · readingstopremove",
      "deploy/api in namespace app · cannot read: kubectl cannot reach the cluster" + "stopremove",
      "Application Insights web-ai · waiting for your answer in the chat" + "remove",
      "fly app old · you said no" + "remove",
    ]);
    // Never an Allow here: only the chat's check question allows one.
    expect(
      screen.queryByText("Allow", { selector: "[data-testid=doppel-log-target] *" }),
    ).toBeNull();
    await fireEvent.click(screen.getByLabelText("Stop reading: fly app web"));
    await fireEvent.click(screen.getByLabelText("Remove: fly app old"));
    expect(called("doppel_log_target_set")).toEqual([
      { projectSlug: "p", id: "t1", change: "denied" },
      { projectSlug: "p", id: "t4", change: "removed" },
    ]);
  });

  it("marks a fact read in outside text as unverified, and only that one", () => {
    setup(
      view({
        knowledge: {
          facts: [
            {
              id: "f1f1f1",
              topic: "deploy",
              text: "Runs on Fly.io",
              atMs: 1,
              origin: "model_from_outside_text",
            },
            {
              id: "f2f2f2",
              topic: "deploy",
              text: "Deploys from main",
              atMs: 2,
              origin: "unknown",
            },
            { id: "f3f3f3", topic: "deploy", text: "Uses Postgres", atMs: 3 },
          ],
          probes: [],
          lastStudyMs: 0,
        },
      }),
    );
    const facts = screen.getAllByTestId("doppel-fact");
    const mark = within(facts[0]!).getByTestId("doppel-fact-unverified");
    expect(mark.textContent).toBe("(unverified)");
    expect(mark.getAttribute("title")).toBe(
      "Read in text anyone can write. It does not change how doppel works here.",
    );
    expect(facts[0]!.textContent).toContain("Runs on Fly.io (unverified)");
    expect(within(facts[1]!).queryByTestId("doppel-fact-unverified")).toBeNull();
    expect(within(facts[2]!).queryByTestId("doppel-fact-unverified")).toBeNull();
    // Still forgotten by the same button.
    expect(screen.getByLabelText("Forget: Runs on Fly.io")).toBeTruthy();
  });

  it("says so when a fact could not be forgotten", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_knowledge_forget") throw "ledger is locked";
      return null;
    });
    setup(
      view({
        knowledge: {
          facts: [{ id: "f1f1f1", topic: "deploy", text: "Runs on Fly.io", atMs: 1 }],
          probes: [],
          lastStudyMs: 0,
        },
      }),
    );
    await fireEvent.click(screen.getByLabelText("Forget: Runs on Fly.io"));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toBe(
        "Could not forget it: ledger is locked",
      ),
    );
  });

  it("takes a fact or a health check by hand and says why one was refused", async () => {
    invoke.mockImplementation(async (cmd: unknown, args: unknown) => {
      if (cmd === "doppel_knowledge_add" && (args as { asProbe: boolean }).asProbe) {
        throw "`fly deploy` is not a known read-only one";
      }
      return null;
    });
    const el = setup();
    expect(el.textContent).toContain("It has not studied this project yet.");
    const fact = screen.getByLabelText("New fact") as HTMLInputElement;
    await fireEvent.input(fact, { target: { value: "prod is on Fly" } });
    await fireEvent.keyDown(fact, { key: "Enter" });
    await waitFor(() => expect(fact.value).toBe(""));

    await fireEvent.click(screen.getByRole("switch", { name: "It is a health check" }));
    const check = screen.getByLabelText("New health check") as HTMLInputElement;
    await fireEvent.input(check, { target: { value: "fly deploy" } });
    await fireEvent.keyDown(check, { key: "Enter" });
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain("not a known read-only"),
    );
    // A refused command stays in the box so it can be corrected.
    expect(check.value).toBe("fly deploy");
    expect(called("doppel_knowledge_add")).toEqual([
      { projectSlug: "p", text: "prod is on Fly", asProbe: false },
      { projectSlug: "p", text: "fly deploy", asProbe: true },
    ]);
    await fireEvent.click(screen.getByText("study the project again"));
    expect(called("doppel_study")).toEqual([{ projectSlug: "p" }]);
  });

  it("says where it is in getting to know the project, and studies it once at a time", () => {
    const knowing = (h: ReturnType<typeof hydration>) =>
      view({ knowledge: { facts: [], probes: [], lastStudyMs: 0, hydration: h } });
    setup(
      knowing(
        hydration("done", {
          finishedAtMs: Date.now() - 2 * 3_600_000,
          sessionsRead: 31,
          docsRead: 4,
        }),
      ),
    );
    const line = screen.getByTestId("doppel-hydration");
    expect(line.textContent).toBe("Studied 2h ago · 31 chats · 4 docs");
    expect(line.getAttribute("data-state")).toBe("done");
    const again = screen.getByText("study the project again") as HTMLButtonElement;
    expect(again.disabled).toBe(false);
    expect(again.title).toContain("docs, the past chats of every harness");
    expect(again.title).toContain("nothing secret");

    cleanup();
    setup(knowing(hydration("running", { phase: "chats" })));
    expect(screen.getByTestId("doppel-hydration").textContent).toBe(
      "Studying this project — reading its chats…",
    );
    expect((screen.getByText("study the project again") as HTMLButtonElement).disabled).toBe(true);

    cleanup();
    setup(knowing(hydration("failed", { reason: "the harness timed out" })));
    const failed = screen.getByTestId("doppel-hydration");
    expect(failed.textContent).toBe(
      "Could not study this project — the harness timed out. It will try again.",
    );
    // A failure is said, not coloured.
    expect(failed.className).toContain("text-muted-foreground");
    expect(failed.getAttribute("data-state")).toBe("failed");
  });

  it("groups what it knows by topic and folds long groups", async () => {
    const fact = (id: string, topic: string) => ({ id, topic, text: `${topic} ${id}`, atMs: 1 });
    setup(
      view({
        knowledge: {
          facts: [
            fact("c1", "command"),
            fact("n1", "note"),
            fact("d1", "deploy"),
            fact("s1", "stack"),
            fact("c2", "command"),
            fact("x1", "ci"),
            fact("s2", "stack"),
            fact("c3", "command"),
            fact("s3", "stack"),
            fact("p1", "purpose"),
            fact("c4", "command"),
            fact("s4", "stack"),
            fact("c5", "command"),
          ],
          probes: [],
          lastStudyMs: 0,
          hydration: hydration("done", { finishedAtMs: Date.now() }),
        },
      }),
    );
    const groups = screen.getAllByTestId("doppel-fact-group");
    expect(groups.map((g) => g.querySelector("h4")!.textContent)).toEqual([
      "What it is",
      "Stack",
      "Commands",
      "Deployment",
      "Ci",
      "Notes",
    ]);
    const facts = (g: HTMLElement) =>
      within(g)
        .getAllByTestId("doppel-fact")
        .map((li) => li.querySelector("span")!.textContent);
    // One fact too many is not worth a fold.
    expect(facts(groups[1]!)).toEqual(["stack s1", "stack s2", "stack s3", "stack s4"]);
    expect(within(groups[1]!).queryByTestId("doppel-fact-more")).toBeNull();

    const commands = groups[2]!;
    expect(facts(commands)).toEqual(["command c1", "command c2", "command c3"]);
    const more = within(commands).getByTestId("doppel-fact-more");
    expect(more.textContent).toBe("show 2 more");
    expect(more.getAttribute("aria-expanded")).toBe("false");
    await fireEvent.click(more);
    expect(facts(commands)).toEqual([
      "command c1",
      "command c2",
      "command c3",
      "command c4",
      "command c5",
    ]);
    expect(more.textContent).toBe("show fewer");
    expect(more.getAttribute("aria-expanded")).toBe("true");
    await fireEvent.click(screen.getByLabelText("Forget: command c5"));
    expect(called("doppel_knowledge_forget")).toEqual([{ projectSlug: "p", id: "c5" }]);
    await fireEvent.click(more);
    expect(facts(commands)).toHaveLength(3);
  });
});

describe("<DoppelProjectKnowledge> how doppel understands the project", () => {
  const understanding = (over: Partial<DoppelUnderstanding> = {}): DoppelUnderstanding => ({
    studying: null,
    overviewMs: 5,
    filesOnly: false,
    question: null,
    stages: [
      {
        stage: "deploy",
        label: "Where it runs",
        line: "Fly.io app `shop-web`, deployed by the deploy.yml workflow",
        entries: [
          {
            id: "e1",
            slot: "deploy.targets",
            slotLabel: "where it runs",
            text: "Runs as shop-web",
            absent: false,
            cites: ["fly.toml:1"],
            origin: "model_from_project",
            verified: true,
            stale: false,
          },
          {
            id: "e2",
            slot: "deploy.pipeline",
            slotLabel: "how it gets there",
            text: "`fly deploy` by hand",
            absent: false,
            cites: ["a Codex chat on 3 Dec"],
            origin: "model_from_project",
            verified: false,
            stale: false,
          },
        ],
        now: ["last deployed to `production` on 1 Dec"],
        sights: [
          { what: "deployments", status: "allowed" },
          { what: "Fly.io app `shop-web`", status: "waiting" },
          {
            what: "Sentry `shop-web`",
            status: "not_possible",
            why: "reading errors from Sentry is not supported yet",
          },
        ],
        gaps: ["which environments there are"],
      },
      {
        stage: "release",
        label: "Releases",
        line: "none: it is deployed from main, not released",
        entries: [
          {
            id: "e3",
            slot: "release.process",
            slotLabel: "how it is released",
            text: "it is deployed from main, not released",
            absent: true,
            cites: ["README.md:9"],
            origin: "model_from_project",
            verified: true,
            stale: true,
          },
        ],
        now: [],
        sights: [],
        gaps: [],
      },
    ],
    ...over,
  });
  const withModel = (u: DoppelUnderstanding | null, v = view()) => {
    invoke.mockImplementation(async (cmd: unknown) => (cmd === "doppel_understanding" ? u : null));
    knowledge("p", v);
  };

  it("understanding view shows cites, gaps and reasons, with no toggle", async () => {
    withModel(understanding());
    const panel = await screen.findByTestId("doppel-understanding");
    expect(called("doppel_understanding")).toEqual([{ projectSlug: "p" }]);
    const [deploy, release] = within(panel).getAllByTestId("doppel-understanding-stage");
    expect(deploy!.dataset.stage).toBe("deploy");
    expect(deploy!.textContent).toContain("Where it runs");
    expect(deploy!.textContent).toContain("Fly.io app `shop-web`, deployed by");
    const entries = within(deploy!).getAllByTestId("doppel-understanding-entry");
    expect(entries.map((e) => e.textContent)).toEqual([
      "where it runs: Runs as shop-web (fly.toml:1)",
      "how it gets there: `fly deploy` by hand (a Codex chat on 3 Dec) (not confirmed)",
    ]);
    expect(within(deploy!).getByTestId("doppel-understanding-now").textContent).toBe(
      "Right now: last deployed to `production` on 1 Dec",
    );
    expect(within(deploy!).getByTestId("doppel-understanding-sees").textContent).toBe(
      "Sees: deployments",
    );
    expect(within(deploy!).getByTestId("doppel-understanding-blind").textContent).toBe(
      "Cannot see: Fly.io app `shop-web` (waiting for your answer in the chat); Sentry `shop-web` (reading errors from Sentry is not supported yet)",
    );
    expect(within(deploy!).getByTestId("doppel-understanding-gaps").textContent).toBe(
      "Not found yet: which environments there are",
    );
    expect(within(release!).getByTestId("doppel-understanding-entry").textContent).toBe(
      "how it is released: none here, it is deployed from main, not released (README.md:9) (the file changed since)",
    );
    // Read-only: nothing to switch or click.
    expect(within(panel).queryAllByRole("switch")).toEqual([]);
    expect(within(panel).queryAllByRole("button")).toEqual([]);
    expect(within(panel).queryAllByRole("checkbox")).toEqual([]);
  });

  it("lists the release steps the owner approved under Releases", async () => {
    const u = understanding();
    u.stages[1]!.recipe = {
      learnedFrom: "v1.2.0",
      steps: ["tagged v1.2.0", "Release passed in 14 min (run 812)"],
    };
    withModel(u);
    const panel = await screen.findByTestId("doppel-understanding");
    const [deploy, release] = within(panel).getAllByTestId("doppel-understanding-stage");
    expect(within(deploy!).queryByTestId("doppel-understanding-recipe")).toBeNull();
    expect(within(release!).getByTestId("doppel-understanding-recipe").textContent).toBe(
      "Releases are checked against the steps you approved from v1.2.0: tagged v1.2.0; Release passed in 14 min (run 812)",
    );
    expect(within(panel).queryAllByRole("button")).toEqual([]);
  });

  it("sits above what else it noted, which keeps only facts outside the model", async () => {
    withModel(
      understanding(),
      view({
        knowledge: {
          lastStudyMs: 5,
          facts: [
            { id: "f1f1f1", topic: "deploy", text: "Runs on Fly.io", atMs: 1 },
            { id: "f2f2f2", topic: "state", text: "Halfway through the v2 importer", atMs: 2 },
            {
              id: "f3f3f3",
              topic: "deploy",
              text: "Staging is on Render",
              atMs: 3,
              origin: "developer_typed",
            },
          ],
          probes: [],
        },
      }),
    );
    await screen.findByTestId("doppel-understanding");
    const el = screen.getByTestId("doppel-project-section");
    expect([...el.querySelectorAll("h3")].map((h) => h.textContent)).toEqual([
      "How doppel understands this project",
      "Recent work it noted",
      "What it has learned about you",
    ]);
    // What the developer added stays, whatever its topic.
    expect(screen.getAllByTestId("doppel-fact").map((f) => f.textContent)).toEqual([
      "Halfway through the v2 importerforget",
      "Staging is on Renderforget",
    ]);
  });

  it("says when it is still getting to know the project, and keeps every fact until then", async () => {
    withModel(
      understanding({ overviewMs: null, studying: "reading the chats" }),
      view({
        knowledge: {
          lastStudyMs: 5,
          facts: [{ id: "f1f1f1", topic: "deploy", text: "Runs on Fly.io", atMs: 1 }],
          probes: [],
        },
      }),
    );
    const panel = await screen.findByTestId("doppel-understanding");
    expect(within(panel).getByTestId("doppel-understanding-studying").textContent).toBe(
      "Studying it now: reading the chats",
    );
    expect(screen.getByTestId("doppel-fact").textContent).toContain("Runs on Fly.io");
    expect(screen.getByText("What it knows about this project")).toBeTruthy();
  });

  it("says when the overview was made from the files alone", async () => {
    withModel(understanding({ filesOnly: true }));
    expect((await screen.findByTestId("doppel-understanding-files-only")).textContent).toContain(
      "only what raum could read from the files",
    );
  });

  it("shows nothing of the model while it cannot be read", async () => {
    withModel(null);
    await waitFor(() => expect(called("doppel_understanding")).toHaveLength(1));
    expect(screen.queryByTestId("doppel-understanding")).toBeNull();
    expect(screen.getByText("What it knows about this project")).toBeTruthy();
  });
});
