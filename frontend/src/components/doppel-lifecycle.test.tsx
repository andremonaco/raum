/**
 * doppel's setup, the same in onboarding, the chat and Settings: three
 * starting points that only set levels (none merges), the eight stages, the
 * grants beside them as their own choices, and the backend's review of
 * exactly the draft those choices are before anything is saved. Cancel and
 * Back grant nothing; a review that went stale saves nothing and is made
 * again; an unchanged review writes nothing.
 */
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke, Channel: class {} }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn(async () => undefined) }));

import { type DoppelWeek, __resetDoppelForTests } from "../lib/doppel";
import type {
  DoppelSetupDraft,
  DoppelSetupError,
  DoppelSetupPreview,
  DoppelSetupReceipt,
} from "../lib/doppelPolicy";
import type { DoppelSetupContext } from "../lib/doppelSetup";
import {
  doppelEffectiveViewFixture,
  doppelFakePreview,
  doppelProjectEffectFixture,
  doppelSetupContextFixture as context,
  doppelPresetLevels,
} from "../lib/doppelSetup.testkit";
import type { BillingInfo } from "../lib/usage";
import { harness as harnessUsage, report } from "../lib/usage.fixtures";
import { __resetUsageStoreForTests, applyUsageReport } from "../stores/usageStore";
import { DoppelLifecycleSetup } from "./doppel-lifecycle";
import { pickOption } from "./ui/select.testkit";

const HANDLED = doppelPresetLevels("handle_it");
const READY = doppelPresetLevels("get_it_ready");

/** What each scope starts from. */
let contextFor: (slug: string | null) => DoppelSetupContext;
/** What the review of the n-th preview adds to the fake backend's. */
let reviewOver: (draft: DoppelSetupDraft, n: number) => Partial<DoppelSetupPreview>;
/** What the next saves answer: a receipt, or a refusal. */
let applies: (DoppelSetupReceipt | DoppelSetupError)[];
let week: DoppelWeek | null;
let previews: number;

const scopeOf = (draft: DoppelSetupDraft) =>
  draft.scope.kind === "global" ? null : draft.scope.slug;

beforeEach(() => {
  contextFor = (slug) => (slug === null ? context() : context({ project: slug, levels: READY }));
  reviewOver = () => ({});
  applies = [];
  week = null;
  previews = 0;
  invoke.mockReset().mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
    if (cmd === "doppel_setup_context") return contextFor(args.projectSlug as string | null);
    if (cmd === "doppel_setup_preview") {
      const draft = args.draft as DoppelSetupDraft;
      const n = ++previews;
      return doppelFakePreview(contextFor(scopeOf(draft)), draft, {
        revision: `rev-${n}`,
        ...reviewOver(draft, n),
      });
    }
    if (cmd === "doppel_setup_apply") {
      const next = applies.shift();
      if (next && "kind" in next) throw next;
      if (next) return next;
      const draft = args.draft as DoppelSetupDraft;
      const p = doppelFakePreview(contextFor(scopeOf(draft)), draft);
      return { scope: p.scope, changes: p.changes, budget: p.budget, unchanged: p.unchanged };
    }
    if (cmd === "doppel_week") return week;
    return null;
  });
});

afterEach(() => {
  cleanup();
  __resetDoppelForTests();
  __resetUsageStoreForTests();
});

const called = (cmd: string) =>
  invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1] as Record<string, unknown>);
const previewed = () => called("doppel_setup_preview").map((a) => a.draft as DoppelSetupDraft);
const stages = () =>
  screen.getAllByTestId("doppel-lifecycle-stage").map((b) => b.textContent ?? "");
const preset = (name: string) =>
  screen.getAllByTestId("doppel-setup-preset").find((b) => b.textContent?.startsWith(name))!;
const grant = (key: string) =>
  screen.getAllByTestId("doppel-setup-grant").find((g) => g.getAttribute("data-grant") === key)!;
const option = (key: string, name: string | RegExp) =>
  within(grant(key)).getByRole("radio", { name }) as HTMLInputElement;
const level = (name: string) =>
  screen
    .getAllByTestId("doppel-lifecycle-level")
    .find((b) => b.getAttribute("data-level") === name)!;
const stageTab = (i: number) => screen.getAllByTestId("doppel-lifecycle-stage")[i]!;
const reviewButton = () => screen.getByTestId("doppel-lifecycle-review") as HTMLButtonElement;
const confirmButton = () => screen.getByTestId("doppel-setup-confirm") as HTMLButtonElement;
const changes = () =>
  screen.queryAllByTestId("doppel-review-change").map((c) => c.textContent ?? "");
const paidWith = (mode: BillingInfo["mode"]) =>
  applyUsageReport(report([harnessUsage("claude-code", { billing: { mode, source: "test" } })]));

/** Renders the setup and waits until what is saved was read. */
async function open(props: Parameters<typeof DoppelLifecycleSetup>[0] = {}) {
  const onSaved = vi.fn<(receipt: DoppelSetupReceipt) => void>();
  const onCancel = vi.fn();
  render(() => <DoppelLifecycleSetup onSaved={onSaved} onCancel={onCancel} {...props} />);
  await waitFor(() => expect(reviewButton()).not.toBeDisabled());
  return { onSaved, onCancel };
}

/** Opens the review and waits for it. */
async function toReview() {
  await fireEvent.click(reviewButton());
  await screen.findByTestId("doppel-review-scope");
  await waitFor(() => expect(confirmButton()).not.toBeDisabled());
}

describe("<DoppelLifecycleSetup> choosing", () => {
  it("suggests Get it ready, with the grants it needs proposed and nothing saved", async () => {
    await open();
    expect(preset("Get it ready")).toHaveAttribute("aria-checked", "true");
    expect(preset("Get it ready").textContent).toContain("Suggested");
    expect(stages()).toEqual([
      "PlanGet it ready",
      "BuildGet it ready",
      "ReviewGet it ready",
      "TestGet it ready",
      "ReleaseGet it ready",
      "DeployTell me",
      "OperateGet it ready",
      "MaintainGet it ready",
    ]);
    // A first setup proposes what Get it ready needs, and says so.
    expect(option("research", "On my own")).toBeChecked();
    expect(option("fix", "On my own")).toBeChecked();
    expect(within(grant("fix")).getByTestId("doppel-setup-raised").textContent).toContain(
      "Proposed by Get it ready",
    );
    expect(option("observe", "When you click")).toBeChecked();
    expect(option("researchWeb", "Allowed")).toBeChecked();
    expect(option("autoMergeDependabot", "None")).toBeChecked();
    expect(screen.getByTestId("doppel-setup-preset-note").textContent).toContain(
      "No starting point merges anything or works while raum is closed",
    );
    expect(screen.getByTestId("doppel-setup-background").textContent).toContain(
      "I work only while raum is open",
    );
    expect(called("doppel_setup_context")).toEqual([{ projectSlug: null }]);
    expect(called("doppel_setup_preview")).toHaveLength(0);
    expect(called("doppel_setup_apply")).toHaveLength(0);
  });

  it("sets the levels of each starting point, and the proposals follow them", async () => {
    await open();
    await fireEvent.click(preset("Tell me"));
    expect(stages().every((s) => s.endsWith("Tell me"))).toBe(true);
    expect(option("research", "When you click")).toBeChecked();
    expect(option("fix", "When you click")).toBeChecked();

    await fireEvent.click(preset("Handle it"));
    expect(stages()).toEqual([
      "PlanGet it ready",
      "BuildHandle it",
      "ReviewGet it ready",
      "TestHandle it",
      "ReleaseHandle it",
      "DeployTell me",
      "OperateHandle it",
      "MaintainHandle it",
    ]);
    expect(option("fix", "On my own")).toBeChecked();
  });

  it("keeps a grant the owner chose while the starting point changes", async () => {
    await open();
    await fireEvent.click(option("fix", "Never"));
    expect(grant("fix")).toHaveAttribute("data-changed");
    await fireEvent.click(preset("Handle it"));
    expect(option("fix", "Never")).toBeChecked();
    // The stage says what that holds back.
    await fireEvent.click(stageTab(1));
    expect(screen.getByTestId("doppel-lifecycle-note").textContent).toContain(
      "Fixes on my own are off below, so I neither prepare nor push a fix here on my own.",
    );
  });

  it("keeps a grant the owner took back through a starting point, and says so", async () => {
    contextFor = () => context({ grants: { fix: "off" } });
    await open();
    expect(option("fix", "Never")).toBeChecked();
    expect(within(grant("fix")).getByTestId("doppel-setup-kept").textContent).toContain(
      "Get it ready would do this on my own, but it stays as you set it",
    );
    // Investigations were still at their default: proposed.
    expect(option("research", "On my own")).toBeChecked();
  });

  it("says when no installed agent can run a fix that cannot push", async () => {
    contextFor = () => context({ isolatedWorker: false });
    await open();
    expect(screen.getByTestId("doppel-setup-no-worker").textContent).toContain(
      "wait until one is installed",
    );
    await fireEvent.click(stageTab(1));
    expect(screen.getByTestId("doppel-lifecycle-note").textContent).toContain(
      "No installed agent can run a fix that cannot push",
    );
  });

  it("customizes each of the eight stages; merging is a deliberate choice per stage", async () => {
    await open();
    const levels = () =>
      screen.getAllByTestId("doppel-lifecycle-level").map((b) => b.getAttribute("data-level"));
    const offered: Record<string, (string | null)[]> = {};
    for (let i = 0; i < 8; i++) {
      await fireEvent.click(stageTab(i));
      offered[stages()[i]!.replace(/(Tell me|Get it ready|Handle it|Merge it)$/, "")] = levels();
    }
    expect(offered).toEqual({
      Plan: ["tell", "prepare"],
      Build: ["tell", "prepare", "handle", "merge"],
      Review: ["tell", "prepare"],
      Test: ["tell", "prepare", "handle", "merge"],
      Release: ["tell", "prepare", "handle"],
      Deploy: ["tell", "prepare"],
      Operate: ["tell", "prepare", "handle"],
      Maintain: ["tell", "prepare", "handle", "merge"],
    });

    // The merge range waits for Maintain at Merge it, and says what it does first.
    const range = grant("autoMergeDependabot") as HTMLFieldSetElement;
    expect(range.disabled).toBe(true);
    const disclosure = screen.getByTestId("doppel-setup-merge-disclosure").textContent ?? "";
    expect(disclosure).toContain("in one pull request");
    expect(disclosure).toContain("@dependabot rebase");
    expect(disclosure).toContain("re-run its failed GitHub Actions jobs once");
    await fireEvent.click(level("merge"));
    expect(stages()[7]).toBe("MaintainMerge it");
    expect((grant("autoMergeDependabot") as HTMLFieldSetElement).disabled).toBe(false);
    expect(preset("Get it ready")).toHaveAttribute("aria-checked", "false");
    expect(screen.getByTestId("doppel-setup-preset-note").textContent).toContain(
      "Your own level for each stage.",
    );
    await fireEvent.click(option("autoMergeDependabot", "Patch updates"));
    expect(option("autoMergeDependabot", "Patch updates")).toBeChecked();

    // Lowering Maintain again drops the range back to what is saved.
    await fireEvent.click(level("handle"));
    expect(range.disabled).toBe(true);
    expect(option("autoMergeDependabot", "None")).toBeChecked();
  });

  it("walks the stages with the arrow keys, keeping focus on the selected stage", async () => {
    await open();
    const rail = screen.getByRole("tablist", { name: "Stages of your work" });
    stageTab(0).focus();
    await fireEvent.keyDown(rail, { key: "ArrowRight" });
    expect(stageTab(1)).toHaveAttribute("aria-selected", "true");
    expect(document.activeElement).toBe(stageTab(1));
    await fireEvent.keyDown(rail, { key: "ArrowLeft" });
    expect(document.activeElement).toBe(stageTab(0));
  });

  it("renders the stages at once and reviews nothing on a backend without the setup", async () => {
    invoke.mockImplementation(async () => null);
    render(() => <DoppelLifecycleSetup />);
    expect(stages()).toHaveLength(8);
    expect((await screen.findByTestId("doppel-setup-load-failed")).textContent).toContain(
      "cannot read doppel's setup",
    );
    expect(reviewButton()).toBeDisabled();
    // The chat offers no Cancel: there is nothing to leave.
    expect(screen.queryByTestId("doppel-setup-cancel")).toBeNull();
  });
});

describe("<DoppelLifecycleSetup> cancelling", () => {
  it("grants nothing and starts nothing on Cancel or Back", async () => {
    const { onSaved, onCancel } = await open({ enable: true });
    await fireEvent.click(preset("Handle it"));
    await fireEvent.click(screen.getByTestId("doppel-setup-cancel"));
    expect(onCancel).toHaveBeenCalledOnce();

    await toReview();
    expect(document.activeElement).toBe(
      screen.getByRole("heading", { name: "Before anything changes" }),
    );
    await fireEvent.click(screen.getByTestId("doppel-setup-back"));
    // Back on the choice, with the draft kept and focus on Review.
    expect(stages()[1]).toBe("BuildHandle it");
    expect(document.activeElement).toBe(reviewButton());

    await toReview();
    await fireEvent.click(screen.getByTestId("doppel-setup-cancel"));
    expect(onCancel).toHaveBeenCalledTimes(2);
    expect(called("doppel_setup_apply")).toEqual([]);
    expect(called("doppel_set_enabled")).toEqual([]);
    expect(onSaved).not.toHaveBeenCalled();
  });
});

describe("<DoppelLifecycleSetup> the review", () => {
  it("reviews exactly the draft, and saves only it, with its revision, on Confirm", async () => {
    const { onSaved } = await open({ enable: true });
    await toReview();
    const [draft] = previewed();
    // The starting point, the switch, nothing the owner did not choose.
    expect(draft).toEqual({ scope: { kind: "global" }, preset: "get_it_ready", enable: true });
    expect(screen.getByTestId("doppel-review-scope").textContent).toContain(
      "Every project, and every project you add",
    );
    expect(screen.getByTestId("doppel-review-enable")).toBeTruthy();
    expect(changes()).toContain("Build: not set → Get it ready");
    expect(changes()).toContain("Deploy: not set → Tell me");
    expect(changes()).toContain(
      "Start investigations with a stronger agent: When you click → On my own",
    );
    expect(confirmButton().textContent).toBe("Switch on with these");
    // Work it would finish, and where it would ask.
    const example = screen.getByTestId("doppel-review-example").textContent ?? "";
    expect(example).toContain("I would finish:");
    expect(example).toContain("My fix is committed in a sandbox; pushing it waits for you.");
    expect(example).toContain("I would ask:");

    await fireEvent.click(confirmButton());
    await waitFor(() => expect(onSaved).toHaveBeenCalledOnce());
    expect(called("doppel_setup_apply")).toEqual([{ draft, revision: "rev-1" }]);
    const receipt = onSaved.mock.calls[0]![0];
    expect(receipt.unchanged).toBe(false);
    expect(receipt.changes.some((c) => c.field.kind === "enabled")).toBe(true);
    // The receipt says what was saved.
    const saved = screen.getByTestId("doppel-setup-saved");
    expect(saved.textContent).toContain("Saved:");
    expect(saved.textContent).toContain("Build: not set → Get it ready");
  });

  it("writes nothing for an unchanged review, and applies no starting point", async () => {
    contextFor = () =>
      context({ enabled: true, levels: HANDLED, grants: { research: "auto", fix: "auto" } });
    const { onSaved } = await open();
    // The saved levels, not the suggestion.
    expect(preset("Handle it")).toHaveAttribute("aria-checked", "true");
    await toReview();
    expect(previewed()[0]).toEqual({ scope: { kind: "global" } });
    expect(screen.getByTestId("doppel-review-unchanged")).toBeTruthy();
    expect(confirmButton().textContent).toBe("Keep these");
    await fireEvent.click(confirmButton());
    await waitFor(() => expect(onSaved).toHaveBeenCalledOnce());
    expect(onSaved.mock.calls[0]![0]).toEqual({
      scope: { kind: "global" },
      changes: [],
      budget: [],
      unchanged: true,
    });
    expect(called("doppel_setup_apply")).toEqual([]);
  });

  it("keeps a revoked grant through Handle it, and shows where restoring it widens", async () => {
    contextFor = () =>
      context({ enabled: true, levels: READY, grants: { research: "auto", fix: "off" } });
    const push = {
      stage: "build" as const,
      action: "push" as const,
      before: "unavailable" as const,
      after: "automatic" as const,
      reasons: [],
    };
    reviewOver = (draft) =>
      draft.grants?.fix
        ? { projects: [doppelProjectEffectFixture({ changed: [push], widened: [push] })] }
        : { projects: [doppelProjectEffectFixture()] };
    await open();
    await fireEvent.click(preset("Handle it"));
    expect(option("fix", "Never")).toBeChecked();
    await toReview();
    expect(previewed()[0]).toEqual({ scope: { kind: "global" }, preset: "handle_it" });
    expect(screen.getByTestId("doppel-review-kept").textContent).toContain(
      "Start fixes in an isolated worktree: stays Never. Handle it would do it on its own",
    );
    expect(screen.queryByTestId("doppel-review-widened")).toBeNull();
    await fireEvent.click(screen.getByTestId("doppel-setup-back"));

    // Restoring it is its own choice, and the review says what it brings back.
    await fireEvent.click(option("fix", "On my own"));
    await toReview();
    expect(previewed()[1]!.grants).toEqual({ fix: { set: "auto" } });
    expect(screen.queryByTestId("doppel-review-kept")).toBeNull();
    const line = screen
      .getAllByTestId("doppel-review-change")
      .find((c) => c.getAttribute("data-field") === "fix")!;
    expect(line).toHaveAttribute("data-direction", "raise");
    expect(within(line).getByTestId("doppel-review-restores").textContent).toContain(
      "You took this back before.",
    );
    expect(screen.getByTestId("doppel-review-widened").textContent).toContain(
      "raum: I would push my fixes and open their pull requests in Build on my own.",
    );
  });

  it("names who does the work, and what waits for an agent that cannot push", async () => {
    contextFor = () =>
      context({
        isolatedWorker: false,
        roles: [
          { role: "triage", harness: "claude-code", model: "claude-haiku-5-5", fallback: false },
          { role: "investigate", harness: "claude-code", model: null, fallback: false },
          { role: "fix", harness: null, model: null, fallback: false },
        ],
      });
    const view = doppelEffectiveViewFixture(
      READY,
      () => "unavailable",
      () => [{ code: "no_isolated_worker", by: "live", caps: "unavailable" }],
    );
    view.stages[1]!.decisions[2] = {
      action: "fix",
      verdict: "unavailable",
      reasons: [{ code: "no_isolated_worker", by: "live", caps: "unavailable" }],
      withWorker: "automatic",
    };
    reviewOver = () => ({ projects: [doppelProjectEffectFixture({ view })] });
    await open();
    await toReview();
    const roles = screen.getAllByTestId("doppel-review-role").map((r) => r.textContent ?? "");
    expect(roles[0]).toContain("Watching and the chat: Claude (claude-haiku-5-5)");
    expect(roles[2]).toContain("Fixes I start: no installed agent can run a fix that cannot push");
    expect(screen.getByTestId("doppel-review-waits").textContent).toContain(
      "once an agent that can run a fix that cannot push is installed",
    );
    expect(screen.getByTestId("doppel-review-limits").textContent).toContain(
      "no installed agent can run a fix that cannot push",
    );
  });

  it("marks a fallback worker as such", async () => {
    await open();
    await toReview();
    const fix = screen.getAllByTestId("doppel-review-role")[2]!;
    expect(fix.textContent).toContain("Fixes I start: Codex");
    expect(fix.textContent).toContain("fallback");
    expect(fix.textContent).toContain("cannot run a fix that cannot push");
  });

  it("shows what doppel does in each project, what holds it there and where that is set", async () => {
    const raumView = doppelEffectiveViewFixture(
      HANDLED,
      (_stage, action) =>
        action === "investigate"
          ? "automatic"
          : action === "merge_fix" || action === "merge_updates"
            ? "unavailable"
            : "owner",
      (stage, action) =>
        action === "fix" || action === "push"
          ? [{ code: "fix_ask", by: "project", caps: "owner" }]
          : action === "merge_updates"
            ? [{ code: "update_range_off", by: "repo", caps: "unavailable" }]
            : [{ code: "stage_below_merge", by: "global", caps: "unavailable", stage: stage! }],
    );
    reviewOver = () => ({
      projects: [
        doppelProjectEffectFixture({
          view: raumView,
          changed: [
            { stage: "build", action: "push", before: "unavailable", after: "owner", reasons: [] },
          ],
        }),
        doppelProjectEffectFixture({
          slug: "site",
          name: "site",
          view: { ...doppelEffectiveViewFixture(READY), paused: true },
        }),
      ],
    });
    await open();
    await toReview();
    const [raum, site] = screen.getAllByTestId("doppel-review-project");
    expect(raum).toHaveAttribute("open");
    const limits = within(raum!).getByTestId("doppel-review-limits").textContent ?? "";
    expect(limits).toContain("no update range is allowed (the repository's .raum.toml)");
    expect(limits).toContain("fixes wait for a click (this project's own setting)");
    // What a level says by itself is in the table, not among the limits.
    expect(limits).not.toContain("Merge it");
    const build = raum!.querySelector('tr[data-stage="build"]')!;
    expect(build.textContent).toContain("Handle it");
    const pushCell = build.querySelector('[data-action="push"]')!;
    expect(pushCell.textContent).toBe("asks you (was not at all)");
    expect(pushCell).toHaveAttribute("data-changed");
    expect(build.querySelector('[data-action="merge_fix"]')!.textContent).toBe("not at all");
    expect(build.querySelector('[data-action="investigate"]')!.textContent).toBe("on its own");
    expect(site!.textContent).toContain("paused: nothing runs here");
    expect(site!.textContent).toContain("no change here");
  });

  it("says when there are no projects yet", async () => {
    await open();
    await toReview();
    expect(screen.getByTestId("doppel-review-no-projects").textContent).toContain(
      "every project you add",
    );
  });
});

describe("<DoppelLifecycleSetup> cost and budget", () => {
  const DOLLARS = "Spending limit, rolling 24 hours";
  const PLAN = "Plan threshold";

  it("labels a zero dollar limit unlimited, and an API key spends dollars", async () => {
    paidWith("api");
    week = { days: 7, costMicros: 3_100_000, estimatedMicros: 0, unpricedRuns: 0 } as DoppelWeek;
    await open();
    await toReview();
    expect(screen.getByTestId("doppel-review-cost")).toHaveAttribute("data-billing", "api");
    expect(screen.getByTestId("doppel-disclaimer")).toBeTruthy();
    expect(screen.getByTestId("doppel-review-billing").textContent).toContain("costs dollars");
    await waitFor(() =>
      expect(screen.getByTestId("doppel-review-recent").textContent).toBe("Last 7 days: $3.10."),
    );
    expect(called("doppel_week")).toEqual([{ projectSlug: null }]);
    expect(screen.getByTestId("doppel-review-daily-limit").textContent).toContain("Unlimited");
    expect(screen.queryByRole("spinbutton", { name: PLAN })).toBeNull();
  });

  it("tells a plan threshold from a rolling 24-hour limit", async () => {
    paidWith("subscription");
    contextFor = () => context({ planUsedPercent: 40 });
    await open();
    await toReview();
    expect(screen.getByRole("spinbutton", { name: PLAN })).toHaveValue(85);
    expect(screen.getByTestId("doppel-review-plan-limit").textContent).toContain(
      "once your plan window is 85% used",
    );
    expect(screen.getByTestId("doppel-review-cost").textContent).toContain(
      "Your plan window is 40% used.",
    );
    expect(screen.queryByRole("spinbutton", { name: DOLLARS })).toBeNull();
    cleanup();

    __resetUsageStoreForTests();
    await open();
    await toReview();
    expect(screen.getByTestId("doppel-review-cost")).toHaveAttribute("data-billing", "unknown");
    expect(screen.getByRole("spinbutton", { name: PLAN })).toBeTruthy();
    expect(screen.getByRole("spinbutton", { name: DOLLARS })).toBeTruthy();
  });

  it("shows unknown prices as unknown", async () => {
    week = { days: 7, costMicros: 0, estimatedMicros: 0, unpricedRuns: 4 } as DoppelWeek;
    await open();
    await toReview();
    await waitFor(() =>
      expect(screen.getByTestId("doppel-review-recent").textContent).toContain("cost unknown"),
    );
  });

  const limits = () =>
    screen.queryAllByTestId("doppel-review-budget-change").map((c) => c.textContent ?? "");

  it("reviews a limit with the setup and saves it under the review that listed it", async () => {
    paidWith("api");
    contextFor = () => context({ enabled: true, levels: READY });
    const { onSaved } = await open();
    await toReview();
    expect(confirmButton().textContent).toBe("Keep these");
    const limit = screen.getByRole("spinbutton", { name: DOLLARS });
    // A negative limit is refused here, and nothing is reviewed for it.
    fireEvent.change(limit, { target: { value: "-1" } });
    expect(limit).toHaveValue(0);
    expect(previewed()).toHaveLength(1);

    fireEvent.change(limit, { target: { value: "5" } });
    await waitFor(() => expect(previewed()).toHaveLength(2));
    expect(previewed()[1]).toEqual({ scope: { kind: "global" }, dailyBudgetCents: 500 });
    await waitFor(() => expect(confirmButton()).not.toBeDisabled());
    // Listed apart from the settings: nothing else changes.
    expect(limits()).toEqual(["Spending limit, rolling 24 hours: no limit → $5.00"]);
    expect(changes()).toEqual([]);
    expect(confirmButton().textContent).toBe("Use these");

    await fireEvent.click(confirmButton());
    await waitFor(() => expect(onSaved).toHaveBeenCalledOnce());
    expect(called("doppel_setup_apply")).toEqual([
      { draft: { scope: { kind: "global" }, dailyBudgetCents: 500 }, revision: "rev-2" },
    ]);
    expect(onSaved.mock.calls[0]![0].budget).toEqual([
      { field: "dailyBudgetCents", from: 0, to: 500, direction: "lower" },
    ]);
    expect(screen.getByTestId("doppel-setup-saved").textContent).toContain(
      "Spending limit, rolling 24 hours: no limit → $5.00",
    );
  });

  it("keeps the review it had when the backend refuses a limit, and says why", async () => {
    paidWith("subscription");
    contextFor = () => context({ enabled: true, levels: READY });
    const answer = invoke.getMockImplementation()!;
    invoke.mockImplementation(async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "doppel_setup_preview" && (args.draft as DoppelSetupDraft).planCeilingPercent) {
        throw { kind: "out_of_bounds", field: "planCeilingPercent", min: 0, max: 50 };
      }
      return answer(cmd, args);
    });
    await open();
    await toReview();
    const plan = screen.getByRole("spinbutton", { name: PLAN });
    fireEvent.change(plan, { target: { value: "70" } });
    expect((await screen.findByTestId("doppel-setup-failed")).textContent).toBe(
      "Could not prepare the review. The plan threshold must be a whole percent between 0 and 50.",
    );
    // The review before it stands, with the threshold it showed.
    expect(screen.getByRole("spinbutton", { name: PLAN })).toHaveValue(85);
    await waitFor(() => expect(confirmButton()).not.toBeDisabled());
    expect(confirmButton().textContent).toBe("Keep these");
    // Going back and reviewing again asks for nothing that was refused.
    await fireEvent.click(screen.getByTestId("doppel-setup-back"));
    await toReview();
    expect(previewed().at(-1)).toEqual({ scope: { kind: "global" } });
  });

  it("leaves the limits to every project's settings when one project is set", async () => {
    contextFor = (slug) =>
      context(slug === null ? { levels: READY } : { project: slug, levels: READY });
    await open({ projectSlug: "raum" });
    await toReview();
    expect(screen.queryByRole("spinbutton", { name: PLAN })).toBeNull();
    expect(screen.getByTestId("doppel-review-budget-shared").textContent).toContain(
      "The budget is every project's",
    );
  });
});

describe("<DoppelLifecycleSetup> a change made meanwhile", () => {
  it("saves nothing from a stale review, and reviews the same choices again", async () => {
    let fix: "auto" | "ask" = "auto";
    contextFor = () => context({ enabled: true, levels: READY, grants: { research: "auto", fix } });
    applies = [{ kind: "stale" }];
    const { onSaved } = await open();
    await fireEvent.click(stageTab(1));
    await fireEvent.click(level("handle"));
    await toReview();
    // The owner took fixes back in the chat while this review was open.
    fix = "ask";
    await fireEvent.click(confirmButton());
    expect((await screen.findByTestId("doppel-setup-stale")).textContent).toContain(
      "Nothing was saved",
    );
    await waitFor(() => expect(previewed()).toHaveLength(2));
    await waitFor(() => expect(confirmButton()).not.toBeDisabled());
    expect(onSaved).not.toHaveBeenCalled();
    expect(called("doppel_setup_context")).toHaveLength(2);
    // Only the owner's own edit is asked again; the newer revocation stands.
    expect(previewed()[1]).toEqual({
      scope: { kind: "global" },
      stages: [{ stage: "build", to: { set: "handle" } }],
    });
    await fireEvent.click(confirmButton());
    await waitFor(() => expect(onSaved).toHaveBeenCalledOnce());
    expect(called("doppel_setup_apply").map((a) => a.revision)).toEqual(["rev-1", "rev-2"]);
  });

  it("says why a save failed and keeps the review", async () => {
    applies = [{ kind: "not_saved", message: "config.toml is read-only" }];
    const { onSaved } = await open();
    await toReview();
    await fireEvent.click(confirmButton());
    expect((await screen.findByTestId("doppel-setup-failed")).textContent).toBe(
      "Could not save. doppel could not save that: config.toml is read-only",
    );
    expect(screen.getByTestId("doppel-review-scope")).toBeTruthy();
    expect(onSaved).not.toHaveBeenCalled();
  });

  it("reviews nothing while a settings file does not read", async () => {
    invoke.mockImplementation(async (cmd: string) => {
      if (cmd === "doppel_setup_context") return context();
      if (cmd === "doppel_setup_preview") throw { kind: "unreadable", file: "repo" };
      return null;
    });
    await open();
    await fireEvent.click(reviewButton());
    expect((await screen.findByTestId("doppel-setup-failed")).textContent).toContain(
      "The repository's .raum.toml could not be read, so nothing was changed.",
    );
    expect(confirmButton()).toBeDisabled();
  });
});

describe("<DoppelLifecycleSetup> scope", () => {
  it("keeps a project's exception apart from every project's, one scope per save", async () => {
    await open({ projects: [{ slug: "raum", name: "raum" }] });
    const scope = await screen.findByRole("button", { name: /^Applies to/ });
    expect(scope).toHaveTextContent("All projects");
    await pickOption(scope, "raum");
    await waitFor(() =>
      expect(called("doppel_setup_context")).toEqual([
        { projectSlug: null },
        { projectSlug: "raum" },
      ]),
    );
    await waitFor(() => expect(reviewButton()).not.toBeDisabled());
    expect(screen.getByTestId("doppel-setup-preset-note").textContent).toContain(
      "sets every stage for this project only",
    );
    // Release follows every project's until set here.
    await fireEvent.click(stageTab(4));
    expect(level("inherit")).toHaveAttribute("aria-checked", "true");
    expect(level("inherit").textContent).toContain("now Get it ready");
    await fireEvent.click(level("handle"));
    await toReview();
    expect(previewed()[0]).toEqual({
      scope: { kind: "project", slug: "raum" },
      stages: [{ stage: "release", to: { set: "handle" } }],
    });
    expect(screen.getByTestId("doppel-review-scope").textContent).toContain("Only raum");
    expect(changes()).toEqual(["Release: Get it ready → Handle it"]);
  });

  it("lets a project's own setting follow every project's again", async () => {
    contextFor = (slug) =>
      slug === null
        ? context({ levels: READY })
        : context({
            project: slug,
            levels: READY,
            ownLevels: { build: "handle" },
            ownGrants: { fix: "off" },
          });
    await open({ projectSlug: "raum" });
    await fireEvent.click(stageTab(1));
    expect(level("handle")).toHaveAttribute("aria-checked", "true");
    expect(option("fix", "Never")).toBeChecked();
    await fireEvent.click(level("inherit"));
    await fireEvent.click(option("fix", /^Like every project \(When you click\)/));
    await toReview();
    expect(previewed()[0]).toEqual({
      scope: { kind: "project", slug: "raum" },
      stages: [{ stage: "build", to: "inherit" }],
      grants: { fix: "inherit" },
    });
    expect(changes()).toContain("Build: Handle it → Get it ready, like every project");
    expect(changes()).toContainEqual(
      expect.stringContaining(
        "Start fixes in an isolated worktree: Never → When you click, like every project",
      ),
    );
  });
});
