/**
 * doppel, per project, in two places:
 *
 *   • `DoppelProjectsPanel` — Settings → doppel: every project with a switch
 *     for whether doppel watches it. A name and a switch, nothing else: how
 *     hard doppel works on a project is its own business, not shown here.
 *   • `DoppelProjectKnowledge` — the project's own settings, under doppel:
 *     what doppel owes there (`DoppelOwed`), what it cost and what came
 *     of it in the last 7 days (`DoppelWeekPanel`), where the project stands
 *     (`DoppelProjectSituation`), how doppel
 *     understands it (`DoppelProjectUnderstanding`, read-only), what else it
 *     noted (to read, add to and take back) and what it learned about the
 *     user there.
 *
 * What the user told or allowed doppel is listed in neither: they ask it,
 * and tell it to change, in the chat.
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
  doppelLearningCountsLine,
  doppelLessonStanding,
  addDoppelKnowledge,
  doppelFactGroups,
  doppelHydration,
  doppelHydrationLine,
  doppelIsModelTopic,
  doppelSkipLabel,
  doppelView,
  forgetDoppelKnowledge,
  forgetDoppelLesson,
  refreshDoppel,
  setDoppelLogTarget,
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
import { DoppelOwed } from "./doppel-owed";
import { DoppelProjectSituation } from "./doppel-situation";
import { DoppelProjectUnderstanding, createDoppelUnderstanding } from "./doppel-understanding";
import { DoppelWeekPanel } from "./doppel-week";
import { SettingsPanel } from "./shared";

/** Facts a topic shows in "What it knows" before "show N more". */
const FACTS_SHOWN = 3;

const INPUT = "settings-control min-w-0 flex-1";

/** What doppel knows about a project and what it learned about the user: to
 *  read, and to take back. Once the overview was shown (`modelled`), what
 *  the project is and how it runs lives in the project model above, and
 *  this keeps the rest: recent work it noted, and what the developer added. */
const ProjectSetup: Component<{
  view: DoppelView;
  modelled: boolean;
  onHint: (hint: string | null) => void;
}> = (p) => {
  const [fact, setFact] = createSignal("");
  const [asCheck, setAsCheck] = createSignal(false);
  const [shown, setShown] = createSignal<string | null>(null);
  const v = () => p.view;
  const slug = () => v().projectSlug;
  const k = () => v().knowledge;
  const hydration = () => doppelHydration(k());
  const facts = createMemo(() =>
    p.modelled
      ? k().facts.filter(
          (f) =>
            f.origin === "developer_typed" ||
            f.origin === "developer_click" ||
            !doppelIsModelTopic(f.topic),
        )
      : k().facts,
  );
  const factGroups = createMemo(() => doppelFactGroups(facts()));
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
      <SettingsPanel
        title={p.modelled ? "Recent work it noted" : "What it knows about this project"}
      >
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
                          <span class="min-w-0 flex-1 break-words">
                            {f.text}
                            <Show when={f.origin === "model_from_outside_text"}>
                              {" "}
                              <span
                                class="text-muted-foreground/70"
                                title="Read in text anyone can write. It does not change how doppel works here."
                                data-testid="doppel-fact-unverified"
                              >
                                (unverified)
                              </span>
                            </Show>
                          </span>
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
                          {probe.status !== "denied" &&
                            probe.paused &&
                            ` · paused: ${probe.paused}`}
                          {probe.status === "proposed" &&
                            !probe.paused &&
                            " · waiting for your answer in the chat"}
                          {probe.status === "denied" && " · you said no"}
                          {probe.status === "allowed" &&
                            !probe.paused &&
                            (probe.lastRunMs > 0
                              ? probe.lastExit === 0
                                ? " · last run fine"
                                : ` · last run failed (exit ${probe.lastExit ?? "?"})`
                              : " · runs soon")}
                        </span>
                      </button>
                      {/* One doppel proposes is allowed in the chat's question;
                          here only one the user said no to can be allowed again. */}
                      <Show when={probe.status === "denied" && !probe.paused}>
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
          {/* Where it counts errors. Allowed only in the chat's check
              question; here the owner can stop one or remove it. */}
          <Show when={(k().logTargets ?? []).length > 0}>
            <h4 class={`mt-2 ${SECTION_LABEL}`}>Logs it reads</h4>
            <ul class="mt-1 space-y-1 text-[13px] text-muted-foreground">
              <For each={k().logTargets ?? []}>
                {(target) => (
                  <li
                    class="flex items-start gap-1"
                    data-testid="doppel-log-target"
                    data-status={target.status}
                  >
                    <span class="min-w-0 flex-1 break-words">
                      <span class="text-foreground">{target.label}</span>
                      {target.status === "proposed" && " · waiting for your answer in the chat"}
                      {target.status === "denied" && " · you said no"}
                      {target.status === "allowed" &&
                        (target.failing ? ` · cannot read: ${target.failing}` : " · reading")}
                    </span>
                    <Show when={target.status === "allowed"}>
                      <button
                        type="button"
                        class={QUIET_BUTTON}
                        aria-label={`Stop reading: ${target.label}`}
                        onClick={() =>
                          doppelTry(
                            setDoppelLogTarget(slug(), target.id, "denied"),
                            "stop it",
                            p.onHint,
                          )
                        }
                      >
                        stop
                      </button>
                    </Show>
                    <button
                      type="button"
                      class={QUIET_BUTTON}
                      aria-label={`Remove: ${target.label}`}
                      onClick={() =>
                        doppelTry(
                          setDoppelLogTarget(slug(), target.id, "removed"),
                          "remove it",
                          p.onHint,
                        )
                      }
                    >
                      remove
                    </button>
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
                      <Show when={doppelLessonStanding(lesson)}>
                        {(standing) => (
                          <span
                            class="block text-[11px] text-foreground-subtle"
                            data-testid="doppel-lesson-standing"
                          >
                            {standing()}
                          </span>
                        )}
                      </Show>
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
          <Show
            when={(() => {
              const c = v().learningCounts;
              return c && Object.values(c).some((n) => n > 0) ? c : undefined;
            })()}
          >
            {(c) => (
              <p class="text-[12px] text-foreground-subtle" data-testid="doppel-learning-counts">
                {doppelLearningCountsLine(c())}
              </p>
            )}
          </Show>
        </div>
      </SettingsPanel>
    </div>
  );
};

/** A project nobody opened this session has no view yet. */
function loadMissing(slug: string | undefined): void {
  if (slug && !doppelView(slug)) void refreshDoppel(slug);
}

/** Settings → doppel: every project, and whether doppel watches it. */
export const DoppelProjectsPanel: Component = () => {
  const projects = () =>
    projectStore.items.filter((p) => !p.hidden || p.slug === activeProjectSlug());
  const [hint, setHint] = createSignal<string | null>(null);
  createEffect(() => projects().forEach((p) => loadMissing(p.slug)));
  const watch = (slug: string, on: boolean) => {
    setHint(null);
    void setDoppelPaused(slug, !on).catch((e: unknown) =>
      setHint(`Could not ${on ? "resume" : "pause"} it: ${doppelReason(e)}`),
    );
  };

  return (
    <Show when={projects().length > 0}>
      <SettingsPanel title="Projects">
        <div class="settings-list" data-testid="doppel-projects">
          <For each={projects()}>
            {(project) => {
              const view = () => doppelView(project.slug);
              const on = () => view() !== undefined && !view()!.paused;
              return (
                <button
                  type="button"
                  role="switch"
                  aria-checked={on()}
                  aria-label={`doppel watches ${project.name}`}
                  disabled={!view()}
                  class="settings-row settings-toggle w-full text-left enabled:hover:bg-hover disabled:opacity-50"
                  data-testid="doppel-project-row"
                  data-project={project.slug}
                  onClick={() => watch(project.slug, !on())}
                >
                  <span class="flex min-w-0 items-center gap-2.5">
                    <span
                      class="w-4 shrink-0 text-center font-mono text-[13px] font-semibold"
                      style={{ color: project.color }}
                      aria-hidden="true"
                    >
                      {project.sigil}
                    </span>
                    <span class="settings-row-title min-w-0 truncate font-medium">
                      {project.name}
                    </span>
                  </span>
                  <span class="settings-switch" aria-hidden="true" />
                </button>
              );
            }}
          </For>
          <Show when={hint()}>
            {(text) => (
              <div class="settings-row">
                <p class="text-xs text-foreground" role="status" data-testid="doppel-hint">
                  {text()}
                </p>
              </div>
            )}
          </Show>
          <div class="settings-row">
            <p class="settings-description">
              What you ask doppel in the chat runs for a project that is off, too. What it knows
              about a project is in that project's own settings, under doppel.
            </p>
          </div>
        </div>
      </SettingsPanel>
    </Show>
  );
};

/** The project's settings → doppel: what doppel knows about this project. */
export const DoppelProjectKnowledge: Component<{ slug: string }> = (props) => {
  const view = () => doppelView(props.slug);
  const [hint, setHint] = createSignal<string | null>(null);
  const understanding = createDoppelUnderstanding(() => props.slug);
  createEffect(() => loadMissing(props.slug));

  return (
    <div class="flex flex-col gap-5" data-testid="doppel-project-section">
      <DoppelOwed slug={props.slug} />
      <DoppelWeekPanel slug={props.slug} />
      <DoppelProjectSituation slug={props.slug} />
      <Show when={understanding()}>
        {(u) => <DoppelProjectUnderstanding understanding={u()} />}
      </Show>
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
          <ProjectSetup
            view={v()}
            modelled={(understanding()?.overviewMs ?? null) !== null}
            onHint={setHint}
          />
        )}
      </Show>
    </div>
  );
};
