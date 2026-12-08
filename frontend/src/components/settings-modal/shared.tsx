import {
  type Component,
  type JSXElement,
  type ParentComponent,
  Show,
  createMemo,
  createUniqueId,
} from "solid-js";

import { cx } from "~/lib/cva";
import { notificationDevMode, permissionState } from "../../lib/notificationCenter";
import "./settings.css";

export const SettingsPanel: ParentComponent<{ title?: JSXElement; class?: string }> = (props) => (
  <section class={cx("settings-panel", props.class)}>
    <Show when={props.title}>
      <h3 class="settings-panel-heading">{props.title}</h3>
    </Show>
    {props.children}
  </section>
);

export const SettingsCloseIcon: Component = () => (
  <svg
    class="size-4"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    stroke-width="1.75"
    stroke-linecap="round"
    aria-hidden="true"
  >
    <path d="M6 6l12 12M18 6 6 18" />
  </svg>
);

// ---------------------------------------------------------------------------
// Permission status badge
// ---------------------------------------------------------------------------

export const PermissionBadge: Component = () => {
  const label = () => {
    if (notificationDevMode()) return "Dev build";
    const s = permissionState();
    return s === "granted" ? "Granted" : s === "denied" ? "Denied" : "Not set";
  };
  const tone = () => {
    if (notificationDevMode()) return "muted";
    const state = permissionState();
    return state === "granted" ? "ok" : state === "denied" ? "error" : "muted";
  };
  return <StatusPill tone={tone()}>{label()}</StatusPill>;
};

// ---------------------------------------------------------------------------
// Toggle row
// ---------------------------------------------------------------------------

export const ToggleRow: Component<{
  label: string;
  description: string;
  checked: boolean;
  onChange: (v: boolean) => void;
  disabled?: boolean;
}> = (props) => {
  const descriptionId = createUniqueId();
  const checked = createMemo(() => props.checked);
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked()}
      aria-label={props.label}
      aria-describedby={descriptionId}
      disabled={props.disabled}
      class="settings-row settings-toggle w-full text-left enabled:hover:bg-hover disabled:opacity-50"
      onClick={() => props.onChange(!checked())}
    >
      <span class="min-w-0">
        <span class="settings-row-title block font-medium">{props.label}</span>
        <span id={descriptionId} class="settings-description mt-0.5 block">
          {props.description}
        </span>
      </span>
      <span class="settings-switch" aria-hidden="true" />
    </button>
  );
};

// ---------------------------------------------------------------------------
// Status pill (used in notifications summary + harness rows)
// ---------------------------------------------------------------------------

export const StatusPill: Component<{
  tone: "ok" | "warn" | "error" | "muted";
  children: JSXElement;
}> = (props) => {
  const color = () => {
    switch (props.tone) {
      case "ok":
        return "bg-success/15 text-success";
      case "warn":
        return "bg-warning/15 text-warning";
      case "error":
        return "bg-destructive/15 text-destructive";
      case "muted":
        return "bg-muted text-muted-foreground";
    }
  };
  return (
    <span
      class={cx(
        "inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-xs font-medium",
        color(),
      )}
    >
      {props.children}
    </span>
  );
};
