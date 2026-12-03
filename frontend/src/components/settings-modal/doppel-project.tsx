/**
 * Settings → doppel, the part that is about one project: what doppel knows
 * about it (to read, add to and take back), what it learned about the user,
 * and whether it is paused there. What the user told or allowed it is not
 * listed: they ask doppel, and tell it to change, in the chat.
 *
 * The project is picked at the top; it starts on the active one. Nothing
 * else is configured here: what doppel should do or leave is written to it
 * in the chat.
 */

import {
  type Component,
  For,
  Show,
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  onMount,
} from "solid-js";

import {
  DOPPEL_LESSON_KIND_LABEL,
  type DoppelView,
  addDoppelKnowledge,
  doppelFactGroups,
  doppelHydration,
  doppelHydrationLine,
  doppelSkipLabel,
  doppelTempoLabel,
  doppelView,
  forgetDoppelKnowledge,
  forgetDoppelLesson,
  refreshDoppel,
  setDoppelPaused,
  setDoppelProbe,
  studyWithDoppel,
} from "../../lib/doppel";
import { activeProjectSlug, projectStore } from "../../stores/projectStore";
import {
  DOPPEL_QUIET_BUTTON as QUIET_BUTTON,
  DOPPEL_SECTION_LABEL as SECTION_LABEL,
  DOPPEL_TEXT_BUTTON as TEXT_BUTTON,
  DoppelToggle as Toggle,
  doppelReason,
  doppelTry,
} from "../doppel-parts";
import { SettingsPanel, ToggleRow } from "./shared";

/** Facts a topic shows in "What it knows" before "show N more". */
const FACTS_SHOWN = 3;

const INPUT = "settings-control min-w-0 flex-1";

/** What doppel knows about a project and what it learned about the user: to
 *  read, and to take back. */
const ProjectSetup: Component<{ view: DoppelView; onHint: (hint: string | null) => void }> = (
  p,
) => {
  const [fact, setFact] = createSignal("");
  const [asCheck, setAsCheck] = createSignal(false);
  const [shown, setShown] = createSignal<string | null>(null);
  const v = () => p.view;
  const slug = () => v().projectSlug;
  const k = () => v().knowledge;
  const hydration = () => doppelHydration(k());
  const factGroups = createMemo(() => doppelFactGroups(k().facts));
  // Topics whose every fact is shown; the rest show their first few.
  const [openTopics, setOpenTopics] = createSignal<ReadonlySet<string>>(new Set());
  const toggleTopic = (topic: string) =>
    setOpenTopics((cur) => {
      const next = new Set(cur);
      if (!next.delete(topic)) next.add(topic);
      return next;
    });
  const [now, setNow] = createSignal(Date.now());
  onMount(() => {
    const timer = setInterval(() => setNow(Date.now()), 30_000);
    onCleanup(() => clearInterval(timer));
  });
  const addFact = async () => {
    const text = fact().trim();
    if (!text) return;
    const refused = await addDoppelKnowledge(slug(), text, asCheck());
    p.onHint(refused);
    if (!refused) setFact("");
  };
  return (
    <div class="flex flex-col gap-5" data-testid="doppel-setup">
      <SettingsPanel title="What it knows about this project">
        <div class="space-y-2 px-3.5 py-3" data-testid="doppel-knowledge">
          <p
            class="mt-1 text-[13px] text-muted-foreground"
            data-testid="doppel-hydration"
            data-state={hydration().state}
          >
            {doppelHydrationLine(k(), now())}
          </p>
          <For each={factGroups()}>
            {(group) => {
              const open = () => openTopics().has(group.topic);
              // Folding away a single fact saves nothing.
              const folds = () => group.facts.length > FACTS_SHOWN + 1;
              const shownFacts = () =>
                folds() && !open() ? group.facts.slice(0, FACTS_SHOWN) : group.facts;
              return (
                <div class="mt-1.5" data-testid="doppel-fact-group" data-topic={group.topic}>
                  <h4 class={SECTION_LABEL}>{group.label}</h4>
                  <ul class="mt-0.5 space-y-0.5 text-[13px] text-muted-foreground">
                    <For each={shownFacts()}>
                      {(f) => (
                        <li class="flex items-start gap-1" data-testid="doppel-fact">
                          <span class="min-w-0 flex-1 break-words">{f.text}</span>
                          <button
                            type="button"
                            class={QUIET_BUTTON}
                            aria-label={`Forget: ${f.text}`}
                            onClick={() =>
                              doppelTry(forgetDoppelKnowledge(slug(), f.id), "forget it", p.onHint)
                            }
                          >
                            forget
                          </button>
                        </li>
                      )}
                    </For>
                  </ul>
                  <Show when={folds()}>
                    <button
                      type="button"
                      class={`mt-0.5 ${QUIET_BUTTON}`}
                      aria-expanded={open()}
                      data-testid="doppel-fact-more"
                      onClick={() => toggleTopic(group.topic)}
                    >
                      {open() ? "show fewer" : `show ${group.facts.length - FACTS_SHOWN} more`}
                    </button>
                  </Show>
                </div>
              );
            }}
          </For>
          <Show when={k().probes.length > 0}>
            <h4 class={`mt-2 ${SECTION_LABEL}`}>Health checks</h4>
            <ul class="mt-1 space-y-1 text-[13px] text-muted-foreground">
              <For each={k().probes}>
                {(probe) => (
                  <li data-testid="doppel-probe" data-status={probe.status}>
                    <div class="flex items-start gap-1">
                      <button
                        type="button"
                        class="min-w-0 flex-1 text-left focus-ring"
                        aria-expanded={shown() === probe.id}
                        onClick={() => setShown((cur) => (cur === probe.id ? null : probe.id))}
                      >
                        <span class="block break-all font-mono text-[13px] text-foreground">
                          {probe.command}
                        </span>
                        <span class="block">
                          {probe.purpose}
                          {probe.status === "proposed" && " · waiting for your answer"}
                          {probe.status === "denied" && " · you said no"}
                          {probe.status === "allowed" &&
                            (probe.lastRunMs > 0
                              ? probe.lastExit === 0
                                ? " · last run fine"
                                : ` · last run failed (exit ${probe.lastExit ?? "?"})`
                              : " · runs soon")}
                        </span>
                      </button>
                      <Show when={probe.status !== "allowed"}>
                        <button
                          type="button"
                          class={TEXT_BUTTON}
                          aria-label={`Allow health check: ${probe.command}`}
                          onClick={() =>
                            doppelTry(
                              setDoppelProbe(slug(), probe.id, "allowed"),
                              "allow it",
                              p.onHint,
                            )
                          }
                        >
                          Allow
                        </button>
                      </Show>
                      <Show when={probe.status === "allowed"}>
                        <button
                          type="button"
                          class={QUIET_BUTTON}
                          aria-label={`Do not run: ${probe.command}`}
                          onClick={() =>
                            doppelTry(
                              setDoppelProbe(slug(), probe.id, "denied"),
                              "stop it",
                              p.onHint,
                            )
                          }
                        >
                          stop
                        </button>
                      </Show>
                    </div>
                    <Show when={shown() === probe.id && probe.lastOutput}>
                      <pre class="mt-0.5 max-h-32 overflow-auto whitespace-pre-wrap break-all rounded bg-surface-sunken px-1 py-0.5 font-mono text-xs">
                        {probe.lastOutput}
                      </pre>
                    </Show>
                  </li>
                )}
              </For>
            </ul>
          </Show>
          <div class="mt-1 flex gap-1">
            <input
              class={INPUT}
              placeholder={
                asCheck()
                  ? "e.g. fly status -a my-app"
                  : "e.g. production runs on Fly.io, app my-app"
              }
              aria-label={asCheck() ? "New health check" : "New fact"}
              value={fact()}
              onInput={(e) => setFact(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void addFact();
              }}
            />
            <button type="button" class={TEXT_BUTTON} onClick={() => void addFact()}>
              Add
            </button>
          </div>
          <div class="mt-1 flex items-center justify-between gap-2 text-[13px] text-muted-foreground">
            <label class="flex items-center gap-1.5">
              <Toggle label="It is a health check" on={asCheck()} onChange={setAsCheck} />
              it is a read-only command to run
            </label>
            <button
              type="button"
              class={QUIET_BUTTON}
              disabled={v().running || hydration().state === "running"}
              title="Reads this project's docs, the past chats of every harness and its infrastructure files again. Secret files are skipped and credentials removed, so nothing secret reaches the model."
              onClick={() =>
                void studyWithDoppel(slug()).then((skip) =>
                  p.onHint(skip ? doppelSkipLabel(skip) : null),
                )
              }
            >
              study the project again
            </button>
          </div>
        </div>
      </SettingsPanel>

      <SettingsPanel title="What it has learned about you">
        <div class="space-y-2 px-3.5 py-3" data-testid="doppel-lessons">
          <Show
            when={v().lessons.length > 0}
            fallback={
              <p class="mt-1 text-[13px] text-muted-foreground">
                Nothing yet. doppel thinks its reports over once a few have been acted on or
                dismissed.
              </p>
            }
          >
            <ul class="mt-1 space-y-0.5 text-[13px] text-muted-foreground">
              <For each={v().lessons}>
                {(lesson) => (
                  <li class="flex items-start gap-1" data-testid="doppel-lesson">
                    <span class="min-w-0 flex-1 break-words">
                      <span class={SECTION_LABEL}>
                        {DOPPEL_LESSON_KIND_LABEL[lesson.kind] ?? lesson.kind}
                      </span>{" "}
                      {lesson.text}
                    </span>
                    <button
                      type="button"
                      class={QUIET_BUTTON}
                      aria-label={`Forget: ${lesson.text}`}
                      onClick={() =>
                        doppelTry(forgetDoppelLesson(slug(), lesson.id), "forget it", p.onHint)
                      }
                    >
                      forget
                    </button>
                  </li>
                )}
              </For>
            </ul>
          </Show>
        </div>
      </SettingsPanel>
    </div>
  );
};

/** The project part of Settings → doppel. */
export const DoppelProjectSection: Component = () => {
  const projects = () =>
    projectStore.items.filter((p) => !p.hidden || p.slug === activeProjectSlug());
  const [picked, setPicked] = createSignal<string | undefined>(activeProjectSlug());
  const slug = () => (projects().some((p) => p.slug === picked()) ? picked() : projects()[0]?.slug);
  const view = () => doppelView(slug());
  const [hint, setHint] = createSignal<string | null>(null);
  // A project nobody opened this session has no view yet.
  createEffect(() => {
    const s = slug();
    if (s && !doppelView(s)) void refreshDoppel(s);
  });
  createEffect(() => {
    slug();
    setHint(null);
  });
  const pause = (paused: boolean) => {
    const s = slug();
    if (!s) return;
    setHint(null);
    void setDoppelPaused(s, paused).catch((e: unknown) =>
      setHint(`Could not ${paused ? "pause" : "resume"} it: ${doppelReason(e)}`),
    );
  };

  return (
    <Show when={projects().length > 0}>
      <div class="flex flex-col gap-5" data-testid="doppel-project-section">
        <div class="flex items-center justify-between gap-3 pt-2">
          <h2 class="text-sm font-semibold text-foreground">Per project</h2>
          <select
            class="settings-control max-w-[60%]"
            aria-label="Project"
            data-testid="doppel-project-picker"
            onChange={(e) => setPicked(e.currentTarget.value)}
          >
            <For each={projects()}>
              {(p) => (
                <option value={p.slug} selected={p.slug === slug()}>
                  {p.name}
                </option>
              )}
            </For>
          </select>
        </div>
        <Show when={hint()}>
          {(text) => (
            <p class="text-xs text-foreground" role="status" data-testid="doppel-hint">
              {text()}
            </p>
          )}
        </Show>
        <Show
          when={view()}
          keyed={false}
          fallback={
            <p role="status" class="text-xs text-muted-foreground">
              Loading this project…
            </p>
          }
        >
          {(v) => (
            <>
              <SettingsPanel title="This project">
                <div class="settings-list">
                  <ToggleRow
                    label="Pause doppel for this project"
                    description={`It stops looking and checking here until you resume it; what you ask it in the chat still runs. ${doppelTempoLabel(v().tempo)}`}
                    checked={v().paused}
                    onChange={pause}
                  />
                </div>
              </SettingsPanel>
              <ProjectSetup view={v()} onHint={setHint} />
            </>
          )}
        </Show>
      </div>
    </Show>
  );
};
