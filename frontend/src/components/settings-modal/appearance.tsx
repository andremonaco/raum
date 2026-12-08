import { Component, For, Show, createSignal, onCleanup } from "solid-js";

import { cx } from "~/lib/cva";
import {
  DEFAULT_THEME_ID,
  THEME_CATALOG,
  beginThemePreview,
  endThemePreview,
  getCurrentTheme,
  pickCustomThemeFile,
  previewThemeId,
  setCustomThemePath,
  setThemeId,
  subscribeThemeChange,
  type ThemeCatalogEntry,
} from "~/lib/theme/themeController";

import { CheckIcon, ChevronDownIcon, ChevronRightIcon } from "../icons";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuPortal,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "../ui/dropdown-menu";
import { SettingsPanel } from "./shared";

/**
 * Curated VSCode theme picker. Drives `lib/theme/themeController` —
 * persistence + terminal/CodeMirror retheme — while keeping the picker UI
 * pattern identical to the Notifications "Sound" dropdown so the two
 * sibling Appearance pickers feel familiar.
 *
 * Custom themes (BYO) live behind a dedicated "Load custom .json…" item
 * that opens the Tauri dialog plugin, reads the file via `file_read`,
 * normalizes it through the same pipeline as catalog themes, and
 * persists the path to `AppearanceConfig.custom_theme_path` so it
 * survives across launches.
 */
const ThemePickerSection: Component = () => {
  const [selectedId, setSelectedId] = createSignal<string>(
    getCurrentTheme()?.id ?? DEFAULT_THEME_ID,
  );
  const [selectedLabel, setSelectedLabel] = createSignal<string>(
    getCurrentTheme()?.label ?? "raum Default Dark",
  );
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [showAttribution, setShowAttribution] = createSignal(false);
  const [terminal, setTerminal] = createSignal(getCurrentTheme()?.terminal);

  // The controller fires after every successful theme apply (boot,
  // catalog pick, or custom load). Mirror its state into local signals so
  // the trigger label and the active-row check stay in sync regardless of
  // who initiated the change.
  const unsubscribe = subscribeThemeChange((next) => {
    setSelectedId(next.id);
    setSelectedLabel(next.label);
    setTerminal(next.terminal);
    setError(null);
  });
  onCleanup(() => unsubscribe());

  const dark: ThemeCatalogEntry[] = THEME_CATALOG.filter((e) => e.type === "dark");
  const light: ThemeCatalogEntry[] = THEME_CATALOG.filter((e) => e.type === "light");

  const isCustom = () => selectedId().startsWith("custom:");

  const pickCurated = async (id: string): Promise<void> => {
    if (busy()) return;
    setBusy(true);
    setError(null);
    try {
      // The theme may already be live via the hover preview; `setThemeId`
      // is still the right call — it overrides any preview session and
      // handles the persist. Broadcasting an already-current theme is a
      // cheap no-op in the subscribers.
      await setThemeId(id);
    } catch (e) {
      console.warn("setThemeId failed", e);
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const pickCustom = async (): Promise<void> => {
    if (busy()) return;
    setBusy(true);
    setError(null);
    try {
      const path = await pickCustomThemeFile();
      if (!path) return;
      await setCustomThemePath(path);
    } catch (e) {
      console.warn("setCustomThemePath failed", e);
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  /**
   * Fire a preview for the given theme id. Swallows errors so a broken
   * catalog entry doesn't tear down the picker.
   */
  const hoverPreview = (id: string): void => {
    void previewThemeId(id).catch((e) => console.warn("previewThemeId failed", e));
  };

  /**
   * Called when the dropdown opens/closes. On open we snapshot the current
   * theme (so we can restore it on dismiss); on close we restore unless
   * `pickCurated` already committed (in which case `setThemeId` cleared the
   * preview session and `endThemePreview` is a no-op).
   */
  const onDropdownOpenChange = (open: boolean): void => {
    if (open) {
      beginThemePreview();
    } else {
      endThemePreview(false);
    }
  };

  const triggerLabel = (): string => (isCustom() ? `Custom: ${selectedLabel()}` : selectedLabel());

  return (
    <SettingsPanel title="Theme">
      <div class="settings-list">
        <div class="px-3.5 py-3">
          <pre
            aria-label="Sample terminal output"
            class="overflow-x-auto rounded-md border border-border bg-terminal-bg px-3 py-3 font-mono text-xs leading-relaxed text-terminal-fg"
          >
            <span style={{ color: terminal()?.cyan ?? "var(--info)" }}>~/raum $</span> git status
            --short --branch{"\n"}
            <span style={{ color: terminal()?.cyan ?? "var(--info)" }}>## main...origin/main</span>
            {"\n"}
            <span style={{ color: terminal()?.red ?? "var(--destructive)" }}> M</span>
            {"  frontend/src/app.tsx\n"}
            <span style={{ color: terminal()?.green ?? "var(--success)" }}>A </span>
            {"  docs/settings.md"}
          </pre>
        </div>
        <div class="settings-row">
          <div class="min-w-0">
            <p class="settings-row-title font-medium">Color theme</p>
            <p class="settings-description">Preview a theme before applying it.</p>
          </div>
          <DropdownMenu onOpenChange={onDropdownOpenChange}>
            <DropdownMenuTrigger
              as="button"
              type="button"
              disabled={busy()}
              aria-label={`Color theme: ${triggerLabel()}`}
              class="settings-control flex w-56 max-w-full items-center justify-between gap-2 text-left hover:bg-hover"
            >
              <span class="truncate">{triggerLabel()}</span>
              <ChevronDownIcon class="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
            </DropdownMenuTrigger>
            <DropdownMenuPortal>
              <DropdownMenuContent class="settings-menu max-h-[320px] min-w-[var(--kb-popper-anchor-width)] overflow-y-auto">
                <div class="px-2 py-1 text-[11px] uppercase tracking-wider text-muted-foreground/70">
                  Dark
                </div>
                <For each={dark}>
                  {(entry) => (
                    <DropdownMenuItem
                      class="text-[13px]"
                      onSelect={() => void pickCurated(entry.id)}
                      onMouseEnter={() => hoverPreview(entry.id)}
                      onFocus={() => hoverPreview(entry.id)}
                    >
                      <CheckIcon
                        class={cx(
                          "size-3.5",
                          selectedId() === entry.id ? "opacity-100" : "opacity-0",
                        )}
                      />
                      <span>{entry.label}</span>
                    </DropdownMenuItem>
                  )}
                </For>
                <DropdownMenuSeparator />
                <div class="px-2 py-1 text-[11px] uppercase tracking-wider text-muted-foreground/70">
                  Light
                </div>
                <For each={light}>
                  {(entry) => (
                    <DropdownMenuItem
                      class="text-[13px]"
                      onSelect={() => void pickCurated(entry.id)}
                      onMouseEnter={() => hoverPreview(entry.id)}
                      onFocus={() => hoverPreview(entry.id)}
                    >
                      <CheckIcon
                        class={cx(
                          "size-3.5",
                          selectedId() === entry.id ? "opacity-100" : "opacity-0",
                        )}
                      />
                      <span>{entry.label}</span>
                    </DropdownMenuItem>
                  )}
                </For>
                <DropdownMenuSeparator />
                <DropdownMenuItem class="text-[13px]" onSelect={() => void pickCustom()}>
                  <CheckIcon class={cx("size-3.5", isCustom() ? "opacity-100" : "opacity-0")} />
                  <span>Load custom .json…</span>
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenuPortal>
          </DropdownMenu>
        </div>

        <Show when={error()}>
          <p role="alert" class="px-3.5 py-2 text-xs text-destructive">
            {error()}
          </p>
        </Show>

        <button
          type="button"
          onClick={() => setShowAttribution((v) => !v)}
          aria-expanded={showAttribution()}
          class="settings-row settings-toggle w-full justify-start! rounded-b-lg text-left text-xs text-muted-foreground hover:bg-hover hover:text-foreground"
        >
          <ChevronRightIcon
            class="size-3.5 shrink-0 transition-transform"
            classList={{ "rotate-90": showAttribution() }}
            aria-hidden="true"
          />
          {showAttribution() ? "Hide" : "Show"} attributions
        </button>
        <Show when={showAttribution()}>
          <div class="settings-description px-3.5 py-3">
            <p class="mb-1">
              Curated themes are sourced from{" "}
              <code class="font-mono text-muted-foreground/90">tm-themes</code> (Shiki). Each theme
              retains its upstream license — see{" "}
              <code class="font-mono text-muted-foreground/90">
                frontend/src/themes/catalog/LICENSES/
              </code>{" "}
              for full attributions.
            </p>
            <ul class="grid gap-x-3 gap-y-0.5 sm:grid-cols-2">
              <For each={THEME_CATALOG.filter((e) => e.sourceVersion !== "local")}>
                {(e) => (
                  <li class="truncate">
                    {e.label} <span class="text-muted-foreground/60">— MIT</span>
                  </li>
                )}
              </For>
            </ul>
          </div>
        </Show>
      </div>
    </SettingsPanel>
  );
};

export const AppearanceSection: Component = ThemePickerSection;
