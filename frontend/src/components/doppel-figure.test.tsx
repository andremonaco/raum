/**
 * The figure's animation loop: it follows `prefers-reduced-motion` as the
 * user changes it, and it draws nothing while the window is hidden.
 */
import { cleanup, render, screen } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => null), Channel: class {} }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));

import { DoppelFigure, __resetDoppelFigureForTests } from "./doppel-figure";

/** Frames asked for and not yet cancelled. */
let frames: Map<number, FrameRequestCallback>;
let nextFrame: number;
let motion: { matches: boolean; listeners: ((e: { matches: boolean }) => void)[] };

const setReduced = (matches: boolean) => {
  motion.matches = matches;
  for (const l of motion.listeners) l({ matches });
};
const setHidden = (hidden: boolean) => {
  Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
  document.dispatchEvent(new Event("visibilitychange"));
};
/** Run the frames waiting now (each may ask for the next). */
const runFrames = () => {
  const due = [...frames.entries()];
  frames.clear();
  for (const [, cb] of due) cb(performance.now());
};

beforeEach(() => {
  frames = new Map();
  nextFrame = 1;
  vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => {
    const id = nextFrame++;
    frames.set(id, cb);
    return id;
  });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => frames.delete(id));
  motion = { matches: false, listeners: [] };
  vi.stubGlobal("matchMedia", () => ({
    get matches() {
      return motion.matches;
    },
    addEventListener: (_: string, l: (e: { matches: boolean }) => void) => motion.listeners.push(l),
  }));
  __resetDoppelFigureForTests();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  Object.defineProperty(document, "hidden", { configurable: true, get: () => false });
  __resetDoppelFigureForTests();
});

describe("DoppelFigure", () => {
  it("comes to rest when reduced motion is switched on, and alive again when off", () => {
    // `thinking` moves all the time: a frame is always waiting.
    render(() => <DoppelFigure mood="thinking" />);
    runFrames();
    expect(frames.size).toBe(1);

    setReduced(true);
    expect(frames.size).toBe(0);
    runFrames();
    expect(frames.size).toBe(0);

    setReduced(false);
    expect(frames.size).toBe(1);
    expect(screen.getByTestId("doppel-figure").getAttribute("data-mood")).toBe("thinking");
  });

  it("starts still under reduced motion and plays no reaction", () => {
    setReduced(true);
    render(() => <DoppelFigure mood="thinking" greet="cheer" />);
    expect(frames.size).toBe(0);
  });

  it("draws nothing while the window is hidden, and picks up again when shown", () => {
    render(() => <DoppelFigure mood="thinking" />);
    runFrames();
    expect(frames.size).toBe(1);

    setHidden(true);
    expect(frames.size).toBe(0);
    runFrames();
    expect(frames.size).toBe(0);

    setHidden(false);
    expect(frames.size).toBe(1);
  });
});
