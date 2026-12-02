import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const h = vi.hoisted(() => ({
  harness: [] as string[],
  byId: {} as Record<string, unknown>,
  landOnNativeMatch: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("./nativeGrid", () => ({
  landOnNativeMatch: h.landOnNativeMatch,
}));
vi.mock("./harnessTabLabel", () => ({ resolveSessionTabLabel: (id: string) => `tab ${id}` }));
vi.mock("../stores/terminalStore", () => ({
  harnessIds: () => new Set(h.harness),
  terminalStore: {
    get byId() {
      return h.byId;
    },
  },
}));

import { invoke } from "@tauri-apps/api/core";

import {
  revealScrollbackMatch,
  runScrollbackSearch,
  type ScrollbackMatch,
} from "./scrollbackSearch";
import { __resetTerminalTextSourceForTests, GREP_CACHE_TTL_MS } from "./terminalTextSource";

const invokeMock = vi.mocked(invoke);

function harness(...ids: string[]): void {
  h.harness = ids;
  h.byId = Object.fromEntries(
    ids.map((id) => [
      id,
      { session_id: id, kind: "claude-code", project_slug: "p", worktree_id: null },
    ]),
  );
}

type Hit = { row: number; col: number; length: number; line: string; buffer: string };
const hit = (row: number, line: string, buffer = "tmux-history", needle = "error"): Hit => ({
  row,
  col: line.toLowerCase().indexOf(needle),
  length: needle.length,
  line,
  buffer,
});

function backendReturns(bySession: Record<string, Hit[]>): void {
  invokeMock.mockImplementation(async (cmd: string) => {
    if (cmd !== "terminal_capture_text") throw new Error(`unexpected ${cmd}`);
    return Object.entries(bySession).map(([sessionId, matches]) => ({
      sessionId,
      normal: "",
      alternate: null,
      matches,
    }));
  });
}

const search = (query: string): Promise<ScrollbackMatch[]> =>
  runScrollbackSearch({ query, cancel: { aborted: false } });

const summary = (hits: ScrollbackMatch[]) =>
  hits.map((m) => `${m.sessionId}|${m.buffer}|${m.row}|${m.line}`);

beforeEach(() => {
  invokeMock.mockReset();
  __resetTerminalTextSourceForTests();
  h.landOnNativeMatch.mockReset();
  harness();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("runScrollbackSearch", () => {
  it("lists every session's hits in session order, from one backend call", async () => {
    harness("a", "b", "c");
    backendReturns({
      a: [hit(40, "error: one"), hit(39, "error: older")],
      b: [hit(120, "error: now")],
      c: [hit(3, "error: other project")],
    });

    const hits = await search("error");

    expect(summary(hits)).toEqual([
      "a|tmux-history|40|error: one",
      "a|tmux-history|39|error: older",
      "b|tmux-history|120|error: now",
      "c|tmux-history|3|error: other project",
    ]);
    expect(hits[2]).toMatchObject({
      kind: "claude-code",
      projectSlug: "p",
      tabLabel: "tab b",
    });
    expect(invokeMock).toHaveBeenCalledTimes(1);
    expect(invokeMock).toHaveBeenCalledWith("terminal_capture_text", {
      sessionIds: ["a", "b", "c"],
      query: "error",
    });
  });

  it("returns an alternate-screen session's frame hits as tmux-live", async () => {
    harness("alt");
    backendReturns({
      alt: [
        hit(2, "$ error-prone-script", "tmux-history"),
        hit(14, "│ error: tool failed │", "tmux-live"),
      ],
    });

    expect(summary(await search("error"))).toEqual([
      "alt|tmux-history|2|$ error-prone-script",
      "alt|tmux-live|14|│ error: tool failed │",
    ]);
  });

  it("drops a line the backend reports twice, and caps hits per session and overall", async () => {
    harness(...Array.from({ length: 9 }, (_, i) => `s${i}`));
    const many = (prefix: string) =>
      Array.from({ length: 12 }, (_, i) => hit(i, `error ${prefix}${i}`));
    backendReturns({
      s0: [hit(5, "error: twice"), hit(5, "error: twice"), hit(4, "error: once")],
      ...Object.fromEntries(Array.from({ length: 8 }, (_, i) => [`s${i + 1}`, many(`s${i + 1}-`)])),
    });

    const hits = await search("error");

    expect(summary(hits.filter((m) => m.sessionId === "s0"))).toEqual([
      "s0|tmux-history|5|error: twice",
      "s0|tmux-history|4|error: once",
    ]);
    expect(hits.filter((m) => m.sessionId === "s1")).toHaveLength(8);
    expect(hits).toHaveLength(60);
  });

  it("degrades to no hits when the backend fails, and asks again next time", async () => {
    harness("a");
    invokeMock.mockRejectedValue(new Error("tmux gone"));

    await expect(search("error")).resolves.toEqual([]);
    // A failure is not cached: the same query asks again.
    await search("error");
    expect(invokeMock).toHaveBeenCalledTimes(2);
  });

  it("survives an invoke that throws synchronously", async () => {
    harness("a");
    invokeMock.mockImplementation(() => {
      throw new Error("no ipc");
    });

    await expect(search("error")).resolves.toEqual([]);
  });

  it("asks nothing for an empty query or without harness sessions", async () => {
    harness("a");
    await expect(search("")).resolves.toEqual([]);
    harness();
    await expect(search("error")).resolves.toEqual([]);
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("returns nothing once cancelled", async () => {
    harness("a");
    backendReturns({ a: [hit(1, "error: x")] });
    const cancel = { aborted: false };
    const pending = runScrollbackSearch({ query: "error", cancel });
    cancel.aborted = true;
    await expect(pending).resolves.toEqual([]);
  });

  it("reuses a grep for the same query briefly, then asks again", async () => {
    harness("a");
    backendReturns({ a: [hit(1, "error: x")] });
    let now = 1_000_000;
    vi.spyOn(Date, "now").mockImplementation(() => now);

    await search("error");
    now += GREP_CACHE_TTL_MS - 1;
    const again = await search("error");
    expect(invokeMock).toHaveBeenCalledTimes(1);
    expect(summary(again)).toEqual(["a|tmux-history|1|error: x"]);

    await search("err");
    expect(invokeMock).toHaveBeenCalledTimes(2);

    now += GREP_CACHE_TTL_MS;
    await search("error");
    expect(invokeMock).toHaveBeenCalledTimes(3);
  });
});

describe("revealScrollbackMatch", () => {
  function match(sessionId: string, buffer: ScrollbackMatch["buffer"]): ScrollbackMatch {
    return {
      sessionId,
      kind: "claude-code",
      projectSlug: "p",
      tabLabel: `tab ${sessionId}`,
      row: 7,
      col: 0,
      length: 5,
      line: "error: x",
      buffer,
    };
  }

  function focusRequests(run: () => void): unknown[] {
    const out: unknown[] = [];
    const onFocus = (e: Event): void => {
      out.push((e as CustomEvent).detail);
    };
    window.addEventListener("terminal-focus-requested", onFocus);
    try {
      run();
    } finally {
      window.removeEventListener("terminal-focus-requested", onFocus);
    }
    return out;
  }

  it("focuses the pane and lands its terminal on a match with a native search", () => {
    const requests = focusRequests(() =>
      revealScrollbackMatch(match("s1", "tmux-history"), "  error "),
    );
    expect(requests).toEqual([{ sessionId: "s1" }]);
    expect(h.landOnNativeMatch).toHaveBeenCalledWith("s1", "error");
  });

  it("searches a session whose pane is not mounted yet (another project, parked)", () => {
    revealScrollbackMatch(match("elsewhere", "tmux-live"), "error");
    expect(h.landOnNativeMatch).toHaveBeenCalledWith("elsewhere", "error");
  });

  it("only focuses for an empty query", () => {
    const requests = focusRequests(() => revealScrollbackMatch(match("s1", "tmux-history"), "   "));
    expect(requests).toEqual([{ sessionId: "s1" }]);
    expect(h.landOnNativeMatch).not.toHaveBeenCalled();
  });
});
