/**
 * What doppel owes in this project, in the project's own settings under
 * doppel: what waits on the user, what doppel follows itself, what an agent
 * or someone else is on, and what was settled this week. Read-only text: a
 * line links to its pull request or run when it has one; what to do about
 * a line is in the chat, in its message's ⋯ menu.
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
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";

import { doppelDutyLine, doppelOwedGroups, doppelProjectPicture } from "../../lib/doppel";
import { SettingsPanel } from "./shared";

export const DoppelOwed: Component<{ slug: string }> = (props) => {
  const [picture, { refetch }] = createResource(
    () => props.slug,
    (slug) => doppelProjectPicture(slug).catch(() => null),
  );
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
  const groups = () => {
    const p = picture();
    return p ? doppelOwedGroups(p) : [];
  };

  return (
    <Show when={picture()}>
      <SettingsPanel title="What doppel owes">
        <div
          class="space-y-2 px-3.5 py-3 text-[13px] text-muted-foreground"
          data-testid="doppel-owed"
        >
          <Show when={groups().length > 0} fallback={<p>Nothing is owed.</p>}>
            <For each={groups()}>
              {(group) => (
                <div data-testid="doppel-owed-group">
                  <p class="text-foreground">{group.heading}</p>
                  <ul>
                    <For each={group.duties}>
                      {(duty) => (
                        <li class="break-words" data-testid="doppel-owed-line">
                          <Show when={duty.link} fallback={doppelDutyLine(duty, now())}>
                            {(link) => (
                              <button
                                type="button"
                                class="text-left underline decoration-dotted underline-offset-2 hover:text-foreground focus-ring"
                                title={`Open ${link()}`}
                                onClick={() => void openUrl(link()).catch(() => undefined)}
                              >
                                {doppelDutyLine(duty, now())}
                              </button>
                            )}
                          </Show>
                        </li>
                      )}
                    </For>
                  </ul>
                </div>
              )}
            </For>
          </Show>
        </div>
      </SettingsPanel>
    </Show>
  );
};
