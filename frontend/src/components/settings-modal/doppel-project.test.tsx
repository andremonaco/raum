/**
 * Settings → doppel, per project: the project picker (starting on the active
 * project), pausing doppel there, and what is only read and taken back here:
 * what it knows about the project and what it has learned about the user.
 * What the user told it or let it do on its own is not listed; that is asked
 * and changed in the chat. Every button changes exactly what it says.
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

import { DoppelProjectSection } from "./doppel-project";
import { __resetDoppelForTests, __setDoppelViewForTests } from "../../lib/doppel";
import type { DoppelView } from "../../lib/doppel";
import {
  doppelHydrationFixture as hydration,
  doppelViewFixture as view,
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
/** The section, with these views loaded. */
const section = (...views: DoppelView[]) => {
  for (const v of views) __setDoppelViewForTests(v);
  return render(() => <DoppelProjectSection />);
};
/** The active project's setup. */
const setup = (v = view()) => {
  section(v);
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

describe("<DoppelProjectSection> which project", () => {
  const picker = () => screen.getByTestId("doppel-project-picker") as HTMLSelectElement;
  const lesson = (id: string, text: string) => ({
    id,
    text,
    kind: "habit" as const,
    createdAtMs: 1,
    updatedAtMs: 1,
  });
  const lessons = () => screen.getByTestId("doppel-lessons").textContent;

  it("starts on the active project and switches with the picker", async () => {
    section(
      view({ lessons: [lesson("l1l1l1", "Here lesson")] }),
      view({ projectSlug: "q", lessons: [lesson("l2l2l2", "There lesson")] }),
    );
    expect([...picker().options].map((o) => o.textContent)).toEqual(["Project", "Other"]);
    expect(picker().value).toBe("p");
    expect(lessons()).toContain("Here lesson");

    await fireEvent.change(picker(), { target: { value: "q" } });
    expect(lessons()).toContain("There lesson");
    expect(lessons()).not.toContain("Here lesson");
    // What is changed is the picked project's.
    await fireEvent.click(screen.getByLabelText("Forget: There lesson"));
    expect(called("doppel_lesson_forget")).toEqual([{ projectSlug: "q", id: "l2l2l2" }]);
  });

  it("starts on whichever project is active", () => {
    setActiveProjectSlug("q");
    section(view(), view({ projectSlug: "q" }));
    expect(picker().value).toBe("q");
  });

  it("leaves hidden projects out, unless it is the active one", () => {
    setProjects([{ ...PROJECT }, { ...OTHER, hidden: true }]);
    section(view());
    expect([...picker().options].map((o) => o.value)).toEqual(["p"]);
    cleanup();
    setActiveProjectSlug("q");
    section(view({ projectSlug: "q" }));
    expect([...picker().options].map((o) => o.value)).toEqual(["p", "q"]);
    expect(picker().value).toBe("q");
  });

  it("loads a project nobody opened yet", async () => {
    section(view());
    expect(called("doppel_get")).toHaveLength(0);
    await fireEvent.change(picker(), { target: { value: "q" } });
    expect(screen.getByRole("status").textContent).toBe("Loading this project…");
    expect(screen.queryByTestId("doppel-setup")).toBeNull();
    expect(called("doppel_get")).toEqual([{ projectSlug: "q" }]);
    __setDoppelViewForTests(
      view({ projectSlug: "q", lessons: [lesson("l2l2l2", "There lesson")] }),
    );
    await waitFor(() => expect(lessons()).toContain("There lesson"));
  });

  it("forgets what it said about one project when another is picked", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_lesson_forget") throw "ledger is locked";
      return null;
    });
    section(view({ lessons: [lesson("l1l1l1", "Here lesson")] }), view({ projectSlug: "q" }));
    await fireEvent.click(screen.getByLabelText("Forget: Here lesson"));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toBe(
        "Could not forget it: ledger is locked",
      ),
    );
    await fireEvent.change(picker(), { target: { value: "q" } });
    expect(screen.queryByTestId("doppel-hint")).toBeNull();
  });

  it("is not there without projects", () => {
    setProjects([]);
    section();
    expect(screen.queryByTestId("doppel-project-section")).toBeNull();
  });
});

describe("<DoppelProjectSection> this project", () => {
  const pause = () => screen.getByRole("switch", { name: "Pause doppel for this project" });

  it("pauses doppel for the project and resumes it", async () => {
    section(view());
    expect(pause().getAttribute("aria-checked")).toBe("false");
    await fireEvent.click(pause());
    expect(called("doppel_set_paused")).toEqual([{ projectSlug: "p", paused: true }]);
    // The backend says so once it is paused.
    __setDoppelViewForTests(view({ paused: true }));
    expect(pause().getAttribute("aria-checked")).toBe("true");
    await fireEvent.click(pause());
    expect(called("doppel_set_paused")[1]).toEqual({ projectSlug: "p", paused: false });
  });

  it("pauses the picked project, not the active one", async () => {
    section(view(), view({ projectSlug: "q" }));
    await fireEvent.change(screen.getByTestId("doppel-project-picker"), {
      target: { value: "q" },
    });
    await fireEvent.click(pause());
    expect(called("doppel_set_paused")).toEqual([{ projectSlug: "q", paused: true }]);
  });

  it("says so when pausing could not be saved", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_set_paused") throw "config.toml could not be parsed";
      return null;
    });
    section(view());
    await fireEvent.click(pause());
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toBe(
        "Could not pause it: config.toml could not be parsed",
      ),
    );
  });

  it("says how hard it works here, by the project's tempo", () => {
    section(view({ tempo: "quiet" }));
    const described = document.getElementById(pause().getAttribute("aria-describedby")!)!;
    expect(described.textContent).toContain("only raises what cannot wait");
  });

  it("switches nothing per project but the pause: no models, no watches", () => {
    section(
      view({
        strongHarness: "codex",
        rules: [{ id: "m1m1m1", text: "Do not flag: CI", watch: "ci", createdAtMs: 1 }],
      }),
    );
    expect(screen.queryByTestId("doppel-models")).toBeNull();
    expect(screen.queryByTestId("doppel-watches")).toBeNull();
    expect(document.querySelector("[data-watch]")).toBeNull();
    expect(screen.getAllByRole("switch").map((s) => s.getAttribute("aria-label"))).toEqual([
      "Pause doppel for this project",
      "It is a health check",
    ]);
  });
});

describe("<DoppelProjectSection> setup", () => {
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
    // Per project there is the pause, what it knows and what it learned; nothing else.
    expect([...el.querySelectorAll("h3")].map((h) => h.textContent)).toEqual([
      "This project",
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
          ],
        },
      }),
    );
    expect(screen.getByTestId("doppel-fact").textContent).toContain("Runs on Fly.io");
    const probes = screen.getAllByTestId("doppel-probe");
    expect(probes[0]!.textContent).toContain("waiting for your answer");
    expect(probes[1]!.textContent).toContain("last run failed (exit 22)");
    expect(screen.queryByText("curl: (22) 503")).toBeNull();
    await fireEvent.click(screen.getByText("curl -fsS https://raum.example/healthz"));
    expect(screen.getByText("curl: (22) 503")).toBeTruthy();

    await fireEvent.click(screen.getByLabelText("Allow health check: fly status -a raum-web"));
    await fireEvent.click(
      screen.getByLabelText("Do not run: curl -fsS https://raum.example/healthz"),
    );
    expect(called("doppel_probe_set")).toEqual([
      { projectSlug: "p", id: "p1p1p1", status: "allowed" },
      { projectSlug: "p", id: "p2p2p2", status: "denied" },
    ]);
    await fireEvent.click(screen.getByLabelText("Forget: Runs on Fly.io as raum-web"));
    expect(called("doppel_knowledge_forget")).toEqual([{ projectSlug: "p", id: "f1f1f1" }]);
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
