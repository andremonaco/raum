/**
 * How doppel understands a project, in the project's own settings under
 * doppel (plan 25 §3.15): per life stage what it noted, each note with where
 * it read it, what is true right now, what doppel can and cannot see (with
 * why), and what it has not found yet. Read-only: no toggle, no button. What
 * is missing or wrong is said to doppel in the chat.
 */

import { type Component, For, Show, createResource, onCleanup, onMount } from "solid-js";
import { listen } from "@tauri-apps/api/event";

import {
  type DoppelEntryView,
  type DoppelSight,
  type DoppelStageView,
  type DoppelUnderstanding,
  getDoppelUnderstanding,
} from "../../lib/doppel";
import { DOPPEL_SECTION_LABEL as SECTION_LABEL } from "../doppel-parts";
import { SettingsPanel } from "./shared";

/** The model of project `slug`, read again whenever doppel changes
 *  something about the project. `null` while it cannot be read. */
export function createDoppelUnderstanding(slug: () => string) {
  const [understanding, { refetch }] = createResource(slug, (s) =>
    getDoppelUnderstanding(s).catch(() => null),
  );
  onMount(() => {
    // An event handler: it reads the slug shown when the event arrives.
    // oxlint-disable-next-line solid/reactivity
    const unlisten = listen<{ projectSlug?: string }>("doppel-changed", (ev) => {
      const changed = ev.payload?.projectSlug;
      if (!changed || changed === slug()) void refetch();
    }).catch(() => undefined);
    onCleanup(() => void unlisten.then((stop) => stop?.()));
  });
  return () => understanding() ?? null;
}

/** Why doppel cannot see something, in a few words. */
const cannotSee = (s: DoppelSight): string => {
  switch (s.status) {
    case "waiting":
      return "waiting for your answer in the chat";
    case "unknown":
      return "nobody has found how yet";
    default:
      return s.why ?? "not possible";
  }
};

const Entry: Component<{ entry: DoppelEntryView }> = (p) => (
  <li class="break-words" data-testid="doppel-understanding-entry" data-slot={p.entry.slot}>
    <span class="text-foreground">{p.entry.slotLabel}:</span>{" "}
    {p.entry.absent ? `none here, ${p.entry.text}` : p.entry.text}
    <Show when={p.entry.cites.length > 0}>
      {" "}
      <span class="text-muted-foreground/70" data-testid="doppel-understanding-cite">
        ({p.entry.cites.join(", ")})
      </span>
    </Show>
    <Show when={!p.entry.verified}>
      {" "}
      <span
        class="text-muted-foreground/70"
        title="Read in a chat or in text anyone can write, and not confirmed by a file."
      >
        (not confirmed)
      </span>
    </Show>
    <Show when={p.entry.stale}>
      {" "}
      <span class="text-muted-foreground/70">(the file changed since)</span>
    </Show>
  </li>
);

const Stage: Component<{ stage: DoppelStageView }> = (p) => {
  const sees = () => p.stage.sights.filter((s) => s.status === "allowed");
  const blind = () => p.stage.sights.filter((s) => s.status !== "allowed");
  return (
    <section class="space-y-1" data-testid="doppel-understanding-stage" data-stage={p.stage.stage}>
      <h4 class={SECTION_LABEL}>{p.stage.label}</h4>
      <p class="text-[13px] text-foreground">{p.stage.line}</p>
      <ul class="space-y-0.5 text-[13px] text-muted-foreground">
        <For each={p.stage.entries}>{(entry) => <Entry entry={entry} />}</For>
      </ul>
      <Show when={p.stage.now.length > 0}>
        <p class="text-[13px] text-muted-foreground" data-testid="doppel-understanding-now">
          Right now: {p.stage.now.join("; ")}
        </p>
      </Show>
      <Show when={sees().length > 0}>
        <p class="text-[13px] text-muted-foreground" data-testid="doppel-understanding-sees">
          Sees:{" "}
          {sees()
            .map((s) => s.what)
            .join("; ")}
        </p>
      </Show>
      <Show when={blind().length > 0}>
        <p class="text-[13px] text-muted-foreground" data-testid="doppel-understanding-blind">
          Cannot see:{" "}
          {blind()
            .map((s) => `${s.what} (${cannotSee(s)})`)
            .join("; ")}
        </p>
      </Show>
      <Show when={p.stage.recipe}>
        {(r) => (
          <p class="text-[13px] text-muted-foreground" data-testid="doppel-understanding-recipe">
            Releases are checked against the steps you approved from {r().learnedFrom}:{" "}
            {r().steps.join("; ")}
          </p>
        )}
      </Show>
      <Show when={p.stage.gaps.length > 0}>
        <p class="text-[13px] text-muted-foreground" data-testid="doppel-understanding-gaps">
          Not found yet: {p.stage.gaps.join("; ")}
        </p>
      </Show>
    </section>
  );
};

/** "How doppel understands this project". */
export const DoppelProjectUnderstanding: Component<{ understanding: DoppelUnderstanding }> = (
  p,
) => (
  <SettingsPanel title="How doppel understands this project">
    <div class="space-y-3 px-3.5 py-3" data-testid="doppel-understanding">
      <Show when={p.understanding.studying}>
        {(what) => (
          <p class="text-[13px] text-muted-foreground" data-testid="doppel-understanding-studying">
            Studying it now: {what()}
          </p>
        )}
      </Show>
      <Show when={p.understanding.overviewMs === null && !p.understanding.studying}>
        <p class="text-[13px] text-muted-foreground">
          doppel is still getting to know this project. Much below is not known yet.
        </p>
      </Show>
      <Show when={p.understanding.filesOnly}>
        <p class="text-[13px] text-muted-foreground" data-testid="doppel-understanding-files-only">
          The last study did not finish, so this is only what raum could read from the files.
        </p>
      </Show>
      <For each={p.understanding.stages}>{(stage) => <Stage stage={stage} />}</For>
      <p class="text-[13px] text-muted-foreground">
        If something here is missing or wrong, tell doppel in the chat.
      </p>
    </div>
  </SettingsPanel>
);
