/**
 * doppel's setup beside the review: the starting points, the one draft the
 * owner's choices are (naming only what they chose), the grant rule a
 * starting point follows, and the words for what the backend answers in
 * codes.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke, Channel: class {} }));

import { DOPPEL_WORK_STAGES, type DoppelWeek } from "./doppel";
import type { DoppelBudgetChange, DoppelFieldChange } from "./doppelPolicy";
import {
  DOPPEL_REASON_TEXT,
  DOPPEL_SETUP_SUGGESTED,
  type DoppelSetupChoices,
  doppelBilling,
  doppelBudgetChangeWords,
  doppelBudgetFits,
  doppelChangeWords,
  doppelFitLevel,
  doppelGrantChanged,
  doppelGrantValue,
  doppelPresetKeeps,
  doppelPresetOf,
  doppelPresetRaises,
  doppelProjectLimits,
  doppelReasonText,
  doppelRecentCostWords,
  doppelSetupDraft,
  doppelSetupErrorWords,
  doppelShownLevels,
  doppelStageLevel,
  doppelStageNotes,
  doppelStartingChoices,
  loadDoppelSetupContext,
} from "./doppelSetup";
import {
  ALL_TELL,
  doppelPresetLevels,
  DEFAULT_GRANTS,
  doppelEffectiveViewFixture,
  doppelFakePreview,
  doppelSetupContextFixture as context,
} from "./doppelSetup.testkit";

beforeEach(() => invoke.mockReset());

const READY = doppelPresetLevels("get_it_ready");
const choices = (over: Partial<DoppelSetupChoices> = {}): DoppelSetupChoices => ({
  preset: null,
  stages: {},
  grants: {},
  budget: {},
  enable: false,
  ...over,
});

describe("starting points", () => {
  it("set levels only, as the backend's presets do: none merges, Deploy is only told", () => {
    expect(doppelPresetLevels("tell_me")).toEqual(ALL_TELL);
    expect(READY).toEqual({
      plan: "prepare",
      build: "prepare",
      review: "prepare",
      test: "prepare",
      release: "prepare",
      deploy: "tell",
      operate: "prepare",
      maintain: "prepare",
    });
    expect(doppelPresetLevels("handle_it")).toEqual({
      plan: "prepare",
      build: "handle",
      review: "prepare",
      test: "handle",
      release: "handle",
      deploy: "tell",
      operate: "handle",
      maintain: "handle",
    });
    for (const id of ["tell_me", "get_it_ready", "handle_it"] as const) {
      expect(Object.values(doppelPresetLevels(id))).not.toContain("merge");
    }
    expect(DOPPEL_SETUP_SUGGESTED).toBe("get_it_ready");
  });

  it("caps a level at what the stage takes, and recognises a starting point", () => {
    expect(doppelFitLevel("plan", "merge")).toBe("prepare");
    expect(doppelFitLevel("release", "merge")).toBe("handle");
    expect(doppelFitLevel("maintain", "merge")).toBe("merge");
    expect(doppelPresetOf(context(), READY)).toBe("get_it_ready");
    // Merge it where a stage cannot merge is still Handle it there.
    expect(
      doppelPresetOf(context(), { ...doppelPresetLevels("handle_it"), release: "merge" }),
    ).toBe("handle_it");
    expect(doppelPresetOf(context(), { ...READY, build: "merge" })).toBeNull();
  });
});

describe("the draft", () => {
  it("of a first setup is the suggested starting point and the enable, nothing else", () => {
    const ctx = context();
    const start = doppelStartingChoices(ctx, true);
    expect(start.preset).toBe("get_it_ready");
    expect(doppelSetupDraft(ctx, start)).toEqual({
      scope: { kind: "global" },
      preset: "get_it_ready",
      enable: true,
    });
    // Its stages show the starting point.
    expect(doppelShownLevels(ctx, start)).toEqual(READY);
  });

  it("names a stage set by hand after the starting point, and only grants chosen here", () => {
    const ctx = context();
    const draft = doppelSetupDraft(
      ctx,
      choices({
        preset: "handle_it",
        stages: { maintain: { set: "merge" } },
        grants: { observe: { set: "auto" } },
      }),
    );
    expect(draft).toEqual({
      scope: { kind: "global" },
      preset: "handle_it",
      stages: [{ stage: "maintain", to: { set: "merge" } }],
      grants: { observe: { set: "auto" } },
    });
  });

  it("starts from what is saved once the setup ran: nothing changed is nothing named", () => {
    const ctx = context({ enabled: true, levels: READY });
    const start = doppelStartingChoices(ctx, true);
    expect(start.preset).toBeNull();
    // Already on: the enable is not asked for again.
    expect(doppelSetupDraft(ctx, start)).toEqual({ scope: { kind: "global" } });
    expect(doppelShownLevels(ctx, start)).toEqual(READY);
  });

  it("asks for the switch and the budget only for every project", () => {
    const ctx = context({ project: "raum", levels: READY });
    const draft = doppelSetupDraft(
      ctx,
      choices({
        enable: true,
        budget: { dailyBudgetCents: 500 },
        stages: { build: "inherit" },
        grants: { fix: "inherit" },
      }),
    );
    expect(draft).toEqual({
      scope: { kind: "project", slug: "raum" },
      stages: [{ stage: "build", to: "inherit" }],
      grants: { fix: "inherit" },
    });
  });

  it("names a limit only where it differs from the saved one, and the review lists it apart", () => {
    const ctx = context({ levels: READY, budget: { planCeilingPercent: 85 } });
    const draft = doppelSetupDraft(
      ctx,
      choices({ budget: { planCeilingPercent: 85, dailyBudgetCents: 300 } }),
    );
    expect(draft).toEqual({ scope: { kind: "global" }, dailyBudgetCents: 300 });
    const review = doppelFakePreview(ctx, draft);
    expect(review.changes).toEqual([]);
    expect(review.budget).toEqual([
      // From no limit to $3: doppel may spend less.
      { field: "dailyBudgetCents", from: 0, to: 300, direction: "lower" },
    ]);
    expect(review.unchanged).toBe(false);
  });

  it("takes only whole limits within the backend's bounds", () => {
    expect(doppelBudgetFits("planCeilingPercent", 100)).toBe(true);
    expect(doppelBudgetFits("planCeilingPercent", 101)).toBe(false);
    expect(doppelBudgetFits("planCeilingPercent", 70.5)).toBe(false);
    expect(doppelBudgetFits("planCeilingPercent", Number.NaN)).toBe(false);
    expect(doppelBudgetFits("dailyBudgetCents", 0)).toBe(true);
    expect(doppelBudgetFits("dailyBudgetCents", -1)).toBe(false);
    expect(doppelBudgetFits("dailyBudgetCents", 4_294_967_296)).toBe(false);
  });
});

describe("what a starting point does with the grants", () => {
  it("raises investigations and fixes only on a first setup and only from their default", () => {
    const first = context();
    const ready = choices({ preset: "get_it_ready" });
    expect(doppelPresetRaises(first, ready, "research")).toBe(true);
    expect(doppelPresetRaises(first, ready, "fix")).toBe(true);
    expect(doppelPresetRaises(first, ready, "observe")).toBe(false);
    expect(doppelGrantValue(first, ready, "fix")).toBe("auto");
    expect(doppelGrantChanged(first, ready, "fix")).toBe(true);
    // Tell me needs neither.
    const tell = choices({ preset: "tell_me" });
    expect(doppelPresetRaises(first, tell, "research")).toBe(false);
    expect(doppelPresetKeeps(first, tell, "research")).toBe(false);
    // The backend's review says the same.
    const preview = doppelFakePreview(first, doppelSetupDraft(first, ready));
    expect(preview.changes.map((c) => c.field.kind)).toContain("research");
    expect(preview.kept).toEqual([]);
  });

  it("keeps a grant the owner took back, until they restore it here", () => {
    const revoked = context({ grants: { fix: "off" } });
    const ready = choices({ preset: "get_it_ready" });
    expect(doppelPresetRaises(revoked, ready, "fix")).toBe(false);
    expect(doppelPresetKeeps(revoked, ready, "fix")).toBe(true);
    expect(doppelGrantValue(revoked, ready, "fix")).toBe("off");
    expect(doppelFakePreview(revoked, doppelSetupDraft(revoked, ready)).kept).toEqual([
      { kind: "fix" },
    ]);
    // Chosen here: restored on purpose, and not kept.
    const restored = choices({ preset: "get_it_ready", grants: { fix: { set: "auto" } } });
    expect(doppelPresetKeeps(revoked, restored, "fix")).toBe(false);
    expect(doppelGrantValue(revoked, restored, "fix")).toBe("auto");
  });

  it("raises nothing once the setup ran", () => {
    const ran = context({ levels: ALL_TELL });
    const ready = choices({ preset: "get_it_ready" });
    expect(doppelPresetRaises(ran, ready, "research")).toBe(false);
    expect(doppelPresetKeeps(ran, ready, "research")).toBe(true);
    expect(doppelGrantChanged(ran, ready, "research")).toBe(false);
  });
});

describe("a project's own exceptions", () => {
  it("show what the project follows, and what it sets itself", () => {
    const ctx = context({
      project: "raum",
      levels: READY,
      grants: { research: "auto" },
      ownLevels: { build: "handle" },
      ownGrants: { fix: "off" },
    });
    const none = choices();
    expect(doppelStageLevel(ctx, none, "build")).toBe("handle");
    expect(doppelStageLevel(ctx, none, "test")).toBe("prepare");
    expect(doppelGrantValue(ctx, none, "research")).toBe("auto");
    expect(doppelGrantValue(ctx, none, "fix")).toBe("off");
    // Following every project's again shows every project's.
    const back = choices({ stages: { build: "inherit" }, grants: { fix: "inherit" } });
    expect(doppelStageLevel(ctx, back, "build")).toBe("prepare");
    expect(doppelGrantValue(ctx, back, "fix")).toBe(DEFAULT_GRANTS.fix);
    expect(doppelGrantChanged(ctx, back, "fix")).toBe(true);
    expect(doppelGrantChanged(ctx, none, "fix")).toBe(false);
  });
});

describe("hints while choosing", () => {
  it("say where the grants or the installed agents hold a level back", () => {
    const held = { ...DEFAULT_GRANTS };
    expect(doppelStageNotes("build", "tell", held, true)).toEqual([]);
    const notes = doppelStageNotes("build", "handle", held, true);
    expect(notes[0]).toContain("investigate only when you click");
    expect(notes[1]).toContain("neither prepare nor push a fix here on my own");
    const free = { ...DEFAULT_GRANTS, research: "auto", fix: "auto" } as const;
    expect(doppelStageNotes("build", "handle", free, true)).toEqual([]);
    expect(doppelStageNotes("build", "handle", free, false)).toEqual([
      "No installed agent can run a fix that cannot push, so I start no fix here on my own until one is.",
    ]);
    expect(doppelStageNotes("maintain", "merge", free, true)).toEqual([
      "Dependabot updates stay yours until you choose below which ones I may merge.",
    ]);
  });
});

describe("the review", () => {
  it("says each limit that changes, zero as no limit", () => {
    const change = (over: Partial<DoppelBudgetChange>): DoppelBudgetChange => ({
      field: "planCeilingPercent",
      from: 85,
      to: 70,
      direction: "lower",
      ...over,
    });
    expect(doppelBudgetChangeWords(change({}))).toBe("Plan threshold: 85% → 70%");
    expect(doppelBudgetChangeWords(change({ to: 0, direction: "raise" }))).toBe(
      "Plan threshold: 85% → none",
    );
    expect(doppelBudgetChangeWords(change({ field: "dailyBudgetCents", from: 0, to: 250 }))).toBe(
      "Spending limit, rolling 24 hours: no limit → $2.50",
    );
  });

  it("says each change from what is in force before to after", () => {
    const change = (over: Partial<DoppelFieldChange>): DoppelFieldChange => ({
      field: { kind: "stage", stage: "build" },
      before: { own: null, effective: null },
      after: { own: "prepare", effective: "prepare" },
      direction: "raise",
      ...over,
    });
    const global = { kind: "global" } as const;
    const project = { kind: "project", slug: "raum" } as const;
    expect(doppelChangeWords(change({}), global)).toBe("Build: not set → Get it ready");
    expect(
      doppelChangeWords(
        change({
          field: { kind: "fix" },
          before: { own: "off", effective: "off" },
          after: { own: "auto", effective: "auto" },
        }),
        global,
      ),
    ).toBe("Start fixes in an isolated worktree: Never → On my own");
    expect(
      doppelChangeWords(
        change({
          before: { own: "handle", effective: "handle" },
          after: { own: null, effective: "prepare" },
          direction: "lower",
        }),
        project,
      ),
    ).toBe("Build: Handle it → Get it ready, like every project");
    expect(
      doppelChangeWords(
        change({
          before: { own: null, effective: "prepare" },
          after: { own: "prepare", effective: "prepare" },
          direction: "same",
        }),
        project,
      ),
    ).toBe("Build: stays Get it ready, now set for this project");
  });

  it("names what holds a project back beyond its levels, each once", () => {
    const view = doppelEffectiveViewFixture(
      READY,
      (_, action) => (action === "investigate" ? "automatic" : "owner"),
      (stage, action) => [
        { code: "stage_below_handle", by: "global", caps: "owner", stage: stage ?? undefined },
        ...(action === "fix"
          ? [{ code: "fix_ask" as const, by: "project" as const, caps: "owner" as const }]
          : []),
        ...(action === "merge_updates"
          ? [
              {
                code: "update_range_off" as const,
                by: "repo" as const,
                caps: "unavailable" as const,
              },
            ]
          : []),
      ],
    );
    expect(doppelProjectLimits(view).map(doppelReasonText)).toEqual([
      "no update range is allowed (the repository's .raum.toml)",
      "fixes wait for a click (this project's own setting)",
    ]);
  });

  it("words every reason code, and leaves the source out where it is no file", () => {
    expect(Object.keys(DOPPEL_REASON_TEXT)).toHaveLength(38);
    expect(doppelReasonText({ code: "budget_spent", by: "live", caps: "deferred" })).toBe(
      "today's budget is spent",
    );
    expect(doppelReasonText({ code: "fix_ask", by: "global", caps: "owner" })).toBe(
      "fixes wait for a click (every project's setting)",
    );
  });

  it("words the backend's refusals, and passes anything else through", () => {
    expect(doppelSetupErrorWords({ kind: "stale" })).toBe(
      "Your settings changed since this review. Nothing was saved.",
    );
    expect(doppelSetupErrorWords({ kind: "unreadable", file: "repo" })).toContain(
      "The repository's .raum.toml could not be read",
    );
    expect(doppelSetupErrorWords({ kind: "not_saved", message: "disk full" })).toBe(
      "doppel could not save that: disk full",
    );
    expect(doppelSetupErrorWords({ kind: "incomplete_setup" })).toContain("sets every stage");
    expect(doppelSetupErrorWords({ kind: "budget_is_global" })).toContain("for all projects");
    expect(
      doppelSetupErrorWords({
        kind: "out_of_bounds",
        field: "planCeilingPercent",
        min: 0,
        max: 100,
      }),
    ).toBe("The plan threshold must be a whole percent between 0 and 100.");
    expect(
      doppelSetupErrorWords({ kind: "out_of_bounds", field: "dailyBudgetCents", min: 0, max: 500 }),
    ).toBe("The spending limit must be between $0.00 and $5.00, in whole cents.");
    expect(doppelSetupErrorWords("config.toml is read-only")).toBe("config.toml is read-only");
    expect(doppelSetupErrorWords(new Error("gone"))).toBe("gone");
  });
});

describe("cost", () => {
  const week = (over: Partial<DoppelWeek>): DoppelWeek =>
    ({
      days: 7,
      costMicros: 0,
      estimatedMicros: 0,
      unpricedRuns: 0,
      ...over,
    }) as DoppelWeek;

  it("says what the last days cost, what is estimated and what is unknown", () => {
    expect(doppelRecentCostWords(null)).toBe("Recent cost unknown: it could not be read.");
    expect(doppelRecentCostWords(week({}))).toBe("Last 7 days: nothing spent.");
    expect(doppelRecentCostWords(week({ costMicros: 3_100_000 }))).toBe("Last 7 days: $3.10.");
    expect(
      doppelRecentCostWords(
        week({ days: 3, costMicros: 3_100_000, estimatedMicros: 1_000_000, unpricedRuns: 2 }),
      ),
    ).toBe("Last 3 days: $3.10 (about $1.00 of it estimated, 2 runs at an unknown price).");
    expect(doppelRecentCostWords(week({ unpricedRuns: 1 }))).toBe(
      "Last 7 days: cost unknown, no run could be priced.",
    );
  });

  it("reads how the harness is paid for from the usage report", () => {
    expect(doppelBilling("claude-code", { mode: "subscription", source: "t" })).toBe("plan");
    expect(doppelBilling("codex", { mode: "api", source: "t" })).toBe("api");
    expect(doppelBilling("claude-code", undefined)).toBe("unknown");
    expect(doppelBilling("opencode", undefined)).toBe("api");
  });
});

describe("IPC", () => {
  it("reads one scope's context", async () => {
    invoke.mockResolvedValue(context());
    await loadDoppelSetupContext(null);
    await loadDoppelSetupContext("raum");
    expect(invoke.mock.calls).toEqual([
      ["doppel_setup_context", { projectSlug: null }],
      ["doppel_setup_context", { projectSlug: "raum" }],
    ]);
  });

  it("lists every stage in the context, in order", () => {
    const stages = context()
      .fields.filter((f) => f.field.kind === "stage")
      .map((f) => (f.field as { stage: string }).stage);
    expect(stages).toEqual([...DOPPEL_WORK_STAGES]);
  });
});
