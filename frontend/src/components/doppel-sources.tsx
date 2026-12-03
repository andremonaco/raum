/**
 * Doppel's sources beyond its built-in watches, and the settings a project
 * file decided:
 *
 *   • a custom watch (a read-only command) or routine (an instruction on a
 *     schedule), with where it was declared, its command or schedule, when
 *     it last ran and whether it runs at all, and a switch for this project;
 *   • the request a watch or routine from the repository's `.raum.toml`
 *     makes: it never runs until allowed, so it is shown with the cards,
 *     the exact command or instruction next to Allow and "Not this one";
 *   • what this project's files set, and what the repository's file asked
 *     for and was not allowed.
 *
 * Adding watches and routines happens in the config files themselves.
 */

import { type Component, For, Show, createSignal } from "solid-js";

import {
  DOPPEL_ORIGIN_LABEL,
  type DoppelSettings,
  type DoppelSource,
  type DoppelView,
  doppelAge,
  doppelIgnoredLabel,
  removeDoppelRule,
  removeGlobalDoppelRule,
  setDoppelSourceConsent,
  setDoppelSourceMuted,
} from "../lib/doppel";
import {
  DOPPEL_QUIET_BUTTON,
  DOPPEL_SECTION_LABEL,
  DOPPEL_TEXT_BUTTON,
  DoppelToggle,
} from "./doppel-parts";

/** Where a custom source was declared, said where it is listed. */
const DECLARED_IN: Record<NonNullable<DoppelSource["origin"]>, string> = {
  global: "config.toml, all projects",
  project: "this project's settings",
  repo: "the repository's .raum.toml",
};

const ago = (at: number, now: number) => {
  const age = doppelAge(at, now);
  return age === "now" ? "just now" : `${age} ago`;
};

const until = (at: number, now: number) => {
  const left = doppelAge(now, at);
  return left === "now" ? "any moment" : `in ${left}`;
};

/** How often a watch runs and when it speaks up. */
function cadence(source: DoppelSource): string {
  const every = source.everyMinutes ? `every ${source.everyMinutes} min` : null;
  const report =
    source.report === "failure"
      ? "speaks up when it fails"
      : source.report === "change"
        ? "speaks up when its output changes"
        : null;
  return [every, report].filter(Boolean).join(" · ");
}

/** Whether it runs, and if not, why; else when it last did. */
function state(source: DoppelSource, now: number): string {
  switch (source.status) {
    case "needs_consent":
      return "waits for your OK; it does not run before";
    case "denied":
      return "you said no to it";
    case "refused":
      return `refused${source.reason ? `: ${source.reason}` : ""}`;
    case "muted":
      return "switched off";
    case "off":
      return `off${source.reason ? `: ${source.reason}` : ""}`;
    case "active":
      break;
  }
  if (source.kind === "routine") {
    const parts = [
      source.lastFiredMs ? `last ran ${ago(source.lastFiredMs, now)}` : "not run yet",
      source.nextDueMs ? `next ${until(source.nextDueMs, now)}` : null,
    ];
    return parts.filter(Boolean).join(" · ");
  }
  if (!source.lastRunMs) return "not run yet";
  const exit = source.lastExit == null ? "" : `, exit ${source.lastExit}`;
  return `last run ${ago(source.lastRunMs, now)}${exit}`;
}

/** Switch a custom source off or back on for this project. Back on clears
 *  every reason it was off that this project can clear: a standing
 *  instruction, the global mute, the project file's mute. */
async function setOn(view: DoppelView, source: DoppelSource, on: boolean): Promise<string | null> {
  const slug = view.projectSlug;
  if (!on) return setDoppelSourceMuted(slug, source.id, true);
  // The standing instructions that switched it off here.
  const rules = Promise.all(
    view.rules.filter((r) => r.watch === source.id).map((r) => removeDoppelRule(slug, r.id)),
  ).then(
    () => null,
    (e: unknown) =>
      `still off by an instruction: ${typeof e === "string" ? e : "could not remove it"}`,
  );
  // Un-muting everywhere writes config.toml, which can refuse; then the
  // source stays off and that is said.
  const everywhere = view.globalMuted.includes(source.id)
    ? removeGlobalDoppelRule({ watch: source.id }).then(
        () => null,
        (e: unknown) =>
          `still off in all projects: ${typeof e === "string" ? e : "could not change that"}`,
      )
    : Promise.resolve(null);
  const here = await setDoppelSourceMuted(slug, source.id, false);
  return here ?? (await rules) ?? (await everywhere);
}

/** A custom watch or routine in Setup. */
export const DoppelSourceRow: Component<{
  source: DoppelSource;
  view: DoppelView;
  now: number;
  onHint: (hint: string | null) => void;
}> = (p) => {
  const [open, setOpen] = createSignal(false);
  const s = () => p.source;
  const switchable = () =>
    s().status === "active" || s().status === "muted" || s().status === "off";
  const blind = () => (s().status === "active" ? p.view.blind[s().id] : undefined);
  const consent = (allow: boolean) =>
    void setDoppelSourceConsent(p.view.projectSlug, s(), allow).then(p.onHint);
  return (
    <li
      class="text-[10px]"
      data-testid="doppel-source"
      data-source={s().id}
      data-status={s().status}
    >
      <div class="flex items-start gap-2">
        <Show when={switchable()} fallback={<span class="w-6 shrink-0" />}>
          <DoppelToggle
            label={`${s().kind === "routine" ? "Routine" : "Watch"}: ${s().label}`}
            on={s().status !== "muted"}
            onChange={(on) => void setOn(p.view, s(), on).then(p.onHint)}
          />
        </Show>
        <div class="min-w-0 flex-1 text-muted-foreground">
          <button
            type="button"
            class="block w-full text-left focus-ring"
            aria-expanded={open()}
            onClick={() => setOpen((o) => !o)}
          >
            <span class="text-foreground">{s().label}</span>
            <span>
              {" "}
              · {s().kind === "routine" ? "routine" : "watch"}
              <Show when={s().origin}>{(o) => <> · from {DECLARED_IN[o()]}</>}</Show>
            </span>
          </button>
          <Show when={s().command}>
            {(command) => (
              <p
                class="whitespace-pre-wrap break-all font-mono text-foreground"
                data-testid="doppel-source-command"
              >
                {command()}
              </p>
            )}
          </Show>
          <Show when={s().instruction}>
            {(text) => (
              <p
                class="whitespace-pre-wrap italic"
                classList={{ "line-clamp-2": !s().consentHash }}
                title={text()}
                data-testid="doppel-source-instruction"
              >
                “{text()}”
              </p>
            )}
          </Show>
          <p>
            {[s().kind === "routine" ? s().schedule : cadence(s()), state(s(), p.now)]
              .filter(Boolean)
              .join(" · ")}
            <Show when={blind()}>
              {(reason) => <span class="text-foreground"> · can't read: {reason()}</span>}
            </Show>
          </p>
          <Show when={s().status === "needs_consent" || s().status === "denied"}>
            <div class="mt-0.5 flex gap-1">
              <button
                type="button"
                class={DOPPEL_TEXT_BUTTON}
                aria-label={`Allow: ${s().label}`}
                onClick={() => consent(true)}
              >
                Allow
              </button>
              <Show when={s().status === "needs_consent"}>
                <button
                  type="button"
                  class={DOPPEL_QUIET_BUTTON}
                  aria-label={`Do not run: ${s().label}`}
                  onClick={() => consent(false)}
                >
                  Not this one
                </button>
              </Show>
            </div>
          </Show>
          <Show when={open() && s().lastOutput}>
            <pre class="mt-0.5 max-h-32 overflow-auto whitespace-pre-wrap break-all rounded bg-surface-sunken px-1 py-0.5 font-mono text-[9px]">
              {s().lastOutput}
            </pre>
          </Show>
        </div>
      </div>
    </li>
  );
};

/**
 * A watch or routine the repository declared, waiting for the user's OK.
 * It blocks (it never runs before), so it sits with the cards, saying
 * exactly what would run and that anyone who can push to the repository
 * wrote it.
 */
export const DoppelSourceRequest: Component<{
  source: DoppelSource;
  view: DoppelView;
  tag?: string;
  track?: (el: HTMLElement) => void;
  onHint: (hint: string | null) => void;
}> = (p) => {
  const s = () => p.source;
  const answer = (allow: boolean) =>
    void setDoppelSourceConsent(p.view.projectSlug, s(), allow).then(p.onHint);
  return (
    <li
      ref={(el) => p.track?.(el)}
      class="rounded px-1 py-1 hover:bg-hover"
      data-testid="doppel-consent"
      data-source={s().id}
    >
      <div class="flex items-start gap-1">
        <span class="flex size-4 shrink-0 items-center justify-center">
          <span class="size-1.5 rounded-full border border-muted-foreground" />
        </span>
        <div class="min-w-0 flex-1">
          <p class="text-[11px] leading-4 text-foreground">
            {s().kind === "routine"
              ? "The repository asks Doppel to follow this routine:"
              : "The repository asks Doppel to run this check:"}
          </p>
          <Show
            when={s().kind === "routine"}
            fallback={
              <p class="whitespace-pre-wrap break-all font-mono text-[10px] text-foreground">
                {s().command}
              </p>
            }
          >
            <p class="whitespace-pre-wrap text-[10px] text-foreground">“{s().instruction}”</p>
          </Show>
          <p class="text-[10px] leading-snug text-muted-foreground">
            <Show when={p.tag}>{p.tag} · </Show>
            {s().label}
            {s().kind === "routine"
              ? s().schedule
                ? ` · ${s().schedule}`
                : ""
              : cadence(s())
                ? ` · ${cadence(s())}`
                : ""}
            . It is in the repository's .raum.toml, which anyone who can push to it can change, so
            it never runs until you allow it.
            {s().kind === "routine" ? "" : " Read-only, on this computer with your own login."}
          </p>
          <div class="mt-1 flex gap-1">
            <button
              type="button"
              class={DOPPEL_TEXT_BUTTON}
              aria-label={`Allow: ${s().label}`}
              onClick={() => answer(true)}
            >
              Allow
            </button>
            <button
              type="button"
              class={DOPPEL_QUIET_BUTTON}
              aria-label={`Do not run: ${s().label}`}
              onClick={() => answer(false)}
            >
              Not this one
            </button>
          </div>
        </div>
      </div>
    </li>
  );
};

/** Plain names for the config keys a project file can set. */
const KEY_LABEL: Record<string, string> = {
  research: "Investigating",
  fix: "Fixing in a worktree",
  observe: "Running health checks",
  auto_merge_dependabot: "Merging Dependabot pull requests",
  heartbeat_minutes: "Checking connected services",
  ideas_days: "Improvement ideas",
  max_open: "Cards open at most",
  quiet_secs: "Quiet before a look",
  daily_strong_cap: "Investigations a day",
  strong: "The stronger agent",
  harness: "The harness it runs",
  "claude-code": "The Claude Code model",
  codex: "The Codex model",
  opencode: "The OpenCode model",
  instructions: "Extra instructions",
  muted: "Watches switched off",
  enabled: "Doppel switched off here",
  paused: "Paused here",
};

const AUTONOMY_LABEL = { auto: "on its own", ask: "when I click", off: "never" };

function projectSettingValue(key: string, settings: DoppelSettings): string | undefined {
  switch (key) {
    case "research":
    case "fix":
      return AUTONOMY_LABEL[settings[key]];
    case "observe":
      return settings.observe === "ask" ? "after I allow each" : AUTONOMY_LABEL[settings.observe];
    case "auto_merge_dependabot":
      return { off: "never", patch: "patch", minor: "patch and minor" }[
        settings.autoMergeDependabot
      ];
    case "heartbeat_minutes":
      return settings.heartbeatMinutes ? `every ${settings.heartbeatMinutes} min` : "off";
  }
}

/** What this project's files decided, and what the repository's file was
 *  not allowed to. Nothing when neither file has a `[doppel]` table. */
export const DoppelProjectSettings: Component<{ view: DoppelView }> = (p) => {
  const cfg = () => p.view.projectConfig;
  const listed = () => (cfg()?.overridden ?? []).filter((o) => o.from !== "global");
  return (
    <Show when={cfg() && (listed().length > 0 || cfg()!.ignored.length > 0)}>
      <section data-testid="doppel-project-settings">
        <h3 class={DOPPEL_SECTION_LABEL}>Set for this project</h3>
        <ul class="mt-1 space-y-0.5 text-[10px] text-muted-foreground">
          <For each={listed()}>
            {(o) => {
              const value = () => projectSettingValue(o.key, cfg()!.settings);
              return (
                <li data-key={o.key}>
                  {KEY_LABEL[o.key] ?? o.key.replace(/_/g, " ")} · {value() ? `${value()} · ` : ""}
                  {DOPPEL_ORIGIN_LABEL[o.from]}
                </li>
              );
            }}
          </For>
        </ul>
        <Show when={cfg()!.ignored.length > 0}>
          <p class="mt-1 text-[10px] text-muted-foreground">
            The repository's .raum.toml asked for this and was not allowed to:
          </p>
          <ul
            class="mt-0.5 list-inside list-disc text-[10px] text-muted-foreground"
            data-testid="doppel-ignored"
          >
            <For each={cfg()!.ignored}>{(key) => <li>{doppelIgnoredLabel(key)}</li>}</For>
          </ul>
        </Show>
      </section>
    </Show>
  );
};
