/**
 * Where this project stands, in the project's own settings under doppel:
 * what doppel saw it commit to (releases, deployments, promises), what the
 * user is working toward, when it was last worked on, what doppel could not
 * check, and what it picks on its own. Read-only: each focus and commitment
 * row has ⋯ → Not right (and Why? on the focus); everything else is said to
 * doppel in the chat. No toggle, no text entry.
 */

import {
  type Component,
  For,
  type JSX,
  Show,
  createResource,
  createSignal,
  onCleanup,
  onMount,
} from "solid-js";
import { listen } from "@tauri-apps/api/event";

import {
  type DoppelCommitment,
  type DoppelFocus,
  type DoppelSituation,
  doppelDate,
  doppelProjectPicture,
  doppelSelectionLine,
  doppelSituationForget,
  doppelWorkStateLabel,
} from "../../lib/doppel";
import {
  DOPPEL_TEXT_BUTTON as TEXT_BUTTON,
  DOPPEL_QUIET_BUTTON as QUIET_BUTTON,
  DoppelMoreGlyph as MoreGlyph,
  doppelTry,
} from "../doppel-parts";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuPortal,
  DropdownMenuTrigger,
} from "../ui/dropdown-menu";
import { SettingsPanel } from "./shared";

/** The inventory's sources, in the words the panel uses. */
const BLIND_WORD: Record<string, string> = {
  releases: "releases",
  deployments: "deployments",
  authors: "issues",
  git: "commits",
  sessions: "agent sessions",
};

const MENU_BUTTON =
  "flex size-6 shrink-0 items-center justify-center rounded-md text-foreground-dim transition-colors hover:bg-hover hover:text-foreground focus-ring";

/** A sentence that ends in exactly one period. */
const sentence = (text: string) => `${text.trim().replace(/[.\s]+$/, "")}.`;

/** When the focus's newest evidence was typed, else when it was set. */
const typedOn = (focus: DoppelFocus) =>
  focus.evidence.reduce((newest, e) => Math.max(newest, e.atMs), 0) || focus.atMs;

/** One row: what it is, the line under it, and its ⋯ menu. */
const Row: Component<{
  testid: string;
  main: JSX.Element;
  sub?: string;
  menu?: JSX.Element;
  children?: JSX.Element;
}> = (p) => (
  <li class="flex items-start gap-1" data-testid={p.testid}>
    <div class="min-w-0 flex-1">
      <p class="break-words text-foreground">{p.main}</p>
      <Show when={p.sub}>
        <p class="break-words">{p.sub}</p>
      </Show>
      {p.children}
    </div>
    {p.menu}
  </li>
);

/** ⋯ beside a row: Why? (the focus only) and Not right. */
const RowMenu: Component<{ label: string; onNotRight: () => void; onWhy?: () => void }> = (p) => (
  <DropdownMenu placement="bottom-end">
    <DropdownMenuTrigger
      as="button"
      type="button"
      class={MENU_BUTTON}
      aria-label={p.label}
      data-testid="doppel-situation-menu"
    >
      <MoreGlyph class="size-3.5" />
    </DropdownMenuTrigger>
    <DropdownMenuPortal>
      <DropdownMenuContent class="ui-sans min-w-40">
        <Show when={p.onWhy}>
          {(why) => (
            <DropdownMenuItem class="text-[13px]" onSelect={() => why()()}>
              Why?
            </DropdownMenuItem>
          )}
        </Show>
        <DropdownMenuItem class="text-[13px]" onSelect={() => p.onNotRight()}>
          Not right
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenuPortal>
  </DropdownMenu>
);

const Situation: Component<{
  slug: string;
  situation: DoppelSituation;
  now: number;
  onHint: (hint: string | null) => void;
}> = (p) => {
  const s = () => p.situation;
  const d = (ms: number) => doppelDate(ms, p.now);
  const [why, setWhy] = createSignal(false);
  /** The Confirmed commitment whose "Not right" waits for a second click. */
  const [confirming, setConfirming] = createSignal<string | null>(null);
  const forget = (id: string) => {
    setConfirming(null);
    doppelTry(doppelSituationForget(p.slug, id), "drop it", p.onHint);
  };
  const notRight = (c: DoppelCommitment) =>
    c.support.state === "confirmed" ? setConfirming(c.id) : forget(c.id);

  const commitmentMain = (c: DoppelCommitment): JSX.Element => {
    switch (c.kind) {
      case "release":
        return `Published: ${c.subject} on ${d(c.atMs)}`;
      case "service":
        return c.id === "service:files" ? (
          "Runs where people use it"
        ) : (
          <>
            Runs at: <code class="font-mono text-[12px]">{c.subject}</code>, last deployed{" "}
            {d(c.atMs)}
          </>
        );
      case "promise":
        return `Promised: “${c.subject}” by ${c.dueMs ? d(c.dueMs) : "no date"}`;
    }
  };
  const commitmentSub = (c: DoppelCommitment): string | undefined => {
    const support = c.support;
    switch (c.kind) {
      case "release":
        switch (support.state) {
          case "confirmed":
            return `People rely on it (you said so on ${d(support.atMs)}).`;
          case "declined":
            return `Nobody relies on it yet (you said so on ${d(support.atMs)}).`;
          case "asked":
            return `Asked on ${d(support.atMs)} whether people rely on it. No answer yet.`;
          case "unasked":
            return "Not asked yet whether people rely on it.";
        }
        return undefined;
      case "service":
        if (c.id === "service:files") return `You said so on ${d(c.atMs)}.`;
        return support.state === "confirmed" ? "People use it (you said so)." : undefined;
      case "promise":
        return `You said so on ${d(c.atMs)}.`;
    }
  };

  return (
    <ul class="space-y-2 text-[13px] text-muted-foreground">
      <Show
        when={s().focus}
        fallback={
          <Row
            testid="doppel-situation-focus"
            main="Working toward: not known"
            sub="Tell doppel in the chat what you are working toward."
          />
        }
      >
        {(focus) => (
          <Row
            testid="doppel-situation-focus"
            main={`Working toward: “${focus().text}”`}
            sub={
              focus().setBy === "owner"
                ? `You said so on ${d(focus().atMs)}.`
                : `A guess from what you typed on ${d(typedOn(focus()))}. Tell doppel in the chat if it is wrong.`
            }
            menu={
              <RowMenu
                label={`More about: ${focus().text}`}
                onWhy={() => setWhy((v) => !v)}
                onNotRight={() => forget("focus")}
              />
            }
          >
            <Show when={why()}>
              <ul class="mt-1 space-y-0.5" data-testid="doppel-situation-why">
                <For each={focus().evidence}>
                  {(e) => (
                    <li class="break-words">
                      {d(e.atMs)}: {e.excerpt}
                    </li>
                  )}
                </For>
              </ul>
            </Show>
          </Row>
        )}
      </Show>

      <For each={s().commitments}>
        {(c) => (
          <Row
            testid="doppel-situation-commitment"
            main={commitmentMain(c)}
            sub={commitmentSub(c)}
            menu={<RowMenu label={`More about: ${c.subject}`} onNotRight={() => notRight(c)} />}
          >
            <Show when={confirming() === c.id}>
              <div class="mt-1 flex flex-wrap items-center gap-1.5" data-testid="doppel-confirm">
                <span>You said people rely on this. Drop it anyway?</span>
                <button type="button" class={TEXT_BUTTON} onClick={() => forget(c.id)}>
                  Drop it
                </button>
                <button type="button" class={QUIET_BUTTON} onClick={() => setConfirming(null)}>
                  Keep it
                </button>
              </div>
            </Show>
          </Row>
        )}
      </For>

      <Show when={s().outside}>
        {(o) => (
          <Row
            testid="doppel-situation-outside"
            main={`${o().people} ${o().people === 1 ? "person" : "people"} outside the project opened issues or pull requests in the last 90 days (newest #${o().newestNumber} on ${d(o().newestMs)}).`}
          />
        )}
      </Show>

      <Row testid="doppel-situation-activity" main={doppelWorkStateLabel(s().state, p.now)} />

      <For each={Object.entries(s().blind)}>
        {([key, reason]) => (
          <Row
            testid="doppel-situation-blind"
            main={`Could not check ${BLIND_WORD[key] ?? key}: ${sentence(reason)}`}
          />
        )}
      </For>

      <Row
        testid="doppel-situation-next"
        main={
          s().next
            ? `Next on its own: ${sentence(doppelSelectionLine(s().next!))}`
            : "Nothing to do on its own right now."
        }
      />
      <Show when={s().last}>
        {(last) => (
          <Row
            testid="doppel-situation-last"
            main={`Last on its own: ${doppelSelectionLine(last())} (${d(last().atMs)}).`}
          />
        )}
      </Show>
    </ul>
  );
};

/** "Where this project stands": read from the project's picture, again
 *  whenever doppel changes something about the project. */
export const DoppelProjectSituation: Component<{ slug: string }> = (props) => {
  const [picture, { refetch }] = createResource(
    () => props.slug,
    (slug) => doppelProjectPicture(slug).catch(() => null),
  );
  const [hint, setHint] = createSignal<string | null>(null);
  const [now, setNow] = createSignal(Date.now());
  onMount(() => {
    const timer = setInterval(() => setNow(Date.now()), 60_000);
    // An event handler: it reads the slug shown when the event arrives.
    // oxlint-disable-next-line solid/reactivity
    const unlisten = listen<{ projectSlug?: string }>("doppel-changed", (ev) => {
      const slug = ev.payload?.projectSlug;
      if (!slug || slug === props.slug) void refetch();
    }).catch(() => undefined);
    onCleanup(() => {
      clearInterval(timer);
      void unlisten.then((stop) => stop?.());
    });
  });

  return (
    <Show when={picture()?.situation}>
      {(situation) => (
        <SettingsPanel title="Where this project stands">
          <div class="space-y-2 px-3.5 py-3" data-testid="doppel-situation">
            <Show when={hint()}>
              {(text) => (
                <p class="text-xs text-foreground" role="status" data-testid="doppel-hint">
                  {text()}
                </p>
              )}
            </Show>
            <Situation slug={props.slug} situation={situation()} now={now()} onHint={setHint} />
            <p class="text-[13px] text-muted-foreground">
              To change any of this, tell doppel in the chat.
            </p>
          </div>
        </SettingsPanel>
      )}
    </Show>
  );
};
