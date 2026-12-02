import { For, Show, createSignal, type Component } from "solid-js";
import { Button } from "./ui/button";
import { SettingsPanel } from "./settings-modal/shared";

const PATH_ACTIONS = [
  { key: "copy", label: "Copy" },
  { key: "symlink", label: "Symlink" },
  { key: "exclude", label: "Skip" },
] as const;

type PathAction = (typeof PATH_ACTIONS)[number]["key"];

export interface ProjectHydration {
  mode: "auto" | "manual";
  copy: string[];
  symlink: string[];
  exclude: string[];
}

const normalizePath = (path: string) => path.trim().replace(/^\.\//, "").replace(/\/+$/, "").trim();

export const ProjectHydrationSettings: Component<{
  value: ProjectHydration;
  fromRepository: boolean;
  onChange: (value: ProjectHydration) => void;
}> = (props) => {
  const [path, setPath] = createSignal("");
  const [action, setAction] = createSignal<PathAction>("copy");
  const [error, setError] = createSignal("");
  const automatic = () => props.value.mode === "auto";
  const actions = (): readonly (typeof PATH_ACTIONS)[number][] =>
    automatic() ? PATH_ACTIONS : PATH_ACTIONS.filter(({ key }) => key !== "exclude");
  const ruleCount = () =>
    props.value.copy.length +
    props.value.symlink.length +
    (automatic() ? props.value.exclude.length : 0);

  function addRule() {
    const relative = normalizePath(path());
    if (
      !relative ||
      relative.startsWith("/") ||
      relative.split("/").some((part) => !part || part === "." || part === "..")
    ) {
      setError("Enter a path relative to the project root, such as .cache or api/.env.");
      return;
    }
    if (relative.split("/").some((part) => part.toLowerCase() === ".git")) {
      setError("Git metadata is managed by Git. Choose a path outside .git.");
      return;
    }

    const next = { ...props.value };
    for (const { key } of actions()) {
      next[key] = next[key].filter((entry) => normalizePath(entry) !== relative);
    }
    next[action()].push(relative);
    props.onChange(next);
    setPath("");
    setError("");
  }

  function removeRule(key: PathAction, index: number) {
    props.onChange({
      ...props.value,
      [key]: props.value[key].filter((_, position) => position !== index),
    });
  }

  return (
    <SettingsPanel title="Files for new worktrees">
      <div class="settings-list">
        <div class="settings-row !flex-nowrap !justify-start">
          <svg
            class="size-4 shrink-0 text-muted-foreground"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.75"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            <path d="M3 8a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z" />
          </svg>
          <div class="min-w-0">
            <p class="settings-row-title font-semibold">
              {automatic() ? "Automatic copying" : "Manual copying"}
            </p>
            <p class="settings-description mt-0.5">
              {automatic()
                ? "raum clones gitignored files from the project root using copy-on-write."
                : "Gitignored files are carried over only when a path rule includes them."}
            </p>
          </div>
        </div>
        <details class="project-settings-disclosure">
          <summary class="settings-row focus-ring">
            <span class="min-w-0">
              <span class="settings-row-title block font-semibold">Path rules</span>
              <span class="settings-description mt-0.5 block">
                {props.fromRepository
                  ? "Managed by .raum.toml."
                  : automatic()
                    ? "Change the default for individual paths or switch to manual mode."
                    : "Choose specific paths to carry over or switch back to automatic mode."}
              </span>
            </span>
            <Show when={ruleCount()}>
              <span class="ml-auto shrink-0 text-[11px] text-muted-foreground">
                {ruleCount()} {ruleCount() === 1 ? "rule" : "rules"}
              </span>
            </Show>
          </summary>
          <div class="flex flex-col gap-3 px-3.5 pb-3.5">
            <label class="flex flex-wrap items-center justify-between gap-2 text-xs">
              <span>Copying mode</span>
              <select
                class="settings-control"
                value={props.value.mode}
                disabled={props.fromRepository}
                onChange={(e) => {
                  if (e.currentTarget.value === "manual" && action() === "exclude") {
                    setAction("copy");
                  }
                  props.onChange({
                    ...props.value,
                    mode: e.currentTarget.value === "manual" ? "manual" : "auto",
                  });
                }}
              >
                <option value="auto">Automatic</option>
                <option value="manual">Manual</option>
              </select>
            </label>
            <Show
              when={ruleCount() > 0}
              fallback={<p class="settings-description">No path rules configured.</p>}
            >
              <ul class="settings-list rounded-md border border-border-subtle bg-surface-sunken">
                <For each={actions()}>
                  {({ key, label }) => (
                    <For each={props.value[key]}>
                      {(rulePath, index) => (
                        <li class="flex min-w-0 items-center gap-2 px-2.5 py-1.5 text-xs">
                          <span class="w-14 shrink-0 text-muted-foreground">{label}</span>
                          <code class="min-w-0 flex-1 [overflow-wrap:anywhere]">{rulePath}</code>
                          <Show when={!props.fromRepository}>
                            <Button
                              type="button"
                              variant="ghost"
                              size="sm"
                              aria-label={`Remove ${label.toLowerCase()} rule for ${rulePath}`}
                              onClick={() => removeRule(key, index())}
                            >
                              Remove
                            </Button>
                          </Show>
                        </li>
                      )}
                    </For>
                  )}
                </For>
              </ul>
            </Show>
            <Show when={!props.fromRepository}>
              <form
                class="flex flex-wrap gap-2"
                onSubmit={(e) => {
                  e.preventDefault();
                  addRule();
                }}
              >
                <input
                  class="settings-control min-w-36 flex-1"
                  aria-label="Project-relative path"
                  aria-invalid={Boolean(error())}
                  placeholder="e.g. .cache"
                  value={path()}
                  onInput={(e) => {
                    setPath(e.currentTarget.value);
                    setError("");
                  }}
                />
                <select
                  class="settings-control"
                  aria-label="Path action"
                  value={action()}
                  onChange={(e) => setAction(e.currentTarget.value as PathAction)}
                >
                  <For each={actions()}>
                    {({ key, label }) => <option value={key}>{label}</option>}
                  </For>
                </select>
                <Button type="submit" variant="outline" disabled={!path().trim()}>
                  Add rule
                </Button>
              </form>
              <Show when={error()}>
                <p class="text-xs text-destructive" role="alert">
                  {error()}
                </p>
              </Show>
              <p class="settings-description">
                Copy gives each worktree its own files. Symlink shares the original files.
                {automatic() && " Skip leaves an ignored path out."}
              </p>
            </Show>
          </div>
        </details>
      </div>
    </SettingsPanel>
  );
};
