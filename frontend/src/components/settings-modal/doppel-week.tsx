/**
 * What doppel cost and what came of it over the last 7 days, as one line of
 * text: per project in the project's own settings under doppel
 * (`DoppelWeekPanel`), and for all projects under the budget in Settings →
 * doppel (`DoppelWeekTotal`). Below it, what came of the work the developer
 * handed doppel and how long raum was closed, and in a project the jobs
 * those counts rest on. Counted by code (`doppel_week`).
 */

import {
  type Component,
  For,
  Show,
  createResource,
  createSignal,
  onCleanup,
  onMount,
} from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import {
  type DoppelWeek,
  type DoppelWeekLink,
  type DoppelWeekLinkKind,
  type DoppelWeekResults,
  doppelWeekLine,
  doppelWeekTotalLine,
  fetchDoppelWeek,
} from "../../lib/doppel";
import { SettingsPanel } from "./shared";

/** The week of `slug` (`null`: all projects), read again whenever doppel
 *  changes something there. */
function createDoppelWeek(slug: () => string | null) {
  const [week, { refetch }] = createResource(
    () => ({ slug: slug() }),
    ({ slug }) => fetchDoppelWeek(slug),
  );
  onMount(() => {
    // An event handler: it reads the slug shown when the event arrives.
    // oxlint-disable-next-line solid/reactivity
    const unlisten = listen<{ projectSlug?: string }>("doppel-changed", (ev) => {
      const changed = ev.payload?.projectSlug;
      const shown = slug();
      if (!changed || shown === null || changed === shown) void refetch();
    }).catch(() => undefined);
    onCleanup(() => void unlisten.then((stop) => stop?.()));
  });
  return week;
}

const counted = (n: number, one: string, many: string): string => `${n} ${n === 1 ? one : many}`;

/** "14 h", or minutes under an hour. */
function duration(ms: number): string {
  const hours = Math.round(ms / 3_600_000);
  return ms >= 3_600_000 ? `${hours} h` : `${Math.max(1, Math.round(ms / 60_000))} min`;
}

/**
 * What came of the work doppel was given, in one line: `Work you handed
 * over: 2 of 3 done before you asked · you stepped in on 1 · 3 results
 * verified · 1 corrected by you · 1 merge reverted · raum was closed
 * for 14 h`. With nothing handed over there is no rate, and it
 * says so. Parts that are zero are left out; no time saved is claimed.
 */
function resultsLine(r: DoppelWeekResults, unobservedMs: number): string {
  const rate =
    r.eligible > 0 ? `${r.unasked} of ${r.eligible} done before you asked` : "none yet, so no rate";
  return [
    `Work you handed over: ${rate}`,
    r.steppedIn > 0 ? `you stepped in on ${r.steppedIn}` : null,
    r.verified > 0 ? `${counted(r.verified, "result", "results")} verified` : null,
    r.corrected > 0 ? `${r.corrected} corrected by you` : null,
    r.reverted > 0 ? `${counted(r.reverted, "merge", "merges")} reverted` : null,
    r.unnecessary > 0
      ? `${counted(r.unnecessary, "question", "questions")} you marked unnecessary`
      : null,
    unobservedMs > 0 ? `raum was closed for ${duration(unobservedMs)}` : null,
  ]
    .filter((p): p is string => p !== null)
    .join(" · ");
}

const LINK_WORDS: Record<DoppelWeekLinkKind, string> = {
  unasked: "done before you asked",
  stepped_in: "you stepped in",
  corrected: "you corrected it",
  reverted: "reverted",
  unnecessary: "you said doppel need not have asked",
};

const ResultFeedback: Component<{ link: DoppelWeekLink }> = (props) => {
  const [state, setState] = createSignal<"ready" | "saving" | "saved" | "failed">("ready");
  const mark = async () => {
    const link = props.link;
    if (!link.attemptId) return;
    setState("saving");
    try {
      await invoke("doppel_week_feedback", {
        projectSlug: link.projectSlug,
        attemptId: link.attemptId,
        feedback: link.kind === "unasked" ? "incorrect" : "unnecessary",
      });
      setState("saved");
    } catch {
      setState("failed");
    }
  };
  return (
    <Show
      when={
        props.link.attemptId &&
        props.link.title &&
        (props.link.kind === "unasked" || props.link.kind === "stepped_in")
      }
    >
      <button
        type="button"
        class="focus-ring ml-2 underline"
        disabled={state() === "saved" || state() === "saving"}
        onClick={() => void mark()}
      >
        {state() === "saved"
          ? "Recorded"
          : props.link.kind === "unasked"
            ? "Result was wrong"
            : "Question was unnecessary"}
      </button>
      <Show when={state() === "failed"}>
        <span role="alert">Could not save your feedback.</span>
      </Show>
    </Show>
  );
};

/** The week's results under its cost line; with `jobs`, the jobs each count
 *  rests on. Nothing when the backend does not count them. */
const WeekResults: Component<{ week: DoppelWeek; class: string; jobs?: boolean }> = (props) => (
  <Show when={props.week.results}>
    {(r) => (
      <>
        <p class={props.class} data-testid="doppel-week-results">
          {resultsLine(r(), props.week.unobservedMs ?? 0)}
        </p>
        <Show when={props.jobs && r().links.length > 0}>
          <ul
            class="px-3.5 pb-3 text-[12px] text-muted-foreground break-words"
            data-testid="doppel-week-jobs"
          >
            <For each={r().links}>
              {(link) => (
                <li>
                  {link.title ?? "an earlier job"}: {LINK_WORDS[link.kind]}
                  <ResultFeedback link={link} />
                </li>
              )}
            </For>
          </ul>
        </Show>
      </>
    )}
  </Show>
);

/** The project's settings → doppel: its last 7 days. */
export const DoppelWeekPanel: Component<{ slug: string }> = (props) => {
  const week = createDoppelWeek(() => props.slug);
  return (
    <Show when={week()}>
      {(w) => (
        <SettingsPanel title="Last 7 days">
          <p
            class="px-3.5 py-3 text-[13px] text-muted-foreground break-words"
            data-testid="doppel-week"
          >
            {doppelWeekLine(w())}
          </p>
          <WeekResults
            week={w()}
            class="px-3.5 pb-3 text-[13px] text-muted-foreground break-words"
            jobs
          />
        </SettingsPanel>
      )}
    </Show>
  );
};

/** Settings → doppel, under the budget: every project's last 7 days. */
export const DoppelWeekTotal: Component = () => {
  const week = createDoppelWeek(() => null);
  return (
    <Show when={week()}>
      {(w) => (
        <div class="settings-row">
          <div class="flex min-w-0 flex-col gap-1">
            <p class="settings-description" data-testid="doppel-week-total">
              {doppelWeekTotalLine(w())}
            </p>
            <WeekResults week={w()} class="settings-description" />
          </div>
        </div>
      )}
    </Show>
  );
};
