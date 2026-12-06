/**
 * ⋯ Show examples on a message about an error a log target showed (plan 60,
 * operate): the redacted example lines of that one error, in a popover by
 * the message. They are fetched by a command when asked
 * (`doppel_log_samples`) and never posted to the conversation, so no chat
 * turn ever reads them.
 */

import { type Component, For, Show } from "solid-js";

import { Popover, PopoverContent, PopoverPortal } from "./ui/popover";

/** Examples asked for on message `seq` of project `slug`; `lines` is null
 *  while they load. */
export interface DoppelSamplesShown {
  slug: string;
  seq: number;
  lines: string[] | null;
}

export const DoppelSamples: Component<{
  lines: string[] | null;
  /** The message they are about. */
  anchor: () => HTMLElement | undefined;
  onClose: () => void;
}> = (p) => (
  <Popover
    open
    onOpenChange={(open) => {
      if (!open) p.onClose();
    }}
    anchorRef={p.anchor}
    placement="bottom-start"
  >
    <PopoverPortal>
      <PopoverContent class="ui-sans w-[28rem] max-w-[90vw] p-3" data-testid="doppel-samples">
        <p class="text-[12px] font-medium text-foreground">Examples from the logs</p>
        <Show
          when={p.lines}
          fallback={<p class="mt-1 text-[12px] text-muted-foreground">Reading them…</p>}
        >
          {(lines) => (
            <Show
              when={lines().length > 0}
              fallback={
                <p class="mt-1 text-[12px] text-muted-foreground">
                  No examples now. The error is gone, or doppel no longer reads these logs.
                </p>
              }
            >
              <ul class="mt-1.5 max-h-64 space-y-1 overflow-auto">
                <For each={lines()}>
                  {(line) => (
                    <li>
                      <pre class="whitespace-pre-wrap break-all rounded bg-surface-sunken px-1.5 py-1 font-mono text-[11px] text-foreground">
                        {line}
                      </pre>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
          )}
        </Show>
        <p class="mt-1.5 text-[11px] text-muted-foreground">
          Secrets removed. Shown only here, not added to the chat.
        </p>
      </PopoverContent>
    </PopoverPortal>
  </Popover>
);
