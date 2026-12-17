/**
 * Settings → doppel: the switch and what it costs, the harness it runs on,
 * how that harness is paid for (read from the usage report, never asked), and
 * the budget in those terms. Nothing about pacing is set here any more; the
 * rest is told to doppel in the chat. Before the setup ever ran, switching
 * doppel on goes through the setup's reviewed save.
 */
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import {
  DOPPEL_USAGE_DISCLAIMER,
  type DoppelLifecycle,
  type DoppelPreferences,
  __resetDoppelForTests,
  finishDoppelReset,
  __setDoppelViewForTests,
} from "../../lib/doppel";
import { doppelViewFixture as view } from "../../lib/doppel.testkit";
import type { DoppelSetupDraft, DoppelSetupReceipt } from "../../lib/doppelPolicy";
import type { DoppelSetupContext } from "../../lib/doppelSetup";
import {
  doppelFakePreview,
  doppelSetupContextFixture as context,
  doppelPresetLevels,
} from "../../lib/doppelSetup.testkit";
import type { BillingInfo, UsageKind, UsageReport } from "../../lib/usage";
import { harness as harnessUsage, report } from "../../lib/usage.fixtures";
import { __resetUsageStoreForTests } from "../../stores/usageStore";
import { optionLabels, pickOption } from "../ui/select.testkit";
import { SettingsModal } from "./index";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke, Channel: class {} }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));

const defaults: DoppelPreferences = {
  enabled: false,
  research: "ask",
  fix: "ask",
  observe: "ask",
  auto_merge_dependabot: "off",
  heartbeat_minutes: 42,
  daily_run_cap: 96,
  daily_strong_cap: 6,
  daily_scout_cap: 12,
  plan_ceiling_percent: 85,
  daily_budget_cents: 0,
  banners: true,
};

let preferences: DoppelPreferences;
/** What the usage report says; `null` is a backend that reports nothing. */
let usage: UsageReport | null;
/** The saved levels, in the preferences once the setup ran; `null` before. */
let lifecycle: DoppelLifecycle | null;
/** The usage report says `kind` is paid for this way. */
const paidWith = (kind: UsageKind, mode: BillingInfo["mode"], plan?: string) => {
  usage = report([harnessUsage(kind, { billing: { mode, plan, source: "test" } })]);
};
/** What the setup starts from: what the preferences hold. */
const saved = (): DoppelSetupContext =>
  context({
    enabled: preferences.enabled,
    levels: lifecycle,
    grants: {
      research: preferences.research,
      fix: preferences.fix,
      observe: preferences.observe,
      autoMergeDependabot: preferences.auto_merge_dependabot,
    },
    budget: {
      planCeilingPercent: preferences.plan_ceiling_percent,
      dailyBudgetCents: preferences.daily_budget_cents,
    },
  });
beforeEach(() => {
  preferences = { ...defaults };
  usage = null;
  lifecycle = null;
  invoke.mockReset().mockImplementation(async (cmd: string, args) => {
    if (cmd === "config_get") return {};
    // The whole `[doppel]` table: the levels are there once the setup ran.
    if (cmd === "doppel_get_preferences") {
      return lifecycle ? { ...preferences, lifecycle } : { ...preferences };
    }
    if (cmd === "doppel_set_enabled") preferences.enabled = args.enabled;
    if (cmd === "doppel_configure") {
      const { harness, ...rest } = args.patch;
      Object.assign(preferences, rest);
      // "auto" unpins it, as the backend stores it.
      if (harness !== undefined) preferences.harness = harness === "auto" ? null : harness;
    }
    if (cmd === "usage_report") return usage;
    if (cmd === "doppel_setup_context") return saved();
    if (cmd === "doppel_setup_preview") return doppelFakePreview(saved(), args.draft);
    if (cmd === "doppel_setup_apply") {
      const draft = args.draft as DoppelSetupDraft;
      const p = doppelFakePreview(saved(), draft);
      if (draft.enable) preferences.enabled = true;
      if (draft.preset) lifecycle = doppelPresetLevels(draft.preset);
      return {
        scope: p.scope,
        changes: p.changes,
        budget: p.budget,
        unchanged: p.unchanged,
      } satisfies DoppelSetupReceipt;
    }
    return null;
  });
});

afterEach(() => {
  cleanup();
  __resetDoppelForTests();
  __resetUsageStoreForTests();
});

const HARNESS = "Harness doppel runs on";
// A select is named by its label and the value it shows.
const harnessPicker = () => screen.findByRole("button", { name: new RegExp(`^${HARNESS}`) });
const billing = () => screen.getByTestId("doppel-budget");
const PLAN_SHARE = "Plan limit";
const DOLLARS = "Daily budget";
const configured = () => invoke.mock.calls.filter((c) => c[0] === "doppel_configure");
const called = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);
const open = () => render(() => <SettingsModal open initialSection="doppel" onClose={() => {}} />);

it("offers the global controls in Settings even with doppel off and no project selected", async () => {
  render(() => <SettingsModal open onClose={() => {}} />);
  fireEvent.click(await screen.findByRole("button", { name: "doppel" }));

  const enabled = await screen.findByRole("switch", { name: /Enable doppel/ });
  expect(enabled).toHaveAttribute("aria-checked", "false");
  // The page is headed by doppel's face, not its name.
  const heading = screen.getByRole("heading", { level: 2, name: "doppel" });
  expect(heading.querySelector('[data-testid="doppel-figure"]')).toBeTruthy();
  expect(heading.textContent).toBe("");
  lifecycle = doppelPresetLevels("get_it_ready");
  cleanup();
  render(() => <SettingsModal open initialSection="doppel" onClose={() => {}} />);
  // The switch shows once the preferences are read, and they tell that the
  // setup ran: it switches at once, without a setup.
  const again = await screen.findByRole("switch", { name: /Enable doppel/ });
  fireEvent.click(again);
  await waitFor(() => expect(again).not.toBeDisabled());
  expect(again).toHaveAttribute("aria-checked", "true");
  expect(invoke).toHaveBeenCalledWith("doppel_set_enabled", { enabled: true });
  expect(screen.queryByTestId("doppel-settings-setup")).toBeNull();

  const harness = await harnessPicker();
  expect(harness).toHaveTextContent("Same as the project");
  await pickOption(harness, "Codex");
  await waitFor(() => expect(harness).not.toBeDisabled());
  expect(invoke).toHaveBeenCalledWith("doppel_configure", { patch: { harness: "codex" } });

  fireEvent.click(screen.getByRole("button", { name: "Appearance" }));
  fireEvent.click(screen.getByRole("button", { name: "doppel" }));
  expect(await harnessPicker()).toHaveTextContent("Codex");
});

it("offers every harness doppel can run on, and unpins it again with the project's", async () => {
  preferences.harness = "opencode";
  open();
  const harness = await harnessPicker();
  expect(await optionLabels(harness)).toEqual([
    "Same as the project",
    "Claude",
    "Codex",
    "OpenCode",
  ]);
  // The harness picked shows with its icon; "same as the project" has none.
  expect(harness).toHaveTextContent("OpenCode");
  expect(harness.querySelectorAll("svg")).toHaveLength(2);

  await pickOption(harness, "Same as the project");
  await waitFor(() => expect(harness).not.toBeDisabled());
  expect(configured()).toEqual([["doppel_configure", { patch: { harness: "auto" } }]]);
  expect(harness).toHaveTextContent("Same as the project");
  expect(preferences.harness).toBeNull();
});

it("restores the saved value if doppel settings fail to save", async () => {
  open();
  const harness = await harnessPicker();
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("usage_report", expect.anything()));
  invoke.mockRejectedValueOnce("Could not write config.toml");
  await pickOption(harness, "Claude");

  expect(await screen.findByRole("alert")).toHaveTextContent("Could not save doppel settings");
  expect(harness).toHaveTextContent("Same as the project");
  expect(harness).not.toBeDisabled();
});

it("says what switching doppel on costs, right under the switch", async () => {
  open();
  const note = await screen.findByTestId("doppel-disclaimer");
  expect(note.textContent).toBe(DOPPEL_USAGE_DISCLAIMER);
  const enabled = screen.getByRole("switch", { name: /Enable doppel/ });
  expect(enabled.compareDocumentPosition(note) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
});

it("switches urgent desktop notifications", async () => {
  open();
  const banners = await screen.findByRole("switch", { name: /urgent desktop notifications/i });
  expect(banners).toHaveAttribute("aria-checked", "true");
  fireEvent.click(banners);
  await waitFor(() => expect(banners).not.toBeDisabled());
  expect(invoke).toHaveBeenCalledWith("doppel_configure", { patch: { banners: false } });
  expect(banners).toHaveAttribute("aria-checked", "false");
});

it("sets nothing but the switch, the harness and the budget, and explains nothing", async () => {
  open();
  const budget = await screen.findByTestId("doppel-budget");
  const page = budget.closest<HTMLElement>(".settings-page-content")!;
  // The only numbers on the page are the budget, in both units while raum
  // has not found out how the harness is paid for.
  expect(
    within(page)
      .getAllByRole("spinbutton")
      .map((s) => s.getAttribute("aria-label")),
  ).toEqual([PLAN_SHARE, DOLLARS]);
  expect(screen.queryByText("What doppel may do")).toBeNull();
  expect(screen.queryByRole("button", { name: /Merge Dependabot/ })).toBeNull();
  // How it is paid for is found out, not asked or shown; how doppel paces
  // itself and what to tell it in the chat is not explained here.
  expect(page.textContent).not.toContain("You pay for it with");
  expect(page.textContent).not.toContain("paces itself");
  expect(screen.queryByTestId("doppel-settings-chat")).toBeNull();
});

it("counts the budget as a share of the plan on a subscription, read from the harness", async () => {
  paidWith("claude-code", "subscription", "Max 20x");
  __setDoppelViewForTests(view({ harness: "claude-code", planUsedPercent: 40 }));
  open();
  const ceiling = await screen.findByRole("spinbutton", { name: PLAN_SHARE });
  await waitFor(() => expect(billing()).toHaveAttribute("data-billing", "plan"));
  expect(screen.queryByRole("spinbutton", { name: DOLLARS })).toBeNull();

  expect(ceiling).toHaveValue(85);
  fireEvent.change(ceiling, { target: { value: "70" } });
  await waitFor(() => expect(ceiling).not.toBeDisabled());
  expect(configured()).toEqual([["doppel_configure", { patch: { plan_ceiling_percent: 70 } }]]);
  expect(ceiling).toHaveValue(70);
});

it("follows the harness doppel is pinned to, not the one the project uses", async () => {
  usage = report([
    harnessUsage("claude-code", { billing: { mode: "subscription", source: "test" } }),
    harnessUsage("codex", { billing: { mode: "api", source: "test" } }),
  ]);
  preferences.harness = "codex";
  __setDoppelViewForTests(view({ harness: "claude-code" }));
  open();
  await screen.findByRole("spinbutton", { name: DOLLARS });
  await waitFor(() => expect(billing()).toHaveAttribute("data-billing", "api"));
  expect(screen.queryByRole("spinbutton", { name: PLAN_SHARE })).toBeNull();
});

it("offers both budgets when raum cannot tell how the harness is paid for", async () => {
  __setDoppelViewForTests(view({ harness: "claude-code" }));
  open();
  await screen.findByRole("spinbutton", { name: PLAN_SHARE });
  expect(screen.getByRole("spinbutton", { name: DOLLARS })).toHaveValue(0);
  expect(billing()).toHaveAttribute("data-billing", "unknown");
});

it("counts OpenCode in dollars: it records each message's cost itself", async () => {
  preferences.harness = "opencode";
  open();
  await screen.findByRole("spinbutton", { name: DOLLARS });
  expect(billing()).toHaveAttribute("data-billing", "api");
  expect(screen.queryByRole("spinbutton", { name: PLAN_SHARE })).toBeNull();
});

it("refuses a share above 100 or below 0 and keeps the saved one", async () => {
  open();
  const ceiling = await screen.findByRole("spinbutton", { name: PLAN_SHARE });
  fireEvent.change(ceiling, { target: { value: "120" } });
  expect(ceiling).toHaveValue(85);
  fireEvent.change(ceiling, { target: { value: "-5" } });
  expect(ceiling).toHaveValue(85);
  expect(configured()).toEqual([]);
});

it("counts the budget in dollars with an API key, and saves it in cents", async () => {
  paidWith("claude-code", "api");
  preferences.harness = "claude-code";
  preferences.daily_budget_cents = 500;
  open();
  const budget = await screen.findByRole("spinbutton", { name: DOLLARS });
  await waitFor(() =>
    expect(screen.getByTestId("doppel-budget")).toHaveAttribute("data-billing", "api"),
  );
  expect(screen.queryByRole("spinbutton", { name: PLAN_SHARE })).toBeNull();
  expect(budget).toHaveValue(5);

  fireEvent.change(budget, { target: { value: "2.50" } });
  await waitFor(() => expect(budget).not.toBeDisabled());
  expect(invoke).toHaveBeenCalledWith("doppel_configure", { patch: { daily_budget_cents: 250 } });
  expect(budget).toHaveValue(2.5);

  // 19.99 × 100 is 1998.9999… in floating point: rounded, not cut off.
  fireEvent.change(budget, { target: { value: "19.99" } });
  await waitFor(() => expect(preferences.daily_budget_cents).toBe(1999));

  // 0 dollars is no limit; the field stays, it is still an API key.
  await waitFor(() => expect(budget).not.toBeDisabled());
  fireEvent.change(budget, { target: { value: "0" } });
  await waitFor(() => expect(preferences.daily_budget_cents).toBe(0));
  expect(screen.getByRole("spinbutton", { name: DOLLARS })).toBeTruthy();
});

it("keeps a dollar budget that is set in sight on a subscription, until it is cleared", async () => {
  paidWith("claude-code", "subscription");
  preferences.harness = "claude-code";
  preferences.daily_budget_cents = 500;
  open();
  const budget = await screen.findByRole("spinbutton", { name: DOLLARS });
  await waitFor(() => expect(billing()).toHaveAttribute("data-billing", "plan"));
  expect(screen.getByRole("spinbutton", { name: PLAN_SHARE })).toHaveValue(85);
  expect(budget).toHaveValue(5);

  fireEvent.change(budget, { target: { value: "0" } });
  await waitFor(() => expect(preferences.daily_budget_cents).toBe(0));
  await waitFor(() => expect(screen.queryByRole("spinbutton", { name: DOLLARS })).toBeNull());
  expect(configured()).toEqual([["doppel_configure", { patch: { daily_budget_cents: 0 } }]]);
});

it("refuses a negative budget and keeps the saved one", async () => {
  preferences.daily_budget_cents = 300;
  open();
  const budget = await screen.findByRole("spinbutton", { name: DOLLARS });
  fireEvent.change(budget, { target: { value: "-1" } });
  expect(budget).toHaveValue(3);
  expect(configured()).toEqual([]);
});

it("counts a dollar budget on Codex like on every harness: no note says it cannot", async () => {
  preferences.daily_budget_cents = 500;
  preferences.harness = "codex";
  open();
  const budget = await screen.findByTestId("doppel-budget");
  expect(screen.getByRole("spinbutton", { name: DOLLARS })).toHaveValue(5);
  expect(budget.querySelector('[role="note"]')).toBeNull();
});

it("shows every project's last 7 days under the budget, and nothing when it cannot be read", async () => {
  const week = {
    sinceMs: 0,
    days: 7,
    costMicros: 3_100_000,
    estimatedMicros: 0,
    unpricedRuns: 0,
    looks: 40,
    emptyLooks: 30,
    failedRuns: 0,
    cards: 9,
    closedByDoppel: 0,
    investigations: 1,
    fixesStarted: 0,
    prsMerged: 0,
    acted: 5,
    turnedDown: 0,
    wrong: 0,
    inputTokens: 1000,
    outputTokens: 100,
  };
  const answer = invoke.getMockImplementation()!;
  invoke.mockImplementation(async (cmd: string, args) =>
    cmd === "doppel_week" ? week : answer(cmd, args),
  );
  open();
  const total = await screen.findByTestId("doppel-week-total");
  expect(total.textContent).toBe("Last 7 days, all projects: $3.10 · 9 cards: 5 acted on");
  expect(screen.getByTestId("doppel-budget").contains(total)).toBe(true);
  expect(invoke).toHaveBeenCalledWith("doppel_week", { projectSlug: null });
  cleanup();

  invoke.mockImplementation(async (cmd: string, args) => {
    if (cmd === "doppel_week") throw new Error("no service");
    return answer(cmd, args);
  });
  open();
  await screen.findByTestId("doppel-budget");
  expect(screen.queryByTestId("doppel-week-total")).toBeNull();
});

it("switches doppel on the first time only through a confirmed setup", async () => {
  open();
  // The preferences hold no levels: the setup never ran. The switch shows
  // only once they are read, so a click can never beat that answer.
  const enabled = await screen.findByRole("switch", { name: /Enable doppel/ });
  fireEvent.click(enabled);
  // A draft: the setup opens, and nothing is written.
  const panel = await screen.findByTestId("doppel-settings-setup");
  expect(enabled).toHaveAttribute("aria-checked", "true");
  expect(enabled.textContent).toContain("Confirm the setup below to switch it on");
  expect(called("doppel_set_enabled")).toEqual([]);
  // The first enable is for every project: no scope to pick.
  expect(within(panel).queryByRole("button", { name: /^Applies to/ })).toBeNull();

  // Cancel leaves it off.
  fireEvent.click(within(panel).getByTestId("doppel-setup-cancel"));
  await waitFor(() => expect(screen.queryByTestId("doppel-settings-setup")).toBeNull());
  expect(enabled).toHaveAttribute("aria-checked", "false");
  expect(called("doppel_setup_apply")).toEqual([]);

  // Confirming the review switches it on, with the setup.
  fireEvent.click(enabled);
  const review = await screen.findByTestId("doppel-lifecycle-review");
  await waitFor(() => expect(review).not.toBeDisabled());
  fireEvent.click(review);
  const confirm = await screen.findByTestId("doppel-setup-confirm");
  await waitFor(() => expect(confirm).not.toBeDisabled());
  expect(confirm.textContent).toBe("Switch on with these");
  fireEvent.click(confirm);
  await waitFor(() => expect(screen.queryByTestId("doppel-settings-setup")).toBeNull());
  await waitFor(() => expect(enabled).toHaveAttribute("aria-checked", "true"));
  // One reviewed save, under its revision, switched it on with the setup.
  expect(called("doppel_setup_apply")).toEqual([
    {
      draft: { scope: { kind: "global" }, preset: "get_it_ready", enable: true },
      revision: "rev-1",
    },
  ]);
  expect(called("doppel_set_enabled")).toEqual([]);
  // What it saved stays in sight under Review setup.
  const receipt = screen.getByTestId("doppel-setup-saved");
  expect(receipt.textContent).toContain("doppel: off → on");
  expect(receipt.textContent).toContain("Build: not set → Get it ready");

  // From now on the setup ran: the switch switches on its own.
  fireEvent.click(enabled);
  await waitFor(() => expect(enabled).not.toBeDisabled());
  expect(enabled).toHaveAttribute("aria-checked", "false");
  fireEvent.click(enabled);
  await waitFor(() => expect(enabled).not.toBeDisabled());
  expect(enabled).toHaveAttribute("aria-checked", "true");
  expect(screen.queryByTestId("doppel-settings-setup")).toBeNull();
  expect(called("doppel_set_enabled")).toEqual([{ enabled: false }, { enabled: true }]);
  expect(called("doppel_setup_apply")).toHaveLength(1);
});

it("reviews the saved setup from Settings, and an unchanged review writes nothing", async () => {
  preferences.enabled = true;
  preferences.research = "auto";
  preferences.fix = "auto";
  lifecycle = doppelPresetLevels("handle_it");
  open();
  fireEvent.click(await screen.findByTestId("doppel-review-setup"));
  const panel = await screen.findByTestId("doppel-settings-setup");
  const review = within(panel).getByTestId("doppel-lifecycle-review");
  await waitFor(() => expect(review).not.toBeDisabled());
  // It starts from what is saved, not from a starting point.
  expect(within(panel).getAllByTestId("doppel-lifecycle-stage")[1]).toHaveTextContent(
    "BuildHandle it",
  );
  fireEvent.click(review);
  const confirm = await within(panel).findByTestId("doppel-setup-confirm");
  await waitFor(() => expect(confirm).not.toBeDisabled());
  expect(confirm.textContent).toBe("Keep these");
  fireEvent.click(confirm);
  await waitFor(() => expect(screen.queryByTestId("doppel-settings-setup")).toBeNull());
  expect(called("doppel_setup_preview")).toEqual([{ draft: { scope: { kind: "global" } } }]);
  expect(called("doppel_setup_apply")).toEqual([]);
  expect(called("doppel_set_enabled")).toEqual([]);
  expect(called("doppel_configure")).toEqual([]);
  // Back to the entry point, which says nothing changed.
  expect(screen.getByTestId("doppel-review-setup")).toBeTruthy();
  expect(screen.getByTestId("doppel-setup-saved").textContent).toBe(
    "Kept as it was: nothing changed.",
  );
  // Opening the setup again starts from what is saved, without the old receipt.
  fireEvent.click(screen.getByTestId("doppel-review-setup"));
  await screen.findByTestId("doppel-settings-setup");
  expect(screen.queryByTestId("doppel-setup-saved")).toBeNull();
});

it("leaves Review setup with Cancel, granting nothing", async () => {
  open();
  fireEvent.click(await screen.findByTestId("doppel-review-setup"));
  const panel = await screen.findByTestId("doppel-settings-setup");
  await waitFor(() =>
    expect(within(panel).getByTestId("doppel-lifecycle-review")).not.toBeDisabled(),
  );
  fireEvent.click(within(panel).getByTestId("doppel-setup-cancel"));
  await waitFor(() => expect(screen.queryByTestId("doppel-settings-setup")).toBeNull());
  expect(called("doppel_setup_preview")).toEqual([]);
  expect(called("doppel_setup_apply")).toEqual([]);
  expect(screen.getByRole("switch", { name: /Enable doppel/ })).toHaveAttribute(
    "aria-checked",
    "false",
  );
});

it("opens the keyboard shortcuts from the Settings header, where the chat's gear lands", async () => {
  const onOpenShortcuts = vi.fn();
  render(() => (
    <SettingsModal
      open
      initialSection="doppel"
      onClose={() => {}}
      onOpenShortcuts={onOpenShortcuts}
    />
  ));
  fireEvent.click(await screen.findByRole("button", { name: "Keyboard shortcuts" }));
  expect(onOpenShortcuts).toHaveBeenCalledOnce();
  cleanup();
  // Not offered where nothing can open them.
  open();
  await screen.findByRole("switch", { name: /Enable doppel/ });
  expect(screen.queryByRole("button", { name: "Keyboard shortcuts" })).toBeNull();
});

it("requires confirmation even when doppel is off and lets the owner cancel", async () => {
  open();
  const button = await screen.findByRole("button", { name: /Reset doppel/ });
  fireEvent.click(button);
  const warning = screen.getByRole("group", { name: "Confirm reset" });
  expect(warning).toHaveTextContent("permanently deletes");
  fireEvent.click(within(warning).getByRole("button", { name: "Cancel" }));
  expect(called("doppel_reset")).toHaveLength(0);
  expect(screen.queryByRole("group", { name: "Confirm reset" })).toBeNull();

  fireEvent.click(button);
  const confirm = screen.getByRole("button", { name: "Reset and restart raum" });
  invoke.mockRejectedValueOnce("Profile busy");
  fireEvent.click(confirm);
  expect(await screen.findByRole("alert")).toHaveTextContent("Profile busy");
  expect(confirm).not.toBeDisabled();
  fireEvent.click(confirm);
  expect(called("doppel_reset")).toHaveLength(2);
  expect(confirm).toBeDisabled();
  expect(called("doppel_set_enabled")).toHaveLength(0);
});

it("opens a fresh first setup once after reset and stays off on cancel", async () => {
  invoke.mockResolvedValueOnce(true);
  expect(await finishDoppelReset()).toBe(true);
  open();
  const panel = await screen.findByTestId("doppel-settings-setup");
  expect(within(panel).queryByRole("button", { name: /^Applies to/ })).toBeNull();
  fireEvent.click(within(panel).getByTestId("doppel-setup-cancel"));
  expect(screen.getByRole("switch", { name: /Enable doppel/ })).toHaveAttribute(
    "aria-checked",
    "false",
  );
  expect(called("doppel_setup_apply")).toHaveLength(0);
  expect(called("doppel_set_enabled")).toHaveLength(0);
  cleanup();
  open();
  await screen.findByTestId("doppel-review-setup");
  expect(screen.queryByTestId("doppel-settings-setup")).toBeNull();
});
