/** One Tauri listener for the project view and its optional chat sections. */
import { getOwner, onCleanup } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

const readers = new Set<(slug?: string) => void>();
let listening: Promise<void> | undefined;

export function projectReader<T>(
  command: string,
  apply: (slug: string, value: T) => void,
  allProjects?: () => string[],
) {
  const active = new Map<string, number>();
  const applied = new Map<string, number>();
  let seq = 0;

  async function refresh(slug: string): Promise<void> {
    const sent = ++seq;
    const value = await invoke<T | null>(command, { projectSlug: slug }).catch(() => null);
    if (value == null || sent <= (applied.get(slug) ?? 0)) return;
    applied.set(slug, sent);
    apply(slug, value);
  }

  function changed(slug?: string) {
    if (slug) {
      if (allProjects || active.has(slug)) void refresh(slug);
    } else {
      for (const project of allProjects?.() ?? active.keys()) void refresh(project);
    }
  }

  function subscribe() {
    readers.add(changed);
    return (listening ??= listen<{ projectSlug?: string }>("doppel-changed", (event) => {
      for (const read of readers) read(event.payload?.projectSlug);
    })
      .then(() => undefined)
      .catch(() => {
        listening = undefined;
      }));
  }

  function watch(slug: string) {
    void subscribe();
    if (!active.has(slug)) void refresh(slug);
    active.set(slug, (active.get(slug) ?? 0) + 1);
    if (getOwner())
      onCleanup(() => {
        const remaining = (active.get(slug) ?? 1) - 1;
        if (remaining) active.set(slug, remaining);
        else active.delete(slug);
      });
  }

  return {
    refresh,
    watch,
    subscribe,
    watched: () => active.keys(),
    // A write supersedes every read sent before its answer.
    supersede: (slug: string) => applied.set(slug, seq),
    reset() {
      readers.delete(changed);
      applied.clear();
      active.clear();
    },
  };
}
