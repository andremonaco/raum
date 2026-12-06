/**
 * The menu of where to run a suggested command: it opens under the
 * command's run button in the agent's terminal (`command-press` from the
 * native grid, `lib/suggestedCommands.ts`) until the user chose for the
 * agent, so a stray click on the button runs nothing, and on a right-click.
 *
 * It shows the command as a terminal line (`$ git status`, cut short with
 * "…"; the full text is its tip), then "Run in" and two icon buttons:
 *
 * - **the agent's logo**: the harness's own shell escape (`!`); the agent
 *   sees the output. Greyed, with the reason under it, while the agent is
 *   busy or when the command asks for input on a terminal.
 * - **the terminal glyph**: typed at the prompt of a shell pane below the
 *   agent, in its worktree.
 *
 * The choice runs the command and is kept for the agent's next ones.
 * `CommandMenuHost` draws it once for the whole grid, portaled to
 * `document.body`, as a `GridMenu` (`grid-menu.tsx`).
 */
import { Component, Show, createEffect, createMemo } from "solid-js";
import { Portal } from "solid-js/web";

import { kindDisplayLabel } from "../../lib/agentKind";
import {
  type CommandMenuRequest,
  agentRouteBlocker,
  closeCommandMenu,
  commandMenu,
  firstLine,
  runSuggested,
  suggestedCommand,
} from "../../lib/suggestedCommands";
import { agentStore } from "../../stores/agentStore";
import { HARNESS_ICONS, ShellIcon } from "../icons";
import { GridMenu, type GridMenuItem } from "./grid-menu";

/** The most characters of a command the menu shows. */
export const COMMAND_PREVIEW_CHARS = 34;

/** What the menu shows of a command: its first line, cut to `max`
 *  characters, with "…" where it is cut or more lines follow. */
export function commandPreview(text: string, max = COMMAND_PREVIEW_CHARS): string {
  const line = firstLine(text);
  const characters = Array.from(line);
  if (characters.length > max)
    return `${characters
      .slice(0, max - 1)
      .join("")
      .trimEnd()}…`;
  const more = text.trim().length > line.length;
  return more ? `${line} …` : line;
}

const CommandMenu: Component<{ request: CommandMenuRequest; placement: () => string }> = (
  props,
) => {
  const sessionId = () => props.request.target.sessionId;
  const command = () => suggestedCommand(sessionId(), props.request.index);
  const agentName = () => kindDisplayLabel(props.request.kind);
  const blocker = () => {
    const current = command();
    return current ? agentRouteBlocker(current, agentStore.sessions[sessionId()]?.state) : null;
  };

  const items = createMemo((): GridMenuItem[] => {
    if (!command()) return [];
    const AgentIcon = HARNESS_ICONS[props.request.kind];
    return [
      {
        label: <AgentIcon class="h-3.5 w-3.5" mono />,
        ariaLabel: `Run in ${agentName()}`,
        title: `Run in ${agentName()}: it runs it with ! and sees the output. Kept for its next commands.`,
        disabled: blocker() ?? undefined,
        run: () => {
          runSuggested(props.request.target, props.request.index, "agent");
          return false;
        },
      },
      {
        label: <ShellIcon class="h-3.5 w-3.5" />,
        ariaLabel: "Run in a terminal",
        title: `Run in a terminal: typed at the prompt of a shell pane below, in this worktree. Kept for ${agentName()}'s next commands.`,
        run: () => {
          runSuggested(props.request.target, props.request.index, "terminal");
          // The shell pane takes the keyboard.
          return true;
        },
      },
    ];
  });

  // The command went away under the menu (the agent works again, a new
  // reply came).
  createEffect(() => {
    if (!command()) closeCommandMenu();
  });

  return (
    <GridMenu
      x={props.request.x}
      y={props.request.y}
      label="Run command"
      heading={
        <div
          class="flex items-baseline gap-2 rounded-md border border-border bg-terminal-bg px-2 py-1.5 text-terminal-fg"
          title={command()?.text.trim()}
          data-testid="command-menu-command"
        >
          <span aria-hidden="true" class="select-none text-foreground-dim">
            $
          </span>
          <span class="min-w-0 truncate whitespace-pre">
            {commandPreview(command()?.text ?? "")}
          </span>
        </div>
      }
      layout="row"
      lead="Run in"
      items={items}
      footnote={blocker() ?? undefined}
      placement={props.placement}
      onClose={closeCommandMenu}
      testId="command-menu"
      width="w-max min-w-40 max-w-80"
    />
  );
};

/** The grid's one command menu. `placement` as for `TabMenuHost`. */
export const CommandMenuHost: Component<{ placement: () => string }> = (props) => (
  <Portal>
    <Show when={commandMenu()} keyed>
      {(request) => <CommandMenu request={request} placement={props.placement} />}
    </Show>
  </Portal>
);
