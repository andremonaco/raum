/**
 * What doppel cost and what came of it over the last 7 days, as one line of
 * text: per project in the project's own settings under doppel
 * (`DoppelWeekPanel`), and for all projects under the budget in Settings →
 * doppel (`DoppelWeekTotal`). Read-only; counted by code (`doppel_week`).
 */

import { type Component, Show, createResource, onCleanup, onMount } from "solid-js";
import { listen } from "@tauri-apps/api/event";

import { doppelWeekLine, doppelWeekTotalLine, fetchDoppelWeek } from "../../lib/doppel";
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
          <p class="settings-description" data-testid="doppel-week-total">
            {doppelWeekTotalLine(w())}
          </p>
        </div>
      )}
    </Show>
  );
};
