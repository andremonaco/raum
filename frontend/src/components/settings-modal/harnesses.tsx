import { Component, For, Show, createEffect, createResource, createSignal, on } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { openUrl, revealItemInDir } from "@tauri-apps/plugin-opener";

import { cx } from "~/lib/cva";
import { GITHUB_COMMANDS, type GhStatus } from "~/lib/githubTypes";
import { tildify } from "~/lib/pathDisplay";
import { permissionState } from "../../lib/notificationCenter";
import {
  harnessHealth,
  harnessReport,
  installHarness,
  refreshHarnessReport,
  runHarnessSelftest,
  scanHarnessInstallState,
  type ConfigPathEntry,
  type HarnessStatus,
} from "../../stores/harnessStatusStore";
import { activeProjectSlug, projectStore } from "../../stores/projectStore";

import {
  CheckIcon,
  ChevronDownIcon,
  HARNESS_ICONS,
  LoaderIcon,
  type HarnessIconKind,
} from "../icons";
import { kindDisplayLabel } from "../../lib/agentKind";
import {
  COMMIT_DEFAULT_TIER,
  COMMIT_HARNESSES,
  commitConfig,
  commitHarnessPreference,
  commitTier,
  loadCommitHarnessPreference,
  setCommitHarnessPreference,
  setCommitModel,
  type CommitHarness,
  type CommitTier,
} from "../sidebar/commit-harness";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuPortal,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "../ui/dropdown-menu";

import { SettingsPanel, StatusPill, ToggleRow } from "./shared";
import { HARNESS_ENTRIES, INSTALL_COMMANDS } from "./constants";
import { copyToClipboard, pathsReady } from "./utils";

/** Wire shape mirroring `raum_core::harness::HarnessModel`. */
interface HarnessModel {
  id: string;
  label: string;
  supportedEfforts: string[];
  defaultEffort?: string | null;
}

const HarnessStatusBadge: Component<{
  status: HarnessStatus | undefined;
  loading: boolean;
}> = (props) => {
  // While the probe is in flight we hide any stale cached status and show a
  // spinner — navigating to the Harnesses section always re-probes, and the
  // user's expectation is "see loading, then see result".
  const resolved = () => (props.loading ? undefined : props.status);
  return (
    <Show
      when={resolved()}
      fallback={
        <span
          class="inline-flex size-4 shrink-0 items-center justify-center rounded-full bg-muted/30 text-muted-foreground"
          title="Checking…"
          aria-label="Checking"
        >
          <LoaderIcon class="size-3 animate-spin" />
        </span>
      }
    >
      {(s) => (
        <Show when={s().found} fallback={<StatusPill tone="error">Not installed</StatusPill>}>
          <Show
            when={s().meetsMinimum === false}
            fallback={
              <span
                class="inline-flex size-4 shrink-0 items-center justify-center rounded-full bg-success/15 text-success"
                title="Installed"
                aria-label="Installed"
              >
                <CheckIcon class="size-3" />
              </span>
            }
          >
            <StatusPill tone="warn">Out of date</StatusPill>
          </Show>
        </Show>
      )}
    </Show>
  );
};

const InstallPanel: Component<{
  kind: HarnessIconKind;
  docsUrl: string | null;
}> = (props) => {
  const command = () => INSTALL_COMMANDS[props.kind] ?? null;
  const [copied, setCopied] = createSignal(false);
  const [openingDocs, setOpeningDocs] = createSignal(false);
  let copyTimer: ReturnType<typeof setTimeout> | undefined;

  const handleCopy = async () => {
    const cmd = command();
    if (!cmd) return;
    const ok = await copyToClipboard(cmd);
    if (ok) {
      setCopied(true);
      if (copyTimer) clearTimeout(copyTimer);
      copyTimer = setTimeout(() => setCopied(false), 1500);
    }
  };

  const handleOpenDocs = async () => {
    if (!props.docsUrl) return;
    setOpeningDocs(true);
    try {
      await openUrl(props.docsUrl);
    } catch (e) {
      console.warn("openUrl failed", e);
    } finally {
      setOpeningDocs(false);
    }
  };

  return (
    <div class="mt-1 flex flex-col gap-1.5 rounded-md border border-warning/30 bg-warning/5 px-2.5 py-2">
      <p class="text-xs font-medium text-warning">Install this harness</p>
      <Show when={command()}>
        {(cmd) => (
          <div class="flex items-center gap-1.5 rounded bg-background/60 px-2 py-1">
            <code class="flex-1 truncate font-mono text-xs text-foreground" title={cmd()}>
              {cmd()}
            </code>
            <button
              type="button"
              class="shrink-0 rounded-md border border-border bg-background px-1.5 py-0.5 text-[11px] uppercase tracking-wide text-foreground transition-colors hover:bg-accent"
              onClick={() => void handleCopy()}
            >
              {copied() ? "Copied" : "Copy"}
            </button>
          </div>
        )}
      </Show>
      <Show when={props.docsUrl}>
        {(url) => (
          <button
            type="button"
            class="self-start rounded-md border border-warning/40 bg-warning/10 px-2 py-0.5 text-xs text-warning transition-colors hover:bg-warning/20 disabled:pointer-events-none disabled:opacity-45"
            onClick={() => void handleOpenDocs()}
            disabled={openingDocs()}
          >
            {openingDocs() ? "Opening…" : `Open install docs ↗`}
            <span class="sr-only"> — {url()}</span>
          </button>
        )}
      </Show>
    </div>
  );
};

/**
 * Small "open-in-Finder" button next to a path. Uses the Tauri opener
 * plugin's `revealItemInDir`, which opens Finder/Explorer/Nautilus and
 * highlights the file (no need to compute the parent directory
 * ourselves). Keyboard-accessible via the native `<button>` focus
 * ring.
 */
const RevealPathRow: Component<{ entry: ConfigPathEntry }> = (props) => {
  const reveal = async () => {
    try {
      await revealItemInDir(props.entry.path);
    } catch (e) {
      console.warn("revealItemInDir failed", e);
    }
  };
  const statusTone = () => {
    if (!props.entry.exists) return "text-muted-foreground";
    return props.entry.raumManaged ? "text-success" : "text-warning";
  };
  const statusLabel = () => {
    if (!props.entry.exists) return "not created";
    return props.entry.raumManaged ? "managed" : "needs setup";
  };
  return (
    <div class="flex items-center gap-2 text-xs">
      <span class="shrink-0 text-[11px] text-muted-foreground">{props.entry.label}</span>
      <button
        type="button"
        class="focus-ring group inline-flex min-w-0 flex-1 items-center gap-1.5 rounded-md border border-transparent bg-background/40 px-1.5 py-0.5 text-left text-muted-foreground transition-colors hover:border-border hover:text-foreground"
        onClick={() => void reveal()}
        title={`Reveal in file manager — ${tildify(props.entry.path)}`}
        aria-label={`Reveal ${props.entry.label} in file manager`}
      >
        <svg
          xmlns="http://www.w3.org/2000/svg"
          class="size-3.5 shrink-0"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="2"
          stroke-linecap="round"
          stroke-linejoin="round"
          aria-hidden="true"
        >
          <path d="M22 19a2 2 0 01-2 2H4a2 2 0 01-2-2V5a2 2 0 012-2h5l2 3h9a2 2 0 012 2z" />
        </svg>
        <span class="min-w-0 truncate font-mono">{tildify(props.entry.path)}</span>
      </button>
      <span class={cx("shrink-0 text-[11px]", statusTone())}>{statusLabel()}</span>
    </div>
  );
};

/**
 * Per-harness notification setup row (Phase 7b rewrite).
 *
 * Rendered once per harness inside `HarnessesSection`, so the user
 * sees install state inline with the rest of the harness settings
 * (their mental model is "configure Claude Code under Claude Code").
 *
 * Reads from `harnessStatusStore` via `harnessHealth()`; the scan is
 * triggered by the parent section when it becomes active.
 *
 *  * Ready-state pill combining `raumHooksInstalled` AND OS
 *    notification permission (the "notifications ready" rule — both
 *    the transport and the consumer have to work).
 *  * Clickable managed-config paths (reveal in Finder/Explorer).
 *  * On-demand Install button that runs the setup plan + selftest.
 *  * Warning row when OS notifications are granted but the harness
 *    isn't wired yet.
 */
const HarnessNotificationStatus: Component<{ kind: HarnessIconKind }> = (props) => {
  const activeSlug = () => activeProjectSlug();
  const activeProjectRoot = () => {
    const slug = activeSlug();
    if (!slug) return null;
    return projectStore.items.find((p) => p.slug === slug)?.rootPath ?? null;
  };
  const [installing, setInstalling] = createSignal(false);

  const osNotificationsGranted = () => permissionState() === "granted";

  const entry = () => harnessHealth()[props.kind] ?? null;
  const scan = () => entry()?.scan ?? null;
  const installed = () => scan()?.raumHooksInstalled ?? false;
  const canInstall = () => !!scan() && (scan()?.binaryOnPath ?? false);
  const ready = () => pathsReady(scan()) && osNotificationsGranted();
  const disabledReason = () => {
    const s = scan();
    if (!s) return null;
    if (!s.binaryOnPath) return `Install ${s.binary} first`;
    return null;
  };

  const onInstall = async () => {
    setInstalling(true);
    try {
      const ok = await installHarness({
        harness: props.kind,
        projectSlug: activeSlug() ?? null,
        worktreeId: null,
      });
      if (ok) {
        // Setup + selftest events were emitted by the backend;
        // additionally rescan paths so the Ready pill flips
        // immediately.
        await scanHarnessInstallState(activeProjectRoot());
      }
    } finally {
      setInstalling(false);
    }
  };

  return (
    <div class="flex flex-col gap-1.5 border-t border-border-subtle px-3.5 py-2.5">
      <div class="flex items-center gap-2">
        <span class="text-[11px] text-muted-foreground">Notifications</span>
        <span class="ml-auto">
          <Show when={scan()} fallback={<StatusPill tone="muted">Scanning…</StatusPill>}>
            <Show
              when={ready()}
              fallback={
                <StatusPill tone={installed() ? "warn" : "error"}>
                  Notifications not ready
                </StatusPill>
              }
            >
              <StatusPill tone="ok">Notifications ready</StatusPill>
            </Show>
          </Show>
        </span>
      </div>

      {/* Reason / note line */}
      <Show when={scan()?.note}>
        {(note) => <p class="text-xs text-muted-foreground">{note()}</p>}
      </Show>

      {/* Managed config paths (clickable to reveal) */}
      <Show when={(scan()?.configPaths.length ?? 0) > 0}>
        <div class="flex flex-col gap-0.5">
          <For each={scan()!.configPaths}>{(p) => <RevealPathRow entry={p} />}</For>
        </div>
      </Show>

      {/* Smart warning: OS permission granted but harness not wired. */}
      <Show when={scan() && !installed() && osNotificationsGranted() && canInstall()}>
        <div class="rounded-md border border-warning/40 bg-warning/10 px-2 py-1 text-xs text-warning">
          OS notifications are enabled but {props.kind} isn't configured to send them. Click Install
          to fix.
        </div>
      </Show>

      {/* Binary missing row */}
      <Show when={scan() && !scan()!.binaryOnPath}>
        <div class="rounded-md border border-destructive/30 bg-destructive/5 px-2 py-1 text-xs text-destructive">
          {scan()?.binary} isn't installed yet. Install it to enable notifications.
        </div>
      </Show>

      {/* Setup report — surfaces per-action failures so the user knows
          which file couldn't be written. */}
      <Show when={entry()?.setup && entry()!.setup!.length > 0 && entry()?.setupOk === false}>
        <ul class="ml-5 list-disc text-xs text-muted-foreground">
          <For each={entry()!.setup!}>
            {(a) => (
              <Show when={a.outcome === "failed"}>
                <li>
                  <span class="text-destructive">{a.outcome}</span>{" "}
                  <span class="text-foreground-subtle">{a.actionKind}</span>
                  <Show when={a.detail}>
                    {(d) => <span class="text-foreground-dim"> — {d()}</span>}
                  </Show>
                </li>
              </Show>
            )}
          </For>
        </ul>
      </Show>

      {/* Selftest report */}
      <Show when={entry()?.selftest}>
        {(st) => (
          <div class="flex items-center gap-2 text-xs text-muted-foreground">
            <span class={st().ok ? "text-success" : "text-destructive"}>
              Test {st().ok ? "passed" : "failed"}
            </span>
            <Show when={!st().ok && st().detail}>
              <span class="text-foreground-dim">— {st().detail}</span>
            </Show>
          </div>
        )}
      </Show>

      {/* Install / Reinstall + Selftest row */}
      <div class="flex flex-wrap items-center gap-1.5">
        <Show when={(scan()?.configPaths.length ?? 0) > 0 || !installed()}>
          <button
            type="button"
            class="settings-control hover:bg-hover"
            onClick={() => void onInstall()}
            disabled={installing() || !canInstall() || !scan()}
            title={disabledReason() ?? undefined}
          >
            {installing() ? "Installing…" : installed() ? "Reinstall" : "Install"}
          </button>
        </Show>
        <button
          type="button"
          class="settings-control hover:bg-hover"
          onClick={() => {
            void runHarnessSelftest(props.kind, {
              projectSlug: activeSlug() ?? null,
              worktreeId: null,
            });
          }}
        >
          Test
        </button>
      </div>
    </div>
  );
};

// ---------------------------------------------------------------------------
// GitHub CLI prerequisite
// ---------------------------------------------------------------------------

/**
 * Probe row for the optional `gh` binary (see `docs/github-integration.md`).
 *
 * The GitHub features are off until `gh` is both installed *and* logged in,
 * so the row has three states: active, installed-but-signed-out (with a
 * Re-check button, since `gh auth login` happens in a pane), and missing.
 * raum never stores a token — every request is made by `gh` itself.
 */
const GithubCliRow: Component<{ active: boolean }> = (props) => {
  // Probe only while the section is on screen; flipping back to `undefined`
  // parks the resource, and returning here refetches (same rule as the
  // harness re-probe above).
  const [status, { refetch }] = createResource(
    () => props.active || undefined,
    () =>
      invoke<GhStatus>(GITHUB_COMMANDS.status).catch(
        (e): GhStatus => ({
          installed: false,
          version: null,
          path: null,
          hosts: [],
          error: String(e),
        }),
      ),
  );

  const signedIn = () => (status()?.hosts.length ?? 0) > 0;

  const openInstallDocs = async () => {
    try {
      await openUrl("https://cli.github.com");
    } catch (e) {
      console.warn("openUrl failed", e);
    }
  };

  return (
    <div class="px-3.5 py-3">
      <div class="flex flex-wrap items-center justify-between gap-x-3 gap-y-2">
        <p class="settings-row-title font-medium">
          GitHub CLI
          <Show when={status()?.version}>
            {(v) => (
              <code class="ml-2 text-[11px] font-normal text-muted-foreground">gh {v()}</code>
            )}
          </Show>
        </p>
        <Show
          when={status()}
          fallback={<span class="text-xs text-muted-foreground">Checking…</span>}
        >
          {(s) => (
            <Show
              when={s().installed}
              fallback={
                <button
                  type="button"
                  class="shrink-0 settings-control hover:bg-hover"
                  onClick={() => void openInstallDocs()}
                >
                  Install ↗
                </button>
              }
            >
              <StatusPill tone={signedIn() ? "ok" : "warn"}>
                {signedIn() ? "Connected" : "Sign-in required"}
              </StatusPill>
            </Show>
          )}
        </Show>
      </div>
      <p class="settings-description mt-1">
        <Show
          when={status()?.installed && !signedIn()}
          fallback="The GitHub CLI provides pull request status, checks, deployments, releases, and merge actions in raum."
        >
          Run <code>gh auth login</code> in a terminal, then recheck the connection.
        </Show>
      </p>
      <Show when={signedIn()}>
        <p class="settings-description mt-0.5">Signed in to {status()?.hosts.join(", ")}.</p>
      </Show>
      <Show when={status()?.error}>
        {(err) => <p class="mt-0.5 text-xs text-foreground-dim">{err()}</p>}
      </Show>
      <Show when={status()?.installed && !signedIn()}>
        <button
          type="button"
          class="mt-1.5 settings-control hover:bg-hover"
          onClick={() => void refetch()}
          disabled={status.loading}
        >
          {status.loading ? "Checking…" : "Re-check"}
        </button>
      </Show>
    </div>
  );
};

export const HarnessesSection: Component<{ active: boolean }> = (props) => {
  const [config, { mutate: mutateConfig }] = createResource(async () => {
    const cfg = await invoke<{
      harnesses?: {
        shell?: { extra_flags?: string | null };
        "claude-code"?: { extra_flags?: string | null; fullscreen?: boolean };
        codex?: { extra_flags?: string | null };
        opencode?: { extra_flags?: string | null };
      };
    }>("config_get");
    return cfg.harnesses ?? {};
  });

  // Reactive read of the persisted Claude Code fullscreen flag. Defaults
  // to `true` so we match the backend default before the resource resolves.
  const claudeFullscreen = () => config()?.["claude-code"]?.fullscreen ?? true;
  const [savingFullscreen, setSavingFullscreen] = createSignal(false);
  const handleClaudeFullscreenToggle = async (enabled: boolean) => {
    setSavingFullscreen(true);
    try {
      await invoke("config_set_claude_fullscreen", { enabled });
      // Optimistic local update so the toggle reflects immediately;
      // `config_get` will be refetched on the next section mount.
      mutateConfig((prev) => ({
        ...prev,
        "claude-code": {
          ...prev?.["claude-code"],
          fullscreen: enabled,
        },
      }));
    } catch (e) {
      console.warn("config_set_claude_fullscreen failed", e);
    } finally {
      setSavingFullscreen(false);
    }
  };

  // Re-probe in the background only when the user actually navigates to this
  // section. The cached value from `harnessStatusStore` (populated at app
  // boot) is shown instantly. We skip if the initial boot probe is still in
  // flight — its result is already fresh enough. `on` tracks only
  // `props.active`; reading `loading` inside is untracked so the completing
  // probe cannot re-trigger this effect into an infinite refetch loop.
  createEffect(
    on(
      () => props.active,
      (active) => {
        if (active && !harnessReport.loading) {
          void refreshHarnessReport();
        }
      },
    ),
  );

  // Rescan the raum-hooks install state whenever this tab becomes
  // active or the active project changes, so each harness card's
  // Notifications sub-row shows fresh ready/not-ready state.
  const harnessesActiveProjectRoot = () => {
    const slug = activeProjectSlug();
    if (!slug) return null;
    return projectStore.items.find((p) => p.slug === slug)?.rootPath ?? null;
  };
  createEffect(
    on([() => props.active, activeProjectSlug], ([active]) => {
      if (active) {
        void scanHarnessInstallState(harnessesActiveProjectRoot());
      }
    }),
  );

  const statusFor = (id: HarnessIconKind): HarnessStatus | undefined =>
    harnessReport()?.harnesses.find((h) => h.kind === id);

  const [localFlags, setLocalFlags] = createSignal<Record<string, string>>({});
  const [seeded, setSeeded] = createSignal(false);
  const [refreshing, setRefreshing] = createSignal(false);

  createEffect(() => {
    const h = config();
    if (h && !seeded()) {
      setLocalFlags({
        shell: h.shell?.extra_flags ?? "",
        "claude-code": h["claude-code"]?.extra_flags ?? "",
        codex: h.codex?.extra_flags ?? "",
        opencode: h.opencode?.extra_flags ?? "",
      });
      setSeeded(true);
    }
  });

  const handleInput = (id: HarnessIconKind, value: string) => {
    setLocalFlags((prev) => ({ ...prev, [id]: value }));
  };

  const handleBlur = async (id: HarnessIconKind) => {
    const flags = localFlags()[id] ?? "";
    try {
      await invoke("config_set_harness_flags", {
        harness: id,
        flags: flags.trim() || null,
      });
    } catch (e) {
      console.warn("config_set_harness_flags failed", e);
    }
  };

  const handleRefresh = async () => {
    setRefreshing(true);
    try {
      await refreshHarnessReport();
    } finally {
      setRefreshing(false);
    }
  };

  // Commit & push agent. `null` = auto (first installed harness).
  void loadCommitHarnessPreference();
  const [savingCommit, setSavingCommit] = createSignal(false);
  const pickCommitHarness = async (kind: CommitHarness | null) => {
    setSavingCommit(true);
    try {
      await setCommitHarnessPreference(kind);
    } catch (e) {
      console.warn("config_set_commit_harness failed", e);
    } finally {
      setSavingCommit(false);
    }
  };
  // Per-harness model + effort for the commit agent. Models come from the
  // same discovery the review picker uses; the first entry is raum's
  // built-in cheap tier (clears the override).
  const [commitModels] = createResource(
    () => commitConfig() !== undefined,
    async () => {
      const out: Partial<Record<CommitHarness, HarnessModel[]>> = {};
      await Promise.all(
        COMMIT_HARNESSES.map(async (kind) => {
          out[kind] = await invoke<HarnessModel[]>("list_harness_models", { kind }).catch(() => []);
        }),
      );
      return out;
    },
  );
  const pickCommitModel = async (kind: CommitHarness, tier: CommitTier | null) => {
    setSavingCommit(true);
    try {
      await setCommitModel(kind, tier);
    } catch (e) {
      console.warn("config_set_commit_model failed", e);
    } finally {
      setSavingCommit(false);
    }
  };
  const commitModelRow = (kind: CommitHarness) => {
    const Icon = HARNESS_ICONS[kind];
    const harnessLabel = kindDisplayLabel(kind);
    const pinned = () => commitConfig()?.[kind] ?? null;
    const tier = () => commitTier(kind);
    const def = COMMIT_DEFAULT_TIER[kind];
    const models = () => commitModels()?.[kind] ?? [];
    const efforts = () => models().find((m) => m.id === tier()?.model)?.supportedEfforts ?? [];
    const currentEffort = () => tier()?.effort ?? "";
    return (
      <tr class="[&>*]:border-t [&>*]:border-border-subtle">
        <th scope="row" class="py-2.5 pr-1 pl-3.5 text-left text-[13px] font-medium">
          <span class="flex items-center gap-1.5">
            <Icon class="size-3.5 shrink-0" />
            {harnessLabel}
          </span>
        </th>
        <td class="py-2.5 pr-2.5">
          <DropdownMenu>
            <DropdownMenuTrigger
              as="button"
              type="button"
              disabled={savingCommit() || commitModels.loading}
              class="settings-control flex w-full items-center justify-between gap-2 text-left"
              aria-label={`Commit model for ${harnessLabel}`}
            >
              <span class="flex min-w-0 items-center gap-2">
                <span class="truncate" title={tier()?.model}>
                  {tier()?.model ?? "Default"}
                </span>
                <Show when={!pinned() && def}>
                  <span class="hidden text-[11px] text-muted-foreground sm:inline">Default</span>
                </Show>
              </span>
              <ChevronDownIcon class="size-3 shrink-0 text-muted-foreground" aria-hidden="true" />
            </DropdownMenuTrigger>
            <DropdownMenuPortal>
              <DropdownMenuContent class="settings-menu max-h-72 max-w-[calc(100vw-2rem)] min-w-48 overflow-y-auto">
                <DropdownMenuItem
                  class="text-[13px]"
                  onSelect={() => void pickCommitModel(kind, null)}
                >
                  <CheckIcon class={cx("size-3.5", pinned() ? "invisible" : "")} />
                  {def ? `${def.model} · ${def.effort} (raum default)` : "Harness default"}
                </DropdownMenuItem>
                <Show when={models().length > 0}>
                  <DropdownMenuSeparator />
                </Show>
                <For each={models()}>
                  {(m) => (
                    <DropdownMenuItem
                      class="text-[13px]"
                      onSelect={() =>
                        void pickCommitModel(kind, {
                          model: m.id,
                          effort: m.supportedEfforts.includes("low")
                            ? "low"
                            : (m.defaultEffort ?? m.supportedEfforts[0]),
                        })
                      }
                    >
                      <CheckIcon
                        class={cx("size-3.5", pinned()?.model === m.id ? "" : "invisible")}
                      />
                      {m.label}
                    </DropdownMenuItem>
                  )}
                </For>
              </DropdownMenuContent>
            </DropdownMenuPortal>
          </DropdownMenu>
        </td>
        <td class="py-2.5 pr-3.5">
          <Show when={efforts().length > 0} fallback={<span class="text-muted-foreground">—</span>}>
            <select
              class="settings-control w-full"
              aria-label={`Commit model effort for ${harnessLabel}`}
              disabled={savingCommit()}
              onChange={async (e) => {
                const select = e.currentTarget;
                const model = tier()?.model;
                if (model) await pickCommitModel(kind, { model, effort: select.value });
                select.value = currentEffort();
              }}
            >
              <Show when={!efforts().includes(currentEffort())}>
                <option value={currentEffort()} selected disabled>
                  {currentEffort() || "Default"}
                </option>
              </Show>
              <For each={efforts()}>
                {(effort) => (
                  <option value={effort} selected={currentEffort() === effort}>
                    {effort === "xhigh"
                      ? "Extra high"
                      : effort.charAt(0).toUpperCase() + effort.slice(1)}
                  </option>
                )}
              </For>
            </select>
          </Show>
        </td>
      </tr>
    );
  };

  return (
    <div class="settings-page-content">
      <SettingsPanel title="Commit & push agent">
        <label class="settings-row gap-y-2">
          <span>
            <span class="settings-row-title block font-medium">Preferred harness</span>
            <span class="settings-description mt-0.5 block">
              Used by Commit &amp; push in the sidebar.
            </span>
          </span>
          <select
            class="settings-control w-full sm:w-auto"
            aria-label="Preferred commit harness"
            value={commitHarnessPreference() ?? ""}
            disabled={savingCommit() || commitHarnessPreference() === undefined}
            onChange={async (e) => {
              const select = e.currentTarget;
              await pickCommitHarness((select.value || null) as CommitHarness | null);
              select.value = commitHarnessPreference() ?? "";
            }}
          >
            <option value="">Automatic (first installed)</option>
            <For each={COMMIT_HARNESSES}>
              {(kind) => <option value={kind}>{kindDisplayLabel(kind)}</option>}
            </For>
          </select>
        </label>
        <table class="w-full table-fixed border-t border-border-subtle text-left">
          <thead class="text-xs text-muted-foreground">
            <tr>
              <th scope="col" class="w-[32%] py-2 pl-3.5 font-medium sm:w-1/4">
                Harness
              </th>
              <th scope="col" class="py-2 font-medium">
                Model
              </th>
              <th scope="col" class="w-[29%] py-2 pr-3.5 font-medium sm:w-1/4">
                Effort
              </th>
            </tr>
          </thead>
          <tbody>
            <For each={COMMIT_HARNESSES}>{commitModelRow}</For>
          </tbody>
        </table>
        <p class="settings-description border-t border-border-subtle px-3.5 py-2.5">
          A <code>--model</code> flag in the harness’s extra flags overrides the model selected
          here.
        </p>
      </SettingsPanel>

      <SettingsPanel title="Prerequisites">
        <GithubCliRow active={props.active} />
      </SettingsPanel>

      <SettingsPanel title="Harness status and flags">
        <div class="settings-row flex-wrap!">
          <p class="settings-description">Detected executables and their launch flags.</p>
          <button
            type="button"
            class="shrink-0 settings-control hover:bg-hover"
            onClick={handleRefresh}
            disabled={refreshing() || harnessReport.loading}
          >
            {refreshing() || harnessReport.loading ? "Checking…" : "Recheck"}
          </button>
        </div>
        <div class="settings-list border-t border-border-subtle">
          <For each={HARNESS_ENTRIES}>
            {(entry) => {
              const Icon = HARNESS_ICONS[entry.id];
              const status = () => statusFor(entry.id);
              return (
                <div class="min-w-0">
                  {/* Header row */}
                  <div class="flex items-start gap-2.5 border-b border-border-subtle bg-hover px-3.5 py-2.5">
                    <div class="flex size-6 shrink-0 items-center justify-center rounded-md border border-border/60 bg-background">
                      <Icon class="size-3.5 text-foreground" />
                    </div>
                    <div class="min-w-0 flex-1">
                      <p class="text-[13px] font-medium text-foreground">{entry.label}</p>
                      <p class="text-xs text-muted-foreground">
                        {entry.binary} · {entry.description}
                      </p>
                    </div>
                    <div class="shrink-0 pt-0.5">
                      <HarnessStatusBadge status={status()} loading={harnessReport.loading} />
                    </div>
                  </div>

                  {/* Status details */}
                  <div class="flex flex-col gap-1 px-3.5 pt-2.5">
                    {/* Version line */}
                    <div class="flex items-baseline justify-between gap-3">
                      <span class="text-[11px] text-muted-foreground">Version</span>
                      <Show
                        when={status()}
                        fallback={<span class="text-xs text-muted-foreground">—</span>}
                      >
                        {(s) => (
                          <Show
                            when={s().found}
                            fallback={<span class="text-xs text-muted-foreground">—</span>}
                          >
                            <span
                              class="truncate font-mono text-xs text-foreground"
                              title={s().raw ?? undefined}
                            >
                              {s().version ?? s().raw ?? "unknown"}
                            </span>
                          </Show>
                        )}
                      </Show>
                    </div>

                    {/* Resolved path line (only when found) */}
                    <Show when={status()?.found && status()?.resolvedPath}>
                      {(path) => (
                        <div class="flex items-baseline justify-between gap-3">
                          <span class="shrink-0 text-[11px] text-muted-foreground">Path</span>
                          <span
                            class="min-w-0 truncate text-right font-mono text-xs text-muted-foreground"
                            title={path()}
                          >
                            {path()}
                          </span>
                        </div>
                      )}
                    </Show>

                    {/* Install action when missing (only for harnesses we can install) */}
                    <Show when={status() && !status()!.found && INSTALL_COMMANDS[entry.id]}>
                      <InstallPanel kind={entry.id} docsUrl={status()?.installHint ?? null} />
                    </Show>
                  </div>

                  {/* Flags input */}
                  <label class="block px-3.5 py-2.5">
                    <span class="mb-1 block text-[11px] text-muted-foreground">Extra flags</span>
                    <input
                      type="text"
                      placeholder={entry.placeholder}
                      class="settings-control w-full placeholder:text-muted-foreground"
                      value={seeded() ? (localFlags()[entry.id] ?? "") : ""}
                      onInput={(e) => handleInput(entry.id, e.currentTarget.value)}
                      onBlur={() => handleBlur(entry.id)}
                    />
                  </label>

                  {/* Claude-only: fullscreen-mode toggle. Defaulting to
                    fullscreen avoids Ink's hard-wrap-into-scrollback
                    corruption on resize/restart by routing Claude into
                    its alt-screen TUI via CLAUDE_CODE_NO_FLICKER=1.
                    Disabling reverts to legacy inline scrollback, where
                    raum falls back to disk-backed snapshot replay on
                    reattach. */}
                  <Show when={entry.id === "claude-code"}>
                    <div class="border-t border-border-subtle">
                      <ToggleRow
                        label="Fullscreen rendering"
                        description="Use Claude's alternate screen to avoid line wrapping issues when resizing or restarting."
                        checked={claudeFullscreen()}
                        disabled={savingFullscreen() || config.loading}
                        onChange={(enabled) => void handleClaudeFullscreenToggle(enabled)}
                      />
                    </div>
                  </Show>

                  {/* Per-harness notification install status. Shell has no
                    hook/event surface, so skip the row there. */}
                  <Show when={entry.id !== "shell"}>
                    <HarnessNotificationStatus kind={entry.id} />
                  </Show>
                </div>
              );
            }}
          </For>
        </div>
      </SettingsPanel>
    </div>
  );
};
