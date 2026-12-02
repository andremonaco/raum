/**
 * Projects settings section — top-bar project-tab behaviour.
 *
 * Auto-hide inactive projects: when on, a project whose harnesses haven't been
 * used (a prompt typed + sent) within N days collapses into the "+" → "Other
 * projects" list. The active project, and any project with a harness waiting on
 * the user, are never hidden. The staleness check itself is derived in
 * `stores/projectVisibility`; this just persists the {enabled, days} preference.
 */

import { Component, createSignal } from "solid-js";
import { invoke } from "@tauri-apps/api/core";

import {
  autoHideInactiveDays,
  autoHideInactiveEnabled,
  setAutoHideInactiveDays,
  setAutoHideInactiveEnabled,
} from "~/lib/projectsPrefs";

import { SettingsPanel, ToggleRow } from "./shared";

export const ProjectsSection: Component = () => {
  const [saving, setSaving] = createSignal(false);

  async function persist(enabled: boolean, days: number): Promise<void> {
    setSaving(true);
    try {
      await invoke("config_set_projects_auto_hide", { enabled, days });
    } finally {
      setSaving(false);
    }
  }

  const onToggle = async (v: boolean): Promise<void> => {
    const previous = autoHideInactiveEnabled();
    setAutoHideInactiveEnabled(v); // optimistic
    try {
      await persist(v, autoHideInactiveDays());
    } catch (e) {
      console.warn("config_set_projects_auto_hide failed", e);
      setAutoHideInactiveEnabled(previous);
    }
  };

  const onDays = async (raw: number): Promise<void> => {
    const days = Math.max(1, Math.floor(raw) || 1);
    const previous = autoHideInactiveDays();
    setAutoHideInactiveDays(days); // optimistic
    try {
      await persist(autoHideInactiveEnabled(), days);
    } catch (e) {
      console.warn("config_set_projects_auto_hide failed", e);
      setAutoHideInactiveDays(previous);
    }
  };

  return (
    <SettingsPanel title="Project tabs">
      <div class="settings-list">
        <ToggleRow
          label="Auto-hide inactive projects"
          description="Move a project's tab into Other projects when its harnesses haven't received a prompt within the time below. The active project and projects waiting for your input stay visible."
          checked={autoHideInactiveEnabled()}
          onChange={(v) => void onToggle(v)}
          disabled={saving()}
        />
        <label class="settings-row" classList={{ "opacity-50": !autoHideInactiveEnabled() }}>
          <span class="settings-row-title flex-1">Hide after</span>
          <input
            type="number"
            min="1"
            step="1"
            class="settings-control w-16"
            value={autoHideInactiveDays()}
            disabled={saving() || !autoHideInactiveEnabled()}
            onChange={(e) => void onDays(Number.parseInt(e.currentTarget.value, 10) || 1)}
          />
          <span class="text-xs text-muted-foreground">days of inactivity</span>
        </label>
      </div>
    </SettingsPanel>
  );
};
