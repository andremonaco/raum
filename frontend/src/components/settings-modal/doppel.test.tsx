/**
 * Settings → doppel: the switch and what it costs, the harness it runs on,
 * how that harness is paid for, and the budget in those terms. Nothing about
 * pacing is set here any more; the rest is told to doppel in the chat.
 */
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import {
  DOPPEL_USAGE_DISCLAIMER,
  type DoppelPreferences,
  __resetDoppelForTests,
  __setDoppelViewForTests,
} from "../../lib/doppel";
import { doppelViewFixture as view } from "../../lib/doppel.testkit";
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
beforeEach(() => {
  preferences = { ...defaults };
  invoke.mockReset().mockImplementation(async (cmd: string, args) => {
    if (cmd === "doppel_get_preferences") return { ...preferences };
    if (cmd === "doppel_set_enabled") preferences.enabled = args.enabled;
    if (cmd === "doppel_configure") {
      const { harness, ...rest } = args.patch;
      Object.assign(preferences, rest);
      // "auto" unpins it, as the backend stores it.
      if (harness !== undefined) preferences.harness = harness === "auto" ? null : harness;
    }
    if (cmd === "config_get") return {};
    return null;
  });
});

afterEach(() => {
  cleanup();
  __resetDoppelForTests();
});

const HARNESS = "Harness doppel runs on";
const BILLING = "You pay for it with";
const PLAN_SHARE = "Share of your plan doppel may use up to";
const DOLLARS = "Dollars doppel may spend per day";
const configured = () => invoke.mock.calls.filter((c) => c[0] === "doppel_configure");
const open = () => render(() => <SettingsModal open initialSection="doppel" onClose={() => {}} />);

it("offers the global controls in Settings even with doppel off and no project selected", async () => {
  render(() => <SettingsModal open onClose={() => {}} />);
  fireEvent.click(await screen.findByRole("button", { name: "doppel" }));

  const enabled = await screen.findByRole("switch", { name: /Enable doppel/ });
  expect(enabled).toHaveAttribute("aria-checked", "false");
  fireEvent.click(enabled);
  await waitFor(() => expect(enabled).not.toBeDisabled());
  expect(enabled).toHaveAttribute("aria-checked", "true");
  expect(invoke).toHaveBeenCalledWith("doppel_set_enabled", { enabled: true });

  const harness = screen.getByRole("combobox", { name: HARNESS });
  expect(harness).toHaveValue("auto");
  fireEvent.change(harness, { target: { value: "codex" } });
  await waitFor(() => expect(harness).not.toBeDisabled());
  expect(invoke).toHaveBeenCalledWith("doppel_configure", { patch: { harness: "codex" } });

  fireEvent.click(screen.getByRole("button", { name: "Appearance" }));
  fireEvent.click(screen.getByRole("button", { name: "doppel" }));
  expect(await screen.findByRole("combobox", { name: HARNESS })).toHaveValue("codex");
});

it("offers every harness doppel can run on, and unpins it again with the project's", async () => {
  preferences.harness = "opencode";
  open();
  const harness = (await screen.findByRole("combobox", { name: HARNESS })) as HTMLSelectElement;
  expect([...harness.options].map((o) => [o.value, o.textContent])).toEqual([
    ["auto", "Same as the project"],
    ["claude-code", "Claude"],
    ["codex", "Codex"],
    ["opencode", "OpenCode"],
  ]);
  expect(harness).toHaveValue("opencode");

  fireEvent.change(harness, { target: { value: "auto" } });
  await waitFor(() => expect(harness).not.toBeDisabled());
  expect(configured()).toEqual([["doppel_configure", { patch: { harness: "auto" } }]]);
  expect(harness).toHaveValue("auto");
  expect(preferences.harness).toBeNull();
});

it("says which harness it runs on right now", async () => {
  __setDoppelViewForTests(view({ harness: "codex" }));
  open();
  const harness = await screen.findByRole("combobox", { name: HARNESS });
  expect(harness.closest("label")!.textContent).toContain("Right now: Codex.");
});

it("restores the saved value if doppel settings fail to save", async () => {
  open();
  const harness = await screen.findByRole("combobox", { name: HARNESS });
  invoke.mockRejectedValueOnce("Could not write config.toml");
  fireEvent.change(harness, { target: { value: "claude-code" } });

  expect(await screen.findByRole("alert")).toHaveTextContent("Could not save doppel settings");
  expect(harness).toHaveValue("auto");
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
  const banners = await screen.findByRole("switch", { name: /urgent desktop notifications/ });
  expect(banners).toHaveAttribute("aria-checked", "true");
  fireEvent.click(banners);
  await waitFor(() => expect(banners).not.toBeDisabled());
  expect(invoke).toHaveBeenCalledWith("doppel_configure", { patch: { banners: false } });
  expect(banners).toHaveAttribute("aria-checked", "false");
});

it("leaves everything else to the chat: no pacing, no caps, no permissions", async () => {
  open();
  const chatNote = (await screen.findByTestId("doppel-settings-chat")).textContent;
  expect(chatNote).toContain("Everything else you tell doppel in the chat.");
  // What it was told and may do is asked there too, not listed per project.
  expect(chatNote).toContain("you can ask it any time what it was told and what it may do.");
  expect(chatNote).not.toContain("per project");
  // The only number on the page is the budget.
  const page = screen.getByTestId("doppel-budget").closest<HTMLElement>(".settings-page-content")!;
  expect(
    within(page)
      .getAllByRole("spinbutton")
      .map((s) => s.getAttribute("aria-label")),
  ).toEqual([PLAN_SHARE]);
  expect(screen.queryByText("What doppel may do")).toBeNull();
  expect(screen.queryByRole("combobox", { name: /Merge Dependabot/ })).toBeNull();
});

it("counts the budget as a share of the plan without a dollar budget", async () => {
  __setDoppelViewForTests(view({ planUsedPercent: 40 }));
  open();
  const ceiling = await screen.findByRole("spinbutton", { name: PLAN_SHARE });
  expect(screen.getByRole("combobox", { name: BILLING })).toHaveValue("plan");
  expect(screen.getByTestId("doppel-budget")).toHaveAttribute("data-billing", "plan");
  expect(screen.queryByRole("spinbutton", { name: DOLLARS })).toBeNull();
  expect(screen.getByText(/Your plan is 40% used right now\./)).toBeTruthy();

  expect(ceiling).toHaveValue(85);
  fireEvent.change(ceiling, { target: { value: "70" } });
  await waitFor(() => expect(ceiling).not.toBeDisabled());
  expect(configured()).toEqual([["doppel_configure", { patch: { plan_ceiling_percent: 70 } }]]);
  expect(ceiling).toHaveValue(70);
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

it("counts the budget in dollars once there is a dollar budget, and saves it in cents", async () => {
  preferences.daily_budget_cents = 500;
  open();
  const budget = await screen.findByRole("spinbutton", { name: DOLLARS });
  expect(screen.getByRole("combobox", { name: BILLING })).toHaveValue("api");
  expect(screen.getByTestId("doppel-budget")).toHaveAttribute("data-billing", "api");
  expect(screen.queryByRole("spinbutton", { name: PLAN_SHARE })).toBeNull();
  expect(budget).toHaveValue(5);

  fireEvent.change(budget, { target: { value: "2.50" } });
  await waitFor(() => expect(budget).not.toBeDisabled());
  expect(invoke).toHaveBeenCalledWith("doppel_configure", { patch: { daily_budget_cents: 250 } });
  expect(budget).toHaveValue(2.5);

  // 19.99 × 100 is 1998.9999… in floating point: rounded, not cut off.
  fireEvent.change(budget, { target: { value: "19.99" } });
  await waitFor(() => expect(preferences.daily_budget_cents).toBe(1999));
});

it("takes 0 dollars as no limit once an API key is picked", async () => {
  open();
  fireEvent.change(await screen.findByRole("combobox", { name: BILLING }), {
    target: { value: "api" },
  });
  // Picking how it is paid for stores nothing.
  expect(configured()).toEqual([]);
  const budget = screen.getByRole("spinbutton", { name: DOLLARS });
  expect(budget).toHaveValue(0);

  fireEvent.change(budget, { target: { value: "3" } });
  await waitFor(() => expect(preferences.daily_budget_cents).toBe(300));
  fireEvent.change(budget, { target: { value: "0" } });
  await waitFor(() => expect(preferences.daily_budget_cents).toBe(0));
  await waitFor(() => expect(budget).not.toBeDisabled());
  expect(invoke).toHaveBeenCalledWith("doppel_configure", { patch: { daily_budget_cents: 0 } });
  // Still an API key: the dollar field stays.
  expect(screen.getByTestId("doppel-budget")).toHaveAttribute("data-billing", "api");
});

it("drops the dollar budget when switched to a subscription plan", async () => {
  preferences.daily_budget_cents = 500;
  open();
  const billing = await screen.findByRole("combobox", { name: BILLING });
  fireEvent.change(billing, { target: { value: "plan" } });
  await waitFor(() => expect(preferences.daily_budget_cents).toBe(0));
  expect(configured()).toEqual([["doppel_configure", { patch: { daily_budget_cents: 0 } }]]);
  await waitFor(() => expect(billing).not.toBeDisabled());
  expect(billing).toHaveValue("plan");
  expect(screen.getByTestId("doppel-budget")).toHaveAttribute("data-billing", "plan");
  expect(screen.getByRole("spinbutton", { name: PLAN_SHARE })).toHaveValue(85);
});

it("refuses a negative budget and keeps the saved one", async () => {
  preferences.daily_budget_cents = 300;
  open();
  const budget = await screen.findByRole("spinbutton", { name: DOLLARS });
  fireEvent.change(budget, { target: { value: "-1" } });
  expect(budget).toHaveValue(3);
  expect(configured()).toEqual([]);
});

it("says what was spent next to the dollar budget", async () => {
  preferences.daily_budget_cents = 500;
  __setDoppelViewForTests(view({ spentTodayUsd: 1.5 }));
  open();
  expect(await screen.findByText(/Spent in the last 24 hours: \$1\.50\./)).toBeTruthy();
});

it("warns that Codex reports no cost when a dollar budget is counted on it", async () => {
  preferences.daily_budget_cents = 500;
  preferences.harness = "codex";
  open();
  const budget = await screen.findByTestId("doppel-budget");
  expect(budget.querySelector('[role="note"]')!.textContent).toContain(
    "Codex does not report what a run costs",
  );
});

it("warns about Codex too when the project's harness is Codex", async () => {
  preferences.daily_budget_cents = 500;
  __setDoppelViewForTests(view({ harness: "codex" }));
  open();
  const budget = await screen.findByTestId("doppel-budget");
  expect(budget.querySelector('[role="note"]')).toBeTruthy();
});

it("has no Codex warning on a harness that reports cost, or on a plan", async () => {
  preferences.daily_budget_cents = 500;
  preferences.harness = "claude-code";
  __setDoppelViewForTests(view({ harness: "codex" }));
  open();
  expect((await screen.findByTestId("doppel-budget")).querySelector('[role="note"]')).toBeNull();
  cleanup();

  preferences.daily_budget_cents = 0;
  preferences.harness = "codex";
  open();
  expect((await screen.findByTestId("doppel-budget")).querySelector('[role="note"]')).toBeNull();
});
