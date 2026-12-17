/**
 * Recurring work doppel learned from the owner, and how it replies, in the
 * places it already speaks (`lib/doppelWorkflow.ts`):
 *
 *   • the chat: its question to take over a CI workflow's failures gets Yes
 *     and No under it (`doppelWorkflowChoices`), the rest of what can be done
 *     sits in the ⋯ menu of that question and of each failure's job
 *     (`DoppelWorkflowMenuItems`), the failures it rests on unfold under the
 *     question (`DoppelWorkflowEvidence`), and a failure's job says what the
 *     accepted responsibility did there (`DoppelWorkflowJobNote`);
 *   • the project's settings, under what it has learned about you
 *     (`DoppelWorkflowLearned`): each responsibility with what it rests on
 *     and what came of it, and the reply detail in force, why, and the
 *     owner's choice here and for every project.
 *
 * Only the owner's click changes any of it. The backend says every answer
 * in the chat, so nothing here says it again.
 */

import { type Component, For, Show, createEffect, createSignal } from "solid-js";
import { openUrl } from "@tauri-apps/plugin-opener";

import { doppelInline } from "../lib/doppel";
import {
  DOPPEL_REPLY_DETAIL_LABEL,
  DOPPEL_RESPONSIBILITY_ACTION_LABEL,
  DOPPEL_RESPONSIBILITY_ACTION_WHAT,
  type DoppelReplyChange,
  type DoppelReplyDetail,
  type DoppelReplyView,
  type DoppelResponsibility,
  type DoppelResponsibilityAction,
  type DoppelWorkflowRun,
  answerDoppelResponsibility,
  changeDoppelReplyDetail,
  doppelCitedLine,
  doppelReplyLine,
  doppelReplyShareable,
  doppelResponsibilityMenu,
  doppelResponsibilityState,
  doppelVerdictWords,
  doppelWorkflow,
  doppelWorkflowDay,
  doppelWorkflowExamples,
  doppelWorkflowPending,
  doppelWorkflowRunLine,
  doppelWorkflowRunState,
  doppelWorkflowWhat,
  watchDoppelWorkflow,
} from "../lib/doppelWorkflow";
import {
  DOPPEL_QUIET_BUTTON as QUIET_BUTTON,
  DOPPEL_SECTION_LABEL as SECTION_LABEL,
  DOPPEL_TEXT_BUTTON as TEXT_BUTTON,
  doppelTry,
} from "./doppel-parts";
import { DropdownMenuItem } from "./ui/dropdown-menu";

type Hint = (hint: string | null) => void;

const LINK = "underline decoration-dotted underline-offset-2 hover:text-foreground focus-ring";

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

/** The owner's click; a refusal is said as "Could not …: why". */
function answer(
  slug: string,
  r: DoppelResponsibility,
  action: DoppelResponsibilityAction,
  onHint: Hint,
): void {
  doppelTry(
    answerDoppelResponsibility(slug, r, action),
    DOPPEL_RESPONSIBILITY_ACTION_WHAT[action],
    onHint,
  );
}

/** The question's answers, for the chat's buttons: Yes first, the one it
 *  suggests, then No. Empty once it is answered. */
export function doppelWorkflowChoices(
  slug: string,
  r: DoppelResponsibility,
  onHint: Hint,
): { label: string; run: () => void }[] {
  return (["adopt", "decline"] as const)
    .filter((action) => r.actions.includes(action))
    .map((action) => ({
      label: DOPPEL_RESPONSIBILITY_ACTION_LABEL[action],
      run: () => answer(slug, r, action, onHint),
    }));
}

/** What the question's buttons are about, for their labels. */
export const doppelWorkflowAbout = (r: DoppelResponsibility): string =>
  `investigating ${doppelWorkflowWhat(r).replaceAll("`", "")}`;

/** A ⋯ menu's items for a responsibility: the failures behind it, where the
 *  menu can unfold them, then stop, ask again, undo and forget as it allows. */
export const DoppelWorkflowMenuItems: Component<{
  slug: string;
  responsibility: DoppelResponsibility;
  onHint: Hint;
  behind?: { shown: boolean; toggle: () => void };
}> = (p) => (
  <>
    <Show when={doppelWorkflowExamples(p.responsibility).length > 0 ? p.behind : undefined}>
      {(behind) => (
        <DropdownMenuItem class="text-[13px]" onSelect={() => behind().toggle()}>
          {behind().shown ? "Hide the failures behind it" : "Show the failures behind it"}
        </DropdownMenuItem>
      )}
    </Show>
    <For each={doppelResponsibilityMenu(p.responsibility)}>
      {(action) => (
        <DropdownMenuItem
          class="text-[13px]"
          disabled={doppelWorkflowPending(p.responsibility.id)}
          data-testid="doppel-workflow-action"
          data-action={action}
          onSelect={() => answer(p.slug, p.responsibility, action, p.onHint)}
        >
          {DOPPEL_RESPONSIBILITY_ACTION_LABEL[action]}
        </DropdownMenuItem>
      )}
    </For>
  </>
);

/** Whether a responsibility has anything for a ⋯ menu. */
export const doppelWorkflowHasMenu = (r: DoppelResponsibility, behind: boolean): boolean =>
  doppelResponsibilityMenu(r).length > 0 || (behind && doppelWorkflowExamples(r).length > 0);

/** The failures a responsibility rests on: when each failed, its run (a
 *  click opens it), its commit, what the investigation decided and what the
 *  owner did to start it. */
export const DoppelWorkflowEvidence: Component<{
  responsibility: DoppelResponsibility;
  now: number;
}> = (p) => (
  <ul
    class="mt-1.5 space-y-1 text-[12px] text-muted-foreground"
    aria-label="The failures behind it"
    data-testid="doppel-workflow-examples"
  >
    <For each={doppelWorkflowExamples(p.responsibility)}>
      {(e) => (
        <li
          class="break-words border-l-2 border-border-strong pl-2"
          data-testid="doppel-workflow-example"
          data-disposition={e.disposition}
        >
          {doppelWorkflowDay(e.failedAtMs, p.now)} ·{" "}
          <Show when={e.url} fallback={`run ${e.runId}`}>
            {(url) => (
              <button
                type="button"
                class={`text-left ${LINK}`}
                title={`Open ${url()}`}
                onClick={() => void openUrl(url()).catch(() => undefined)}
              >
                run {e.runId}
              </button>
            )}
          </Show>{" "}
          · commit <code class="font-mono">{e.commit}</code> · {doppelVerdictWords(e.verdict)}
          <Show when={e.request}>{(c) => <> · {doppelCitedLine(c())}</>}</Show>
        </li>
      )}
    </For>
  </ul>
);

/** What an accepted responsibility did about the failure a job is about. */
export const DoppelWorkflowJobNote: Component<{
  responsibility: DoppelResponsibility;
  run: DoppelWorkflowRun;
}> = (p) => (
  <p
    class="mt-2 text-[12.5px] text-muted-foreground"
    data-testid="doppel-workflow-run"
    data-state={p.run.state}
  >
    <Code text={doppelWorkflowRunLine(p.responsibility, p.run)} />
  </p>
);

/** The short words of the settings' buttons. */
const SETTINGS_LABEL: Partial<Record<DoppelResponsibilityAction, string>> = {
  stop: "stop",
  reopen: "ask again",
  undo: "undo",
  forget: "forget",
};

/** One responsibility in the project's settings: what it is, where it
 *  stands, and, unfolded, the failures it rests on and what came of it. */
const ResponsibilityRow: Component<{
  slug: string;
  r: DoppelResponsibility;
  onHint: Hint;
}> = (p) => {
  const [open, setOpen] = createSignal(false);
  const now = Date.now();
  const what = () => doppelWorkflowWhat(p.r);
  const plainWhat = () => what().replaceAll("`", "");
  return (
    <li data-testid="doppel-responsibility" data-status={p.r.status}>
      <div class="flex items-start gap-1">
        <button
          type="button"
          class="min-w-0 flex-1 text-left focus-ring"
          aria-expanded={open()}
          onClick={() => setOpen((v) => !v)}
        >
          <span class="block text-foreground">
            <Code text={`F${what().slice(1)}`} />
          </span>
          <span class="block" data-testid="doppel-responsibility-state">
            {p.r.repo ? `${p.r.repo} · ` : ""}
            {doppelResponsibilityState(p.r, now)}
          </span>
        </button>
        <For each={doppelResponsibilityMenu(p.r)}>
          {(action) => (
            <button
              type="button"
              class={QUIET_BUTTON}
              disabled={doppelWorkflowPending(p.r.id)}
              aria-label={`${DOPPEL_RESPONSIBILITY_ACTION_LABEL[action]}: ${plainWhat()}`}
              onClick={() => answer(p.slug, p.r, action, p.onHint)}
            >
              {SETTINGS_LABEL[action] ?? action}
            </button>
          )}
        </For>
      </div>
      <Show when={open()}>
        <Show when={doppelWorkflowExamples(p.r).length > 0}>
          <DoppelWorkflowEvidence responsibility={p.r} now={now} />
        </Show>
        <Show when={p.r.runs.length > 0}>
          <ul class="mt-1.5 space-y-0.5 text-[12px]" aria-label="What it did since">
            <For each={p.r.runs}>
              {(run) => (
                <li data-testid="doppel-responsibility-run" data-state={run.state}>
                  {doppelWorkflowDay(run.atMs, now)} · {doppelWorkflowRunState(run)}
                </li>
              )}
            </For>
          </ul>
        </Show>
      </Show>
    </li>
  );
};

const PROJECT_CHOICES: readonly (DoppelReplyDetail | null)[] = [null, "concise", "detailed"];

/** How doppel replies in the project and why: the owner's choice here wins,
 *  then what their own remarks here settle, then their choice for every
 *  project. Only the choice itself ever goes to another project. */
const ReplyDetailRows: Component<{ slug: string; reply: DoppelReplyView; onHint: Hint }> = (p) => {
  const now = Date.now();
  const change = (c: DoppelReplyChange, what: string) =>
    doppelTry(changeDoppelReplyDetail(p.slug, c), what, p.onHint);
  return (
    <div class="mt-2" data-testid="doppel-reply-detail">
      <h4 class={SECTION_LABEL}>Its replies</h4>
      <p class="mt-0.5 text-[13px] text-muted-foreground" data-testid="doppel-reply-line">
        {doppelReplyLine(p.reply)}
      </p>
      <div
        class="mt-1 flex flex-wrap items-center gap-1 text-[13px] text-muted-foreground"
        role="group"
        aria-label="Replies in this project"
      >
        <span>Here:</span>
        <For each={PROJECT_CHOICES}>
          {(d) => (
            <button
              type="button"
              class={QUIET_BUTTON}
              classList={{ "bg-selected text-foreground": p.reply.project === d }}
              aria-pressed={p.reply.project === d}
              onClick={() => {
                if (p.reply.project !== d) change({ action: "project", detail: d }, "change it");
              }}
            >
              {d === null ? "as learned" : DOPPEL_REPLY_DETAIL_LABEL[d]}
            </button>
          )}
        </For>
      </div>
      <Show when={p.reply.evidence.length > 0}>
        <div class="mt-1.5 flex items-start gap-1 text-[12px] text-muted-foreground">
          <ul class="min-w-0 flex-1 space-y-0.5" aria-label="What it learned this from">
            <For each={p.reply.evidence}>
              {(c) => (
                <li class="break-words" data-testid="doppel-reply-evidence">
                  {c.atMs > 0 ? `${doppelWorkflowDay(c.atMs, now)} · ` : ""}
                  {doppelCitedLine(c)}
                </li>
              )}
            </For>
          </ul>
          <button
            type="button"
            class={QUIET_BUTTON}
            aria-label="Forget what it learned about replies here"
            onClick={() => change({ action: "forget" }, "forget it")}
          >
            forget
          </button>
        </div>
      </Show>
      <Show when={p.reply.shared}>
        {(d) => (
          <div
            class="mt-1.5 flex items-start gap-1 text-[13px] text-muted-foreground"
            data-testid="doppel-reply-shared"
          >
            <span class="min-w-0 flex-1">
              In every project: {DOPPEL_REPLY_DETAIL_LABEL[d()]} replies, where a project settles
              nothing of its own.
            </span>
            <button
              type="button"
              class={QUIET_BUTTON}
              aria-label="Stop using it in every project"
              onClick={() => change({ action: "unshare" }, "stop it")}
            >
              stop
            </button>
          </div>
        )}
      </Show>
      <Show when={doppelReplyShareable(p.reply)}>
        {(d) => (
          <div
            class="mt-1.5 flex items-start gap-1 text-[13px] text-muted-foreground"
            data-testid="doppel-reply-share"
          >
            <span class="min-w-0 flex-1">
              Use {DOPPEL_REPLY_DETAIL_LABEL[d()]} replies in every project? Only that choice goes
              there: nothing you said here and nothing about this project.
            </span>
            <button
              type="button"
              class={TEXT_BUTTON}
              onClick={() => change({ action: "share", detail: d() }, "use it everywhere")}
            >
              Use everywhere
            </button>
          </div>
        )}
      </Show>
    </div>
  );
};

/** The project's settings, under what it has learned about you: the work it
 *  asked to take over, and its replies. Nothing until the backend answered. */
export const DoppelWorkflowLearned: Component<{ slug: string; onHint: Hint }> = (p) => {
  createEffect(() => watchDoppelWorkflow(p.slug));
  const view = () => doppelWorkflow(p.slug);
  return (
    <Show when={view()}>
      {(v) => (
        <div data-testid="doppel-workflow-learned">
          <Show when={v().responsibilities.length > 0}>
            <div class="mt-2" data-testid="doppel-responsibilities">
              <h4 class={SECTION_LABEL}>Work it asked to take over</h4>
              <ul class="mt-1 space-y-1 text-[13px] text-muted-foreground">
                <For each={v().responsibilities}>
                  {(r) => <ResponsibilityRow slug={p.slug} r={r} onHint={p.onHint} />}
                </For>
              </ul>
            </div>
          </Show>
          <ReplyDetailRows slug={p.slug} reply={v().reply} onHint={p.onHint} />
        </div>
      )}
    </Show>
  );
};
