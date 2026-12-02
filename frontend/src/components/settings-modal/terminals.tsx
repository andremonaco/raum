/**
 * Terminals settings section — terminal/harness lifecycle behaviour.
 *
 * Auto-dock inactive terminals: when on, any harness or terminal tab that hasn't
 * been used (a prompt sent, the pane focused, or just created) within N days is
 * moved into the dock — per individual tab, so an idle tab is pulled out even
 * when a sibling tab is still active. A harness that is working or waiting on the
 * user, and the focused/maximized pane, are never docked. The staleness check
 * itself is derived in `stores/terminalAutoDock`; this just persists the
 * {enabled, days} preference.
 */

import { Component, createSignal } from "solid-js";
import { invoke } from "@tauri-apps/api/core";

import {
  autoDockInactiveDays,
  autoDockInactiveEnabled,
  setAutoDockInactiveDays,
  setAutoDockInactiveEnabled,
} from "~/lib/terminalsPrefs";

import { SettingsPanel, ToggleRow } from "./shared";

export const TerminalsSection: Component = () => {
  const [saving, setSaving] = createSignal(false);

  async function persist(enabled: boolean, days: number): Promise<void> {
    setSaving(true);
    try {
      await invoke("config_set_terminals_auto_dock", { enabled, days });
    } finally {
      setSaving(false);
    }
  }

  const onToggle = async (v: boolean): Promise<void> => {
    const previous = autoDockInactiveEnabled();
    setAutoDockInactiveEnabled(v); // optimistic
    try {
      await persist(v, autoDockInactiveDays());
    } catch (e) {
      console.warn("config_set_terminals_auto_dock failed", e);
      setAutoDockInactiveEnabled(previous);
    }
  };

  const onDays = async (raw: number): Promise<void> => {
    const days = Math.max(1, Math.floor(raw) || 1);
    const previous = autoDockInactiveDays();
    setAutoDockInactiveDays(days); // optimistic
    try {
      await persist(autoDockInactiveEnabled(), days);
    } catch (e) {
      console.warn("config_set_terminals_auto_dock failed", e);
      setAutoDockInactiveDays(previous);
    }
  };

  return (
    <SettingsPanel title="Auto-dock">
      <div class="settings-list">
        <ToggleRow
          label="Auto-dock inactive terminals"
          description="Dock inactive tabs one at a time and keep their sessions alive. Creating a tab, focusing its pane, or sending a prompt resets its timer. Focused panes and harnesses working or waiting on you stay in the grid."
          checked={autoDockInactiveEnabled()}
          onChange={(v) => void onToggle(v)}
          disabled={saving()}
        />
        <label class="settings-row" classList={{ "opacity-50": !autoDockInactiveEnabled() }}>
          <span class="settings-row-title flex-1">Dock after</span>
          <input
            type="number"
            min="1"
            step="1"
            class="settings-control w-16"
            value={autoDockInactiveDays()}
            disabled={saving() || !autoDockInactiveEnabled()}
            onChange={(e) => void onDays(Number.parseInt(e.currentTarget.value, 10) || 1)}
          />
          <span class="text-xs text-muted-foreground">days of inactivity</span>
        </label>
      </div>
    </SettingsPanel>
  );
};
