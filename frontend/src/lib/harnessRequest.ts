/**
 * What a harness is asking its user for, in words.
 *
 * Every harness reports "I need you" in its own shape on the
 * `notification-event` bus:
 *
 *   * Claude Code — `{ tool_name, tool_input: { command | file_path | … } }`,
 *                   and an MCP elicitation as `{ notification_type, message }`
 *   * Codex       — same field names; `apply_patch` stuffs the RAW PATCH TEXT
 *                   into `tool_input.command` (no structured file field). The
 *                   legacy `notify` channel sends `{ type: "approval-requested" }`
 *                   and OSC 9 a bare string (`approval-requested: …`).
 *   * OpenCode    — `{ permission, patterns, metadata: { command | filepath | … } }`,
 *                   and a question as `{ questions: [{ question, header }] }`
 *   * the screen  — raum's own stand-in, `{ tool_name: "Prompt", tool_input: { description } }`
 *
 * `describeRequest` collapses all of them to one {@link RequestDescription}
 * ("wants to edit a file" + `src/main.rs`) for the OS banner, the attention
 * toasts and the "Needs you" rail, so the same request reads the same
 * everywhere and for every harness. A shell command needs no sentence: it
 * is flagged `command` and shown as code on its own. It is pure and MUST NOT throw: every
 * payload here crossed an IPC boundary and may be anything at all.
 */

import { kindDisplayLabel, type AgentKind } from "./agentKind";

/** Max length of `detail`, including the ellipsis. */
const DETAIL_MAX = 80;

/**
 * Max length of a command's `detail`. Longer: the command is the whole
 * message, and an expanded OS banner shows about this much.
 */
const COMMAND_MAX = 200;

/**
 * - `permission`: approve or refuse one tool call — Allow / Deny answer it.
 * - `question`:   the harness wants an answer only its own dialog can take.
 * - `plan`:       a plan to read before it is approved.
 */
export type RequestKind = "permission" | "question" | "plan";

export interface RequestDescription {
  kind: RequestKind;
  /** Verb phrase after the harness name: `wants to run a command`. */
  action: string;
  /** One line of subject — the command, the file, the question — or `""`. */
  detail: string;
  /**
   * `detail` is the shell command the agent wants to run. Shown as code in
   * place of the sentence, which would only say "wants to run a command".
   * Never set with an empty `detail`.
   */
  command?: boolean;
}

/** Allow / Deny only answer a permission; a question or plan opens the pane. */
export function isReplyable(d: RequestDescription): boolean {
  return d.kind === "permission";
}

/** `"Claude wants to run a command"`. */
export function requestSentence(harness: AgentKind, d: RequestDescription): string {
  // The wire tag is unchecked; an unknown one has no label.
  return `${kindDisplayLabel(harness) || "The agent"} ${d.action}`;
}

const NEEDS_YOU: RequestDescription = { kind: "question", action: "needs you", detail: "" };

type Describe = (input: Record<string, unknown>) => RequestDescription;

const permission = (action: string, detail: string): RequestDescription => ({
  kind: "permission",
  action,
  detail,
});

/** Shell commands: the command line. */
const runCommand: Describe = (input) => {
  // Codex asks for network access as a shell call whose description says so.
  const network = /^network-access\b\s*(.*)$/s.exec(str(input.description));
  if (network) return permission("wants network access", line(network[1]) || line(input.command));
  const command = line(input.command, COMMAND_MAX);
  if (!command) return permission("wants to run a command", "");
  return { ...permission("wants to run a command", command), command: true };
};

const pathOf = (input: Record<string, unknown>): string =>
  line(input.file_path ?? input.filePath ?? input.notebook_path ?? input.path ?? input.filepath);

/**
 * Tools by lower-cased id (Claude Code / Codex `tool_name`, OpenCode
 * `permission`). Anything missing reads "wants to use <tool>".
 */
const TOOLS: Record<string, Describe> = {
  askuserquestion: (input) => ({
    kind: "question",
    action: "has a question",
    detail: questionDetail(input.questions),
  }),
  exitplanmode: (input) => ({
    kind: "plan",
    action: "wants to exit plan mode",
    detail: line(str(input.plan).replace(/^\s*#+\s*/, "")),
  }),
  enterplanmode: () => permission("wants to enter plan mode", ""),
  // raum's screen watcher: a dialog it read off the pane.
  prompt: (input) => ({ kind: "question", action: "needs you", detail: line(input.description) }),

  bash: runCommand,
  shell: runCommand,
  local_shell: runCommand,
  unified_exec: runCommand,
  run_command: runCommand,
  exec_command: runCommand,

  apply_patch: (input) => {
    const patch = str(input.command);
    const files = [...patch.matchAll(/^\*\*\* (?:Add|Update|Delete) File: (.+)$/gm)];
    const action =
      files.length > 1 ? `wants to edit ${files.length} files` : "wants to edit a file";
    return permission(action, line(files[0]?.[1] ?? patch));
  },
  edit: (input) => permission("wants to edit a file", pathOf(input)),
  multiedit: (input) => permission("wants to edit a file", pathOf(input)),
  notebookedit: (input) => permission("wants to edit a file", pathOf(input)),
  write: (input) => permission("wants to write a file", pathOf(input)),
  read: (input) => permission("wants to read a file", pathOf(input)),

  glob: (input) => permission("wants to search files", line(input.pattern ?? input.path)),
  grep: (input) => permission("wants to search files", line(input.pattern ?? input.path)),
  list: (input) => permission("wants to search files", line(input.path ?? input.pattern)),
  ls: (input) => permission("wants to search files", line(input.path ?? input.pattern)),

  webfetch: (input) => permission("wants to fetch a web page", line(input.url)),
  websearch: (input) => permission("wants to search the web", line(input.query)),
  task: (input) => permission("wants to start a subagent", line(input.description)),
  agent: (input) => permission("wants to start a subagent", line(input.description)),
  skill: (input) => permission("wants to use a skill", line(input.skill ?? input.name)),

  external_directory: (input) =>
    permission("wants to work outside the project", pathOf(input) || line(input.pattern)),
  doom_loop: () => permission("wants to repeat the same tool call", ""),
};

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function str(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

/** First non-empty line, whitespace-collapsed, truncated to `max`. */
function line(value: unknown, max = DETAIL_MAX): string {
  const first =
    str(value)
      .split("\n")
      .find((l) => l.trim().length > 0) ?? "";
  const clean = first.trim().replace(/\s+/g, " ");
  return clean.length > max ? `${clean.slice(0, max - 1)}…` : clean;
}

/** First string entry of an array-ish value. */
function firstString(value: unknown): string {
  return Array.isArray(value) ? str(value.find((v) => str(v))) : "";
}

/** The first question's text, plus how many more there are. */
function questionDetail(questions: unknown): string {
  if (!Array.isArray(questions)) return "";
  const texts = questions
    .map((q) => {
      const r = asRecord(q);
      return r ? str(r.question) || str(r.header) : str(q);
    })
    .filter(Boolean);
  if (texts.length === 0) return "";
  const more = texts.length > 1 ? ` (+${texts.length - 1} more)` : "";
  return `${line(texts[0], DETAIL_MAX - more.length)}${more}`;
}

/**
 * `mcp__plugin_figma_figma__get_design_context` → "wants to use figma" +
 * `get_design_context`. The server id is trimmed of the prefixes plugin
 * installs add and of a doubled name (`figma_figma`).
 */
function describeMcp(tool: string): RequestDescription | null {
  const m = /^mcp__(.+?)__(.+)$/.exec(tool);
  if (!m) return null;
  let server = m[1].replace(/^(?:plugin_|claude_ai_)/, "");
  const parts = server.split("_");
  const half = parts.length / 2;
  if (parts.length % 2 === 0 && parts.slice(0, half).join("_") === parts.slice(half).join("_")) {
    server = parts.slice(0, half).join("_");
  }
  return permission(`wants to use ${server}`, line(m[2]));
}

function describeTool(tool: string, input: Record<string, unknown>): RequestDescription {
  const known = TOOLS[tool.toLowerCase()];
  if (known) return known(input);
  return (
    describeMcp(tool) ??
    permission(
      `wants to use ${tool}`,
      line(input.command ?? input.file_path ?? input.url ?? input.description),
    )
  );
}

/** Claude Code / Codex: `{ tool_name, tool_input }`. */
function fromToolInput(payload: Record<string, unknown>): RequestDescription {
  const tool = str(payload.tool_name);
  if (!tool) return NEEDS_YOU;
  return describeTool(tool, asRecord(payload.tool_input) ?? {});
}

/** OpenCode: `{ permission, patterns, metadata }`. `metadata` is schema-free. */
function fromOpenCode(payload: Record<string, unknown>): RequestDescription {
  const tool = str(payload.permission);
  if (!tool) return NEEDS_YOU;
  const meta = asRecord(payload.metadata) ?? {};
  // The TUI back-fills `metadata.input` from the matching tool call; we may
  // or may not have it depending on when the event was observed.
  const input = asRecord(meta.input) ?? {};
  const d = describeTool(tool, { ...input, ...meta });
  // `metadata` is `{}` for read / glob / grep: the patterns name the subject.
  return d.detail ? d : { ...d, detail: line(firstString(payload.patterns)) };
}

/** Codex OSC 9 (`approval-requested: shell tool …`) or anything else stringly. */
function fromText(text: string): RequestDescription {
  const approval = /^approval[- ]requested\b[\s:]*(.*)$/is.exec(text.trim());
  if (approval) return permission("needs your approval", line(approval[1]));
  return { ...NEEDS_YOU, detail: line(text) };
}

/**
 * Describe what a harness asks for. Never throws; unknown or malformed
 * payloads degrade to "needs you" with no detail.
 */
export function describeRequest(payload: unknown): RequestDescription {
  try {
    if (typeof payload === "string") return fromText(payload);
    const p = asRecord(payload);
    if (!p) return NEEDS_YOU;
    // Shape-sniff rather than trust the harness tag: it has been wrong
    // before (SSE events carry raum's pane session, not the harness's).
    if ("tool_name" in p) return fromToolInput(p);
    if ("permission" in p) return fromOpenCode(p);
    if (Array.isArray(p.questions)) {
      return { kind: "question", action: "has a question", detail: questionDetail(p.questions) };
    }
    if (str(p.notification_type) === "elicitation_dialog") {
      return { kind: "question", action: "needs input", detail: line(p.message) };
    }
    if (/approval[- ]requested/i.test(str(p.type))) return fromText(str(p.type));
    return NEEDS_YOU;
  } catch {
    return NEEDS_YOU;
  }
}
