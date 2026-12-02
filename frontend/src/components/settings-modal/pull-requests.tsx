/**
 * Settings → Pull requests: the review gate.
 *
 * One gate for every pull request, whichever agent opened it: the reviewers
 * listed here run headless, in order, in the PR's worktree, and the PR may
 * merge only after they pass. This section decides who those reviewers are.
 *
 * A reviewer is a role, not a harness: raum brings the instructions and the
 * permissions for whichever harness runs it. So a reviewer needs nothing but
 * a role to work; harness, instructions and flags are overrides, folded away
 * under "Customize".
 *
 * The gate rides on the GitHub integration — without a logged-in `gh` there
 * is no pull request to review — so the whole section is inert until
 * `ghUsable()`.
 *
 * Edits are kept in a local draft and written on blur / toggle, the way the
 * other sections persist: no Save button, the backend echoes what it stored.
 */

import { Component, For, Index, Show, createSignal } from "solid-js";
import { invoke } from "@tauri-apps/api/core";

import {
  GITHUB_COMMANDS,
  type GateReviewerConfig,
  type GateRole,
  type ReviewGateConfig,
  type ReviewerHarness,
} from "../../lib/githubTypes";
import { ghUsable } from "../../stores/githubStore";
import { refreshReviewGates } from "../../stores/reviewGateStore";

import { SettingsPanel, ToggleRow } from "./shared";

const HARNESSES: { id: ReviewerHarness; label: string; invocation: string }[] = [
  { id: "claude-code", label: "Claude Code", invocation: "claude -p" },
  { id: "codex", label: "Codex", invocation: "codex exec" },
  { id: "opencode", label: "OpenCode", invocation: "opencode run" },
];

const ROLES: { id: GateRole; label: string; description: string }[] = [
  { id: "ship", label: "Ship", description: "Reviews, fixes what is wrong, commits and pushes." },
  { id: "review", label: "Review", description: "Read-only second opinion. Changes nothing." },
];

const INPUT = "settings-control w-full placeholder:text-muted-foreground";
const SELECT = "settings-control max-w-full shrink-0";

/** A reviewer id nobody else in `taken` uses: `reviewer`, `reviewer-2`, … */
export function freshReviewerId(taken: readonly string[]): string {
  if (!taken.includes("reviewer")) return "reviewer";
  let n = 2;
  while (taken.includes(`reviewer-${n}`)) n += 1;
  return `reviewer-${n}`;
}

/** True when the reviewer runs on anything but raum's own defaults. */
export function isCustomized(reviewer: GateReviewerConfig): boolean {
  return (reviewer.prompt ?? "").trim().length > 0 || (reviewer.flags ?? "").trim().length > 0;
}

const ReviewerCard: Component<{
  reviewer: GateReviewerConfig;
  index: number;
  count: number;
  disabled: boolean;
  onChange: (patch: Partial<GateReviewerConfig>, commit: boolean) => void;
  onCommit: () => void;
  onMove: (delta: -1 | 1) => void;
  onRemove: () => void;
}> = (props) => {
  // Open when there is something custom to see; the user's toggle wins after.
  const [toggled, setToggled] = createSignal<boolean | null>(null);
  const customize = () => toggled() ?? isCustomized(props.reviewer);
  const role = () => ROLES.find((r) => r.id === props.reviewer.role) ?? ROLES[1];
  const invocation = () =>
    HARNESSES.find((h) => h.id === props.reviewer.harness)?.invocation ?? "headless run";
  return (
    <div class="flex min-w-0 flex-col gap-2.5 px-3.5 py-3">
      <div class="grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-2 sm:grid-cols-[auto_minmax(0,1fr)_auto_auto_auto]">
        <span class="w-4 shrink-0 font-mono text-xs text-muted-foreground">{props.index + 1}</span>
        <input
          type="text"
          class={INPUT}
          placeholder="Name"
          aria-label="Reviewer name"
          value={props.reviewer.label}
          disabled={props.disabled}
          onInput={(e) => props.onChange({ label: e.currentTarget.value }, false)}
          onBlur={() => props.onCommit()}
        />
        <select
          class={SELECT}
          aria-label="Role"
          value={props.reviewer.role}
          disabled={props.disabled}
          onChange={(e) => props.onChange({ role: e.currentTarget.value as GateRole }, true)}
        >
          <For each={ROLES}>{(r) => <option value={r.id}>{r.label}</option>}</For>
        </select>
        <select
          class={`${SELECT} col-start-2 sm:col-start-auto`}
          aria-label="Harness"
          value={props.reviewer.harness ?? ""}
          disabled={props.disabled}
          onChange={(e) =>
            props.onChange(
              { harness: (e.currentTarget.value || null) as ReviewerHarness | null },
              true,
            )
          }
        >
          <option value="">Any harness</option>
          <For each={HARNESSES}>{(h) => <option value={h.id}>{h.label}</option>}</For>
        </select>
        <label class="flex shrink-0 cursor-pointer items-center gap-1 text-xs text-muted-foreground">
          <input
            type="checkbox"
            class="size-3.5 accent-foreground"
            checked={props.reviewer.enabled}
            disabled={props.disabled}
            onChange={(e) => props.onChange({ enabled: e.currentTarget.checked }, true)}
          />
          on
        </label>
      </div>
      <p class="pl-6 text-xs text-muted-foreground">
        {role().description}{" "}
        {props.reviewer.harness
          ? ""
          : "Runs on whichever installed harness the reviewers before it are not using."}
      </p>
      <Show when={customize()}>
        <textarea
          class={`${INPUT} min-h-[2.25rem] resize-y`}
          rows={(props.reviewer.prompt ?? "").length > 80 ? 4 : 1}
          placeholder={`Built-in ${role().label.toLowerCase()} instructions — type to replace them`}
          aria-label="Instructions"
          value={props.reviewer.prompt ?? ""}
          disabled={props.disabled}
          onInput={(e) => props.onChange({ prompt: e.currentTarget.value }, false)}
          onBlur={() => props.onCommit()}
        />
        <div class="flex items-center gap-2">
          <span class="shrink-0 font-mono text-xs text-muted-foreground">{invocation()}</span>
          <input
            type="text"
            class={INPUT}
            placeholder="Built-in permissions for the role — type flags to replace them"
            aria-label="Flags"
            value={props.reviewer.flags ?? ""}
            disabled={props.disabled}
            onInput={(e) => props.onChange({ flags: e.currentTarget.value }, false)}
            onBlur={() => props.onCommit()}
          />
        </div>
      </Show>
      <div class="flex flex-wrap items-center justify-end gap-1 text-xs text-muted-foreground">
        <button
          type="button"
          class="mr-auto focus-ring rounded px-1.5 py-1 hover:bg-hover hover:text-foreground"
          aria-expanded={customize()}
          onClick={() => setToggled(!customize())}
        >
          {customize() ? "Hide customization" : "Customize"}
        </button>
        <button
          type="button"
          class="focus-ring rounded px-1.5 py-1 hover:bg-hover hover:text-foreground disabled:pointer-events-none disabled:opacity-40"
          disabled={props.disabled || props.index === 0}
          onClick={() => props.onMove(-1)}
        >
          Earlier
        </button>
        <button
          type="button"
          class="focus-ring rounded px-1.5 py-1 hover:bg-hover hover:text-foreground disabled:pointer-events-none disabled:opacity-40"
          disabled={props.disabled || props.index === props.count - 1}
          onClick={() => props.onMove(1)}
        >
          Later
        </button>
        <button
          type="button"
          class="focus-ring rounded px-1.5 py-1 hover:bg-destructive/10 hover:text-destructive disabled:pointer-events-none disabled:opacity-40"
          disabled={props.disabled}
          onClick={() => props.onRemove()}
        >
          Remove
        </button>
      </div>
    </div>
  );
};

export const PullRequestsSection: Component = () => {
  const [gate, setGate] = createSignal<ReviewGateConfig | null>(null);
  const [saveError, setSaveError] = createSignal<string | undefined>(undefined);

  // Seed once: the modal keeps sections mounted and toggles visibility.
  void (async () => {
    try {
      const cfg = await invoke<{ pull_requests?: { review_gate?: ReviewGateConfig } }>(
        "config_get",
      );
      setGate(cfg.pull_requests?.review_gate ?? null);
    } catch (e) {
      setSaveError(e instanceof Error ? e.message : String(e));
    }
  })();

  const disabled = () => !ghUsable() || gate() === null;

  async function persist(next: ReviewGateConfig) {
    setSaveError(undefined);
    try {
      const stored = await invoke<ReviewGateConfig>(GITHUB_COMMANDS.gateConfigSet, {
        gate: next,
      });
      setGate(stored);
      // `active` and the set of gated PRs both follow the settings.
      void refreshReviewGates();
    } catch (e) {
      setSaveError(e instanceof Error ? e.message : String(e));
    }
  }

  /** Apply `patch`; `commit` writes it now, otherwise the next blur does. */
  function update(patch: Partial<ReviewGateConfig>, commit = true) {
    const current = gate();
    if (!current) return;
    const next = { ...current, ...patch };
    setGate(next);
    if (commit) void persist(next);
  }

  function commitDraft() {
    const current = gate();
    if (current) void persist(current);
  }

  function updateReviewer(index: number, patch: Partial<GateReviewerConfig>, commit: boolean) {
    const current = gate();
    if (!current) return;
    const reviewers = current.reviewers.map((r, i) => (i === index ? { ...r, ...patch } : r));
    update({ reviewers }, commit);
  }

  function moveReviewer(index: number, delta: -1 | 1) {
    const current = gate();
    const target = index + delta;
    if (!current || target < 0 || target >= current.reviewers.length) return;
    const reviewers = [...current.reviewers];
    [reviewers[index], reviewers[target]] = [reviewers[target], reviewers[index]];
    update({ reviewers });
  }

  function addReviewer() {
    const current = gate();
    if (!current) return;
    const id = freshReviewerId(current.reviewers.map((r) => r.id));
    update({
      reviewers: [
        ...current.reviewers,
        { id, label: "New reviewer", role: "review", enabled: true },
      ],
    });
  }

  return (
    <div class="settings-page-content">
      <Show when={!ghUsable()}>
        <div class="settings-panel settings-description px-3.5 py-3">
          The review gate needs the GitHub integration. Install the <code>gh</code> CLI, run{" "}
          <code class="rounded bg-muted px-1 py-px font-mono">gh auth login</code>, then re-check
          under Harnesses → Prerequisites.
        </div>
      </Show>

      <SettingsPanel title="Review gate">
        <div class="settings-list">
          <p class="settings-description px-3.5 py-3">
            When a worktree's branch gets a pull request, raum reviews it in the background with the
            reviewers below, one after the other. The pull request can be merged only after they
            have all passed. Progress shows in the worktree's GitHub tab.
          </p>
          <ToggleRow
            label="Review every pull request before it can merge"
            description="Starts automatically when a pull request is opened. Pull requests that are already open when you switch this on are exempt."
            checked={gate()?.enabled ?? false}
            disabled={disabled()}
            onChange={(enabled) => update({ enabled })}
          />
          <ToggleRow
            label="Review again when new commits are pushed"
            description="A verdict covers the commits it saw. Fixes a reviewer pushes itself do not count as new."
            checked={gate()?.rerun_on_push ?? true}
            disabled={disabled()}
            onChange={(rerun_on_push) => update({ rerun_on_push })}
          />
          <ToggleRow
            label="Report the verdict to GitHub"
            description="Posts a raum/review-gate commit status, so it shows in gh pr checks and can be required by branch protection."
            checked={gate()?.publish_status ?? true}
            disabled={disabled()}
            onChange={(publish_status) => update({ publish_status })}
          />
          <label class="settings-row">
            <div class="min-w-0 flex-1">
              <p class="text-[13px] text-foreground">Time limit per reviewer</p>
              <p class="text-xs text-muted-foreground">
                A reviewer still running after this many minutes is stopped and the gate fails.
              </p>
            </div>
            <input
              type="number"
              min="1"
              max="1440"
              class="settings-control w-16 shrink-0"
              value={gate()?.timeout_minutes ?? 30}
              disabled={disabled()}
              onChange={(e) => {
                const minutes = Number.parseInt(e.currentTarget.value, 10);
                if (Number.isFinite(minutes)) update({ timeout_minutes: minutes });
              }}
            />
          </label>
        </div>
      </SettingsPanel>

      <SettingsPanel title="Reviewers">
        <div class="settings-list">
          <p class="settings-description px-3.5 py-3">
            A reviewer is a role, run without a terminal on any agent harness you have installed —
            raum brings the instructions and the permissions. Pin a harness, or replace the
            instructions and flags, under Customize. In custom instructions{" "}
            <code class="rounded bg-muted px-1 py-px font-mono">
              {"{number} {title} {url} {branch} {base}"}
            </code>{" "}
            are filled in.
          </p>
          {/* <Index>, not <For>: every keystroke replaces the reviewer object,
            and a keyed list would rebuild the card and drop the caret. */}
          <Index each={gate()?.reviewers ?? []}>
            {(reviewer, index) => (
              <ReviewerCard
                reviewer={reviewer()}
                index={index}
                count={gate()?.reviewers.length ?? 0}
                disabled={disabled()}
                onChange={(patch, commit) => updateReviewer(index, patch, commit)}
                onCommit={commitDraft}
                onMove={(delta) => moveReviewer(index, delta)}
                onRemove={() =>
                  update({ reviewers: (gate()?.reviewers ?? []).filter((_, i) => i !== index) })
                }
              />
            )}
          </Index>
          <Show when={(gate()?.reviewers.length ?? 0) === 0}>
            <p class="settings-description px-3.5 py-3">
              No reviewers. Without one the gate reviews nothing and blocks nothing.
            </p>
          </Show>
          <div class="px-3.5 py-3">
            <button
              type="button"
              class="settings-control hover:bg-hover"
              disabled={disabled()}
              onClick={addReviewer}
            >
              Add reviewer
            </button>
          </div>
        </div>
      </SettingsPanel>

      <Show when={saveError()}>
        <div class="rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
          {saveError()}
        </div>
      </Show>
    </div>
  );
};
