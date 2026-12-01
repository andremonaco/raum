import { describe, expect, it } from "vitest";
import {
  DOPPEL_BODY_STROKE,
  DOPPEL_GROUND,
  DOPPEL_LOOP_SECONDS,
  DOPPEL_MOOD_LOOP,
  DOPPEL_PING_SECONDS,
  DOPPEL_REACTION_SECONDS,
  type DoppelMood,
  type DoppelPose,
  doppelBlend,
  doppelMoodPose,
  doppelMoodRest,
  doppelMoodStill,
  doppelPose,
  doppelReactionPose,
} from "./doppelRig";

const MOODS: DoppelMood[] = ["idle", "thinking", "attention", "asleep"];

/** Every number in a pose, rounded, so two poses compare as values. */
const numbers = (pose: DoppelPose) =>
  JSON.stringify(pose, (_k, v) => (typeof v === "number" ? Number(v.toFixed(3)) : v));

const STEP = 1 / 120;
const times = Array.from({ length: Math.round(DOPPEL_LOOP_SECONDS / STEP) }, (_, i) => i * STEP);

describe("doppelPose", () => {
  it("rests as an upright x with the cap on its upper-right tip", () => {
    const pose = doppelPose(0);
    const [arm, , leg] = pose.limbs;
    expect(arm.x).toBeCloseTo(67, 0);
    expect(arm.y).toBeCloseTo(49, 0);
    expect(leg.y + DOPPEL_BODY_STROKE / 2).toBeCloseTo(DOPPEL_GROUND, 0);
    expect(pose.hat.x).toBeCloseTo(arm.x, 0);
    expect(pose.hat.y).toBeLessThan(arm.y);
    expect(pose.hatShadow.opacity).toBe(0);
  });

  it("loops without a seam", () => {
    const start = doppelPose(0);
    const end = doppelPose(DOPPEL_LOOP_SECONDS - 1e-6);
    expect(end.body).toBe(start.body);
    expect(end.hat.x).toBeCloseTo(start.hat.x, 3);
    expect(end.hat.y).toBeCloseTo(start.hat.y, 3);
    expect(end.hat.rot).toBeCloseTo(start.hat.rot, 3);
    expect(end.eyes).toEqual(start.eyes);
  });

  it("moves the cap continuously through every hand-off", () => {
    let previous = doppelPose(0).hat;
    for (const t of times) {
      const { hat } = doppelPose(t);
      // The fastest real motion (the toss) covers about 2.6 units per step;
      // a broken hand-off between phases would be an order of magnitude more.
      expect(Math.hypot(hat.x - previous.x, hat.y - previous.y), `jump at ${t}s`).toBeLessThan(4);
      previous = hat;
    }
  });

  it("never drops the cap through the ground", () => {
    for (const t of times) {
      expect(doppelPose(t).hat.y, `at ${t}s`).toBeLessThanOrEqual(DOPPEL_GROUND + 1e-6);
    }
  });

  it("drops a ping in while the cap is still on", () => {
    const pose = doppelPose(DOPPEL_PING_SECONDS);
    expect(pose.hatShadow.opacity).toBe(0);
    expect(pose.hat.y).toBeLessThan(pose.limbs[0].y);
  });
});

describe("doppelMoodPose", () => {
  it("is calm at rest exactly as the still mark is drawn", () => {
    const idle = doppelMoodPose("idle", 0);
    const mark = doppelPose(0);
    expect(idle.body).toBe(mark.body);
    expect(idle.eyes).toEqual(mark.eyes);
    expect(numbers(idle)).toBe(numbers(mark));
  });

  it("loops every mood without a seam", () => {
    for (const mood of MOODS) {
      const start = doppelMoodPose(mood, 0);
      const end = doppelMoodPose(mood, DOPPEL_MOOD_LOOP[mood] - 1e-6);
      expect(numbers(end), mood).toBe(numbers(start));
    }
  });

  it("sleeps with its eyes shut, sagging, and the cap drooping", () => {
    const asleep = doppelMoodRest("asleep");
    const idle = doppelMoodRest("idle");
    expect(asleep.eyes.open).toBeLessThan(0.1);
    expect(asleep.frame.sy).toBeLessThan(1);
    expect(asleep.hat.rot).toBeGreaterThan(idle.hat.rot);
    // And never moves, so a sleeping figure is never redrawn.
    expect(doppelMoodStill("asleep", 3)).toBe(Infinity);
  });

  it("perks up for attention: taller, arms up, eyes wide and on you", () => {
    const attention = doppelMoodRest("attention");
    const idle = doppelMoodRest("idle");
    expect(attention.frame.sy).toBeGreaterThan(idle.frame.sy);
    expect(attention.eyes.size).toBeGreaterThan(idle.eyes.size);
    expect(attention.eyes.dy).toBeLessThan(0);
    // The upper arm tips are higher than at rest.
    expect(attention.limbs[0].y).toBeLessThan(idle.limbs[0].y);
    expect(attention.limbs[1].y).toBeLessThan(idle.limbs[1].y);
  });

  it("looks around while thinking: left, right and up within one loop", () => {
    const loop = DOPPEL_MOOD_LOOP.thinking;
    const eyes = Array.from({ length: 200 }, (_, i) =>
      doppelMoodPose("thinking", (i / 200) * loop),
    );
    expect(Math.min(...eyes.map((p) => p.eyes.dx))).toBeLessThan(-2);
    expect(Math.max(...eyes.map((p) => p.eyes.dx))).toBeGreaterThan(2);
    expect(Math.min(...eyes.map((p) => p.eyes.dy))).toBeLessThan(-2);
    expect(doppelMoodStill("thinking", 1)).toBe(0);
    // Without motion it still reads as looking away.
    expect(doppelMoodRest("thinking").eyes.dy).toBeLessThan(0);
  });

  it("holds exactly still between its blinks and glances", () => {
    for (const mood of ["idle", "attention"] as const) {
      const loop = DOPPEL_MOOD_LOOP[mood];
      let stillSpans = 0;
      for (let t = 0; t < loop; t += 0.05) {
        const still = doppelMoodStill(mood, t);
        if (still < 0.02) continue;
        stillSpans++;
        const from = numbers(doppelMoodPose(mood, t));
        for (const f of [0.25, 0.5, 0.99]) {
          expect(numbers(doppelMoodPose(mood, t + still * f)), `${mood} at ${t}s`).toBe(from);
        }
      }
      expect(stillSpans, mood).toBeGreaterThan(0);
    }
    // In the middle of a blink it is moving.
    expect(doppelMoodStill("idle", 2.1)).toBe(0);
    // Just before one, it says how long until then.
    expect(doppelMoodStill("idle", 1.5)).toBeCloseTo(0.5, 5);
  });

  it("never drops the cap through the ground", () => {
    for (const mood of MOODS) {
      for (let t = 0; t < DOPPEL_MOOD_LOOP[mood]; t += 1 / 60) {
        expect(doppelMoodPose(mood, t).hat.y, `${mood} at ${t}s`).toBeLessThan(DOPPEL_GROUND);
      }
    }
  });
});

describe("doppelReactionPose", () => {
  it("perks into the attention pose and cheers back to rest", () => {
    const perked = doppelReactionPose("perk", DOPPEL_REACTION_SECONDS.perk);
    const attention = doppelMoodPose("attention", 0);
    expect(perked.body).toBe(attention.body);
    expect(perked.eyes).toEqual(attention.eyes);
    const cheered = doppelReactionPose("cheer", DOPPEL_REACTION_SECONDS.cheer);
    expect(cheered.body).toBe(doppelMoodPose("idle", 0).body);
    expect(cheered.eyes.open).toBe(1);
  });

  it("jumps for joy with the cap still on", () => {
    let highest = 0;
    for (let t = 0; t <= DOPPEL_REACTION_SECONDS.cheer; t += 1 / 60) {
      const pose = doppelReactionPose("cheer", t);
      highest = Math.max(highest, -pose.frame.y);
      // Worn: the cap stays just above its arm tip, whatever the body does.
      expect(pose.hatShadow.opacity, `at ${t}s`).toBe(0);
    }
    expect(highest).toBeGreaterThan(10);
  });

  it("plays the whole cap trick from the ping as the routine", () => {
    expect(doppelReactionPose("routine", 1).body).toBe(doppelPose(DOPPEL_PING_SECONDS + 1).body);
  });
});

describe("doppelBlend", () => {
  it("eases from one pose to the next without snapping", () => {
    const a = doppelMoodRest("asleep");
    const b = doppelMoodRest("attention");
    expect(doppelBlend(a, b, 0)).toBe(a);
    expect(doppelBlend(a, b, 1)).toBe(b);
    const mid = doppelBlend(a, b, 0.5);
    expect(mid.frame.sy).toBeCloseTo((a.frame.sy + b.frame.sy) / 2, 6);
    expect(mid.eyes.open).toBeCloseTo((a.eyes.open + b.eyes.open) / 2, 6);
    expect(mid.hat.rot).toBeCloseTo((a.hat.rot + b.hat.rot) / 2, 6);
    // The transform string follows the blended frame.
    expect(mid.body).toContain(`rotate(${mid.frame.lean.toFixed(2)}`);
  });
});
