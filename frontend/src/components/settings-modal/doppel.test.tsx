import { fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { beforeEach, expect, it, vi } from "vitest";

import type { DoppelPreferences } from "../../lib/doppel";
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
  banners: true,
};

let preferences: DoppelPreferences;
beforeEach(() => {
  preferences = { ...defaults };
  invoke.mockReset().mockImplementation(async (cmd: string, args) => {
    if (cmd === "doppel_get_preferences") return { ...preferences };
    if (cmd === "doppel_set_enabled") preferences.enabled = args.enabled;
    if (cmd === "doppel_configure") Object.assign(preferences, args.patch);
    if (cmd === "config_get") return {};
    return null;
  });
});

it("offers the global controls in Settings even with Doppel off and no project selected", async () => {
  render(() => <SettingsModal open onClose={() => {}} />);
  fireEvent.click(await screen.findByRole("button", { name: "Doppel" }));

  const enabled = await screen.findByRole("switch", { name: /Enable Doppel/ });
  expect(enabled).toHaveAttribute("aria-checked", "false");
  expect(screen.getByRole("spinbutton", { name: "Check connected services" })).toHaveValue(42);

  fireEvent.click(enabled);
  await waitFor(() => expect(enabled).not.toBeDisabled());
  expect(enabled).toHaveAttribute("aria-checked", "true");
  expect(invoke).toHaveBeenCalledWith("doppel_set_enabled", { enabled: true });

  const merge = screen.getByRole("combobox", { name: /Merge Dependabot/ });
  expect(merge).toHaveValue("off");
  fireEvent.change(merge, { target: { value: "patch" } });
  await waitFor(() => expect(merge).not.toBeDisabled());
  expect(invoke).toHaveBeenCalledWith("doppel_configure", {
    patch: { auto_merge_dependabot: "patch" },
  });

  fireEvent.click(screen.getByRole("button", { name: "Appearance" }));
  fireEvent.click(screen.getByRole("button", { name: "Doppel" }));
  expect(await screen.findByRole("combobox", { name: /Merge Dependabot/ })).toHaveValue("patch");
});

it("restores the saved value if Doppel settings fail to save", async () => {
  render(() => <SettingsModal open initialSection="doppel" onClose={() => {}} />);
  const heartbeat = await screen.findByRole("spinbutton", { name: "Check connected services" });
  invoke.mockRejectedValueOnce("Could not write config.toml");
  fireEvent.change(heartbeat, { target: { value: "60" } });

  expect(await screen.findByRole("alert")).toHaveTextContent("Could not save Doppel settings");
  expect(heartbeat).toHaveValue(42);
  expect(heartbeat).not.toBeDisabled();
});
