import { describe, expect, it } from "vitest";
import {
  DOPPEL_BODY_STROKE,
  DOPPEL_GROUND,
  DOPPEL_LOOP_SECONDS,
  DOPPEL_PING_SECONDS,
  doppelPose,
} from "./doppelRig";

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
