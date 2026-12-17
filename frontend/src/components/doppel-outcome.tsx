/**
 * A result doppel owns ("Get raum 0.3.0 ready for release by Friday"), as
 * one job in the chat that changes in place (`lib/doppelOutcome.ts`): where
 * it stands and who acts next, when doppel looks again, the question it
 * needs answered with its answers as buttons under it, the release pull
 * request, each required check with the evidence it rests on, a correction
 * doppel prepared, and, folded under **Terms**, what the owner said, what is
 * checked and where doppel stops. What can be done about it is in the quiet
 * ⋯ menu: change the terms, pause or resume, take a check over or hand it
 * back, close or cancel it.
 *
 * Rendering only reads. Only the owner's click sends a control, with the
 * terms revision they saw; a form opened under older terms cannot save.
 * Nothing here merges, tags, publishes or deploys: the release stays the
 * owner's.
 */

import {
  type Component,
  For,
  Show,
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  untrack,
} from "solid-js";
import { openUrl } from "@tauri-apps/plugin-opener";

import type { ProjectListItem } from "../stores/projectStore";
import { doppelClock, doppelInline } from "../lib/doppel";
import {
  DOPPEL_OUTCOME_ACTOR,
  DOPPEL_OUTCOME_CHECK,
  DOPPEL_OUTCOME_WHAT,
  type DoppelOutcomeAmend,
  type DoppelOutcomeControl,
  type DoppelOutcomeMenuItem,
  type DoppelOutcomeTerms,
  type DoppelOutcomeTone,
  type DoppelOutcomeView,
  controlDoppelOutcome,
  doppelOutcome,
  doppelOutcomeAmend,
  doppelOutcomeCandidateWhere,
  doppelOutcomeChoices,
  doppelOutcomeClosureLine,
  doppelOutcomeHeldBack,
  doppelOutcomeLive,
  doppelOutcomeMenu,
  doppelOutcomeNextLine,
  doppelOutcomePending,
  doppelOutcomePreparedLine,
  doppelOutcomeStatus,
  doppelOutcomeTerms,
  doppelOutcomeTermsChange,
  doppelOutcomeTermsLine,
  doppelOutcomeVerifiedLine,
  doppelOutcomes,
  doppelOutcomesShown,
  watchDoppelOutcomes,
} from "../lib/doppelOutcome";
import {
  DOPPEL_TEXT_BUTTON,
  DoppelMoreGlyph as MoreGlyph,
  doppelReason,
  doppelTry,
} from "./doppel-parts";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuPortal,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "./ui/dropdown-menu";
import "./doppel-outcome.css";

type Hint = (hint: string | null) => void;

const LINK = "underline decoration-dotted underline-offset-2 hover:text-foreground focus-ring";
/** Keeps a project's slug and an outcome's id apart in one key. */
const SEP = "\u0000";

/** Text with `code` spans, the way the chat shows them. */
const Code: Component<{ text: string }> = (p) => (
  <For each={doppelInline(p.text)}>
    {(run) => (
      <Show when={run.code} fallback={run.text}>
        <code class="rounded bg-surface-sunken px-1 py-px font-mono text-[11.5px]">{run.text}</code>
      </Show>
    )}
  </For>
);

/** Open a link the backend made; only `https`. */
function open(url: string | undefined): void {
  if (url?.startsWith("https://")) void openUrl(url).catch(() => undefined);
}

const capitalized = (s: string) => `${s.charAt(0).toUpperCase()}${s.slice(1)}`;

/** The state's word beside the title, in the tones of the chat's jobs. */
const StateMark: Component<{ tone: DoppelOutcomeTone; label: string }> = (p) => (
  <span
    class="inline-flex shrink-0 items-center gap-1.5 text-[12px] font-medium"
    classList={{
      "text-warning": p.tone === "needs",
      "text-success": p.tone === "done",
      "text-muted-foreground": p.tone !== "needs" && p.tone !== "done",
    }}
    data-testid="doppel-outcome-state"
    data-tone={p.tone}
  >
    <span
      class="size-[7px] shrink-0 rounded-[2px] bg-current"
      classList={{ "doppel-pulse": p.tone === "working" }}
      aria-hidden="true"
    />
    {p.label}
  </span>
);

/** The terms as the owner changes them: version, day and agreed blockers.
 *  Saved against the revision it was opened at; once the terms moved on, it
 *  waits for a fresh start from them. */
const AmendForm: Component<{
  view: DoppelOutcomeView;
  opened: { revision: number; initial: DoppelOutcomeTerms };
  now: number;
  busy: boolean;
  onSave: (control: DoppelOutcomeAmend) => void;
  onRestart: () => void;
  onClose: () => void;
}> = (p) => {
  const initial = untrack(() => p.opened.initial);
  const [version, setVersion] = createSignal(initial.version);
  const [dueDate, setDueDate] = createSignal(initial.dueDate);
  const [blockers, setBlockers] = createSignal(initial.blockers.join("\n"));
  const [error, setError] = createSignal<string | null>(null);
  const ended = () => !doppelOutcomeLive(p.view.state);
  const stale = () => p.view.revision !== p.opened.revision;
  const save = (e: Event) => {
    e.preventDefault();
    if (ended() || stale() || p.busy) return;
    const got = doppelOutcomeAmend(
      initial,
      { version: version(), dueDate: dueDate(), blockers: blockers() },
      p.now,
    );
    if ("error" in got) {
      setError(got.error);
      return;
    }
    setError(null);
    p.onSave(got.control);
  };
  return (
    <form
      class="mt-2.5 space-y-2 text-[12.5px]"
      aria-label="Change the terms"
      data-testid="doppel-outcome-amend"
      onSubmit={save}
    >
      <label class="block">
        <span class="text-muted-foreground">Version</span>
        <input
          class="doppel-outcome-input focus-ring mt-0.5"
          aria-label="Version"
          name="version"
          placeholder="0.3.0"
          autocomplete="off"
          value={version()}
          onInput={(e) => setVersion(e.currentTarget.value)}
        />
      </label>
      <label class="block">
        <span class="text-muted-foreground">Ready by (end of day; empty for no date)</span>
        <input
          class="doppel-outcome-input focus-ring mt-0.5"
          aria-label="Ready by (end of day, empty for no date)"
          name="dueDate"
          placeholder="YYYY-MM-DD"
          inputmode="numeric"
          autocomplete="off"
          value={dueDate()}
          onInput={(e) => setDueDate(e.currentTarget.value)}
        />
      </label>
      <label class="block">
        <span class="text-muted-foreground">
          Agreed blockers, one per line (at most five; only you settle them)
        </span>
        <textarea
          class="doppel-outcome-input focus-ring mt-0.5"
          name="blockers"
          rows={3}
          value={blockers()}
          onInput={(e) => setBlockers(e.currentTarget.value)}
        />
      </label>
      <Show when={ended()}>
        <p class="text-muted-foreground" role="status" data-testid="doppel-outcome-amend-ended">
          It has ended: its terms no longer change.
        </p>
      </Show>
      <Show when={!ended() && stale()}>
        <p class="text-warning" role="status" data-testid="doppel-outcome-amend-stale">
          The terms changed while this was open (revision {p.view.revision} now), so what you typed
          would answer older terms.{" "}
          <button type="button" class={LINK} onClick={() => p.onRestart()}>
            Start again from them
          </button>
        </p>
      </Show>
      <Show when={error()}>
        {(text) => (
          <p class="text-destructive" role="status" data-testid="doppel-outcome-amend-error">
            {text()}
          </p>
        )}
      </Show>
      <p class="text-muted-foreground">
        Changing them gives me no new permissions; what was read under the old terms no longer
        counts toward ready.
      </p>
      <div class="flex items-center gap-1.5">
        <button
          type="submit"
          class={DOPPEL_TEXT_BUTTON}
          disabled={ended() || stale() || p.busy}
          data-testid="doppel-outcome-amend-save"
        >
          Save the terms
        </button>
        <button
          type="button"
          class="doppel-job-toggle px-1.5 focus-ring"
          onClick={() => p.onClose()}
        >
          Keep them as they are
        </button>
      </div>
    </form>
  );
};

/** One outcome as a job. Exported for tests; the chat shows it through
 *  `DoppelOutcomeJobs`. */
export const DoppelOutcomeJob: Component<{
  view: DoppelOutcomeView;
  project: ProjectListItem;
  /** Say the project's name: more than one project's work is shown. */
  named: boolean;
  now: number;
  onHint: Hint;
}> = (p) => {
  const [termsOpen, setTermsOpen] = createSignal(false);
  const [amending, setAmending] = createSignal<{
    revision: number;
    initial: DoppelOutcomeTerms;
  } | null>(null);
  const status = () => doppelOutcomeStatus(p.view);
  const live = () => doppelOutcomeLive(p.view.state);
  const busy = () => doppelOutcomePending(p.view.id);
  const menu = () => doppelOutcomeMenu(p.view);
  const choices = () => doppelOutcomeChoices(p.view);
  const blockers = () => p.view.blockers;
  const termsLine = () => doppelOutcomeTermsLine(p.view, doppelOutcomeTermsChange(p.view.id));

  /** The owner's click, at the revision on screen. */
  const send = (control: DoppelOutcomeControl) =>
    doppelTry(
      controlDoppelOutcome(p.project.slug, { id: p.view.id, revision: p.view.revision }, control),
      DOPPEL_OUTCOME_WHAT[control.action],
      p.onHint,
    );
  const openAmend = () => {
    setAmending({ revision: p.view.revision, initial: doppelOutcomeTerms(p.view) });
    setTermsOpen(true);
  };
  /** New terms, at the revision the form was opened at: older than the
   *  terms in force, the backend refuses them. */
  const saveAmend = (control: DoppelOutcomeAmend) => {
    const opened = amending();
    if (!opened) return;
    void controlDoppelOutcome(
      p.project.slug,
      { id: p.view.id, revision: opened.revision },
      control,
    ).then(
      () => setAmending(null),
      (e: unknown) => p.onHint(`Could not ${DOPPEL_OUTCOME_WHAT.amend}: ${doppelReason(e)}`),
    );
  };
  const choose = (item: DoppelOutcomeMenuItem) => {
    if (item.control.action === "amend") openAmend();
    else send(item.control);
  };

  return (
    <article
      class="doppel-job"
      data-testid="doppel-outcome-job"
      data-outcome={p.view.id}
      data-state={status().tone}
      data-outcome-state={p.view.state}
      data-revision={p.view.revision}
      aria-label={p.view.title}
    >
      <span
        class="doppel-job-sigil font-mono font-semibold"
        style={{ color: p.project.color }}
        aria-hidden="true"
      >
        {p.project.sigil}
      </span>
      <div class="min-w-0">
        <div class="flex min-h-5 items-center gap-2 text-[12px] text-muted-foreground">
          <Show when={p.named}>
            <span class="min-w-0 truncate" data-testid="doppel-outcome-project">
              {p.project.name}
            </span>
          </Show>
          <span class="ml-auto shrink-0 tabular-nums" data-testid="doppel-outcome-at">
            {p.view.updatedAtMs <= p.now ? doppelClock(p.view.updatedAtMs) : ""}
          </span>
          <Show when={menu().length > 0}>
            <DropdownMenu placement="bottom-end">
              <DropdownMenuTrigger
                as="button"
                type="button"
                class="-mr-1 flex size-5 shrink-0 items-center justify-center rounded-md text-foreground-dim transition-colors hover:bg-hover hover:text-foreground focus-ring"
                aria-label={`Actions for: ${p.view.title}`}
                data-testid="doppel-outcome-menu"
              >
                <MoreGlyph class="size-3.5" />
              </DropdownMenuTrigger>
              <DropdownMenuPortal>
                <DropdownMenuContent class="ui-sans min-w-56">
                  <For each={menu()}>
                    {(group, i) => (
                      <>
                        <Show when={i() > 0}>
                          <DropdownMenuSeparator />
                        </Show>
                        <For each={group}>
                          {(item) => (
                            <DropdownMenuItem
                              class="text-[13px]"
                              disabled={busy()}
                              data-testid="doppel-outcome-action"
                              data-action={item.action}
                              onSelect={() => choose(item)}
                            >
                              {item.label}
                            </DropdownMenuItem>
                          )}
                        </For>
                      </>
                    )}
                  </For>
                </DropdownMenuContent>
              </DropdownMenuPortal>
            </DropdownMenu>
          </Show>
        </div>

        <h3
          class="mt-0.5 flex flex-wrap items-center gap-x-2.5 gap-y-0.5 text-[15px] font-semibold leading-snug tracking-[-0.005em] text-foreground"
          data-testid="doppel-outcome-title"
        >
          <span class="min-w-0">{p.view.title}</span>
          <StateMark tone={status().tone} label={status().label} />
        </h3>
        <Show when={p.view.dueLabel}>
          {(due) => (
            <p class="text-[12px] text-muted-foreground" data-testid="doppel-outcome-due">
              By {due()}, end of day
              <Show when={p.view.overdue}>
                {" · "}
                <span class="text-warning" data-testid="doppel-outcome-overdue">
                  the date has passed; it stays as you said it
                </span>
              </Show>
            </p>
          )}
        </Show>

        <div class="doppel-job-body">
          <Show when={doppelOutcomeNextLine(p.view, p.now)}>
            {(line) => (
              <p class="mt-1 text-foreground-subtle" data-testid="doppel-outcome-next">
                {line()}
              </p>
            )}
          </Show>
          <Show when={doppelOutcomeHeldBack(p.view)}>
            {(why) => (
              <p
                class="mt-0.5 text-[12.5px] text-muted-foreground"
                data-testid="doppel-outcome-held"
              >
                Held back: {why()}.
              </p>
            )}
          </Show>
          <Show when={live() && p.view.state !== "paused" ? p.view.decision : undefined}>
            {(d) => (
              <p
                class="mt-1.5 whitespace-pre-wrap break-words text-foreground"
                data-testid="doppel-outcome-decision"
                data-kind={d().kind}
              >
                <Code text={d().text} />
              </p>
            )}
          </Show>
          <Show when={termsLine()}>
            {(line) => (
              <p
                class="mt-1.5 text-[12.5px] text-muted-foreground"
                data-testid="doppel-outcome-terms-changed"
              >
                {line()}
              </p>
            )}
          </Show>
          <Show when={doppelOutcomeClosureLine(p.view)}>
            {(line) => (
              <p class="mt-1 text-foreground-subtle" data-testid="doppel-outcome-closure">
                {line()}
              </p>
            )}
          </Show>

          <Show when={p.view.candidate}>
            {(c) => (
              <button
                type="button"
                class="doppel-job-pr focus-ring"
                title={c().url ? `Open ${c().url}` : undefined}
                disabled={!c().url.startsWith("https://")}
                data-testid="doppel-outcome-pr"
                data-state={c().state}
                onClick={() => open(c().url)}
              >
                <span class="font-semibold text-foreground">#{c().number}</span>
                <span class="min-w-0 truncate text-foreground-subtle">
                  <Code text={doppelOutcomeCandidateWhere(c())} />
                </span>
                <span class="col-start-2 col-end-[-1] text-[12px] text-muted-foreground">
                  The release pull request
                </span>
              </button>
            )}
          </Show>

          <ul
            class="doppel-outcome-checks"
            aria-label="What ready needs"
            data-testid="doppel-outcome-checks"
          >
            <For each={p.view.checks}>
              {(c) => (
                <li data-testid="doppel-outcome-check" data-key={c.key} data-status={c.status}>
                  <span class="doppel-outcome-mark" data-status={c.status} aria-hidden="true">
                    {DOPPEL_OUTCOME_CHECK[c.status].mark}
                  </span>
                  <span class="min-w-0 break-words">
                    <span class="text-foreground">
                      <Code text={capitalized(c.label)} />
                    </span>
                    <span class="sr-only">: {DOPPEL_OUTCOME_CHECK[c.status].word}</span>
                    <Show when={c.text}>
                      {" — "}
                      <span data-testid="doppel-outcome-evidence">
                        <Code text={c.text} />
                      </span>
                    </Show>
                    <Show
                      when={c.held}
                      fallback={
                        <Show when={c.status !== "satisfied" && live()}>
                          {` · next: ${DOPPEL_OUTCOME_ACTOR[c.nextActor]}`}
                        </Show>
                      }
                    >
                      <span data-testid="doppel-outcome-held-check">
                        {" · yours until you hand it back"}
                      </span>
                    </Show>
                    <Show when={c.url?.startsWith("https://") ? c.url : undefined}>
                      {(url) => (
                        <>
                          {" · "}
                          <button
                            type="button"
                            class={LINK}
                            title={`Open ${url()}`}
                            data-testid="doppel-outcome-evidence-link"
                            onClick={() => open(url())}
                          >
                            open
                          </button>
                        </>
                      )}
                    </Show>
                  </span>
                  <span class="shrink-0 tabular-nums text-foreground-dim">
                    {c.observedAtMs != null && c.observedAtMs <= p.now
                      ? doppelClock(c.observedAtMs)
                      : ""}
                  </span>
                </li>
              )}
            </For>
          </ul>

          <Show when={p.view.prepared}>
            {(prepared) => (
              <p
                class="mt-2 text-[12.5px] text-muted-foreground"
                data-testid="doppel-outcome-prepared"
                data-state={prepared().state}
              >
                <Code text={doppelOutcomePreparedLine(prepared())} />
              </p>
            )}
          </Show>
          <Show when={p.view.verified}>
            {(v) => (
              <p class="mt-1.5 text-[12.5px] text-success" data-testid="doppel-outcome-verified">
                {doppelOutcomeVerifiedLine(v(), p.now)}
              </p>
            )}
          </Show>
          <Show when={live()}>
            <p class="mt-1.5 text-[12px] text-muted-foreground" data-testid="doppel-outcome-stop">
              {p.view.stop}
            </p>
          </Show>
        </div>

        <div class="mt-2.5 flex flex-wrap items-center gap-1.5">
          <Show when={choices().length > 0}>
            <div class="flex flex-wrap gap-1.5" data-testid="doppel-outcome-choices">
              <For each={choices()}>
                {(c) => (
                  <button
                    type="button"
                    class="doppel-chip focus-ring"
                    data-primary={c.primary ? "" : undefined}
                    data-action={c.action}
                    aria-label={`${c.label}: ${p.view.title}`}
                    disabled={busy()}
                    onClick={() => send(c.control)}
                  >
                    {c.label}
                  </button>
                )}
              </For>
            </div>
          </Show>
          <div class="ml-auto flex items-center gap-3">
            <button
              type="button"
              class="doppel-job-toggle focus-ring"
              aria-expanded={termsOpen()}
              data-testid="doppel-outcome-terms-toggle"
              onClick={() => setTermsOpen((v) => !v)}
            >
              Terms
            </button>
          </div>
        </div>

        <Show when={termsOpen()}>
          <dl class="doppel-outcome-terms" data-testid="doppel-outcome-terms">
            <dt>You said</dt>
            <dd data-testid="doppel-outcome-said">“{p.view.said}”</dd>
            <dt>Result</dt>
            <dd>{p.view.title}</dd>
            <dt>By</dt>
            <dd>{p.view.dueLabel ? `${p.view.dueLabel}, end of day` : "no date"}</dd>
            <dt>I check</dt>
            <dd data-testid="doppel-outcome-scope">
              <Code text={p.view.scope} />
            </dd>
            <Show when={blockers().length > 0}>
              <dt>Agreed blockers</dt>
              <dd>{blockers().join("; ")}</dd>
            </Show>
            <dt>I stop</dt>
            <dd>{p.view.stop}</dd>
            <dt>Revision</dt>
            <dd data-testid="doppel-outcome-revision">{p.view.revision}</dd>
          </dl>
          <Show when={amending()} keyed>
            {(opened) => (
              <AmendForm
                view={p.view}
                opened={opened}
                now={p.now}
                busy={busy()}
                onSave={saveAmend}
                onRestart={openAmend}
                onClose={() => setAmending(null)}
              />
            )}
          </Show>
        </Show>
      </div>
    </article>
  );
};

/**
 * The outcomes of the projects the chat shows, each one job, after the
 * conversation's rows and oldest change first: every live one, and an
 * ended one for a day after it ended. Mounting it reads them
 * (`doppel_outcomes`) and nothing else.
 */
export const DoppelOutcomeJobs: Component<{
  projects: readonly ProjectListItem[];
  /** Say each job's project: more than one project's work is shown. */
  named: boolean;
  onHint: Hint;
  /** The chat's clock; without it, its own. */
  now?: number;
}> = (p) => {
  createEffect(() => {
    for (const project of p.projects) watchDoppelOutcomes(project.slug);
  });
  const [clock, setClock] = createSignal(Date.now());
  const timer = setInterval(() => setClock(Date.now()), 30_000);
  onCleanup(() => clearInterval(timer));
  const now = () => p.now ?? clock();
  const keys = createMemo(() =>
    p.projects
      .flatMap((project) =>
        doppelOutcomesShown(doppelOutcomes(project.slug), now()).map((o) => ({
          key: `${project.slug}${SEP}${o.id}`,
          at: o.updatedAtMs,
        })),
      )
      .sort((a, b) => a.at - b.at)
      .map((x) => x.key),
  );
  return (
    <For each={keys()}>
      {(key) => {
        const [slug = "", id = ""] = key.split(SEP);
        const view = () => doppelOutcome(slug, id);
        const project = () => p.projects.find((x) => x.slug === slug);
        return (
          <Show when={view()}>
            {(v) => (
              <Show when={project()}>
                {(proj) => (
                  <li
                    class="doppel-row"
                    data-kind="outcome"
                    data-testid="doppel-outcome-row"
                    data-outcome={id}
                  >
                    <DoppelOutcomeJob
                      view={v()}
                      project={proj()}
                      named={p.named}
                      now={now()}
                      onHint={p.onHint}
                    />
                  </li>
                )}
              </Show>
            )}
          </Show>
        );
      }}
    </For>
  );
};
