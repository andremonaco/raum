/**
 * Doppel's rig: a pure function from time to pose.
 *
 * Doppel is an x² — a chunky x whose two lower strokes are legs and whose two
 * upper strokes are arms, wearing a small 2 as a cap on its upper-right arm
 * tip. The routine it loops through:
 *
 *   idle        breathes, blinks, glances around
 *   3.0 – 3.8   a happy jump; the cap keeps going when the x comes back down
 *   3.5 – 4.9   the cap tumbles, lands to the right, bounces twice and rocks
 *               to rest; the x pats its bare arm tip, then spots the cap
 *   5.5 – 6.6   winds up and hops over in two hops
 *   6.7 – 7.8   bends onto its right foot, flicks the cap into the air with
 *               its arm and catches it on the way back up
 *   7.9 – 8.4   a pleased squint and a little wiggle
 *   8.5 – 9.7   hops home, the cap lagging behind each hop, and settles
 *
 * Over that routine sit the moods the face shows for Doppel's real state
 * (`doppelMoodPose`): idle, thinking (looking around while a look runs),
 * attention (perked up, something new for you), asleep (off or paused),
 * reading (glasses on, studying the project), searching (a magnifier held
 * up, researching) and watching (a slow scan while it checks the watches),
 * and short reactions played once over a mood (`doppelReactionPose`): a perk
 * when something urgent arrives, a cheer when something was handled, a send
 * when it starts an agent off on a fix. Each mood holds still between its
 * blinks and glances; `doppelMoodStill` says for how long, so a figure need
 * not redraw while nothing moves.
 *
 * Two moods carry a prop (`DoppelPose.prop`): reading glasses over the eyes,
 * or a magnifier in the upper-left arm, the free one, the way the cap sits on
 * the right. A prop fades in and out with the blend between moods.
 *
 * Everything here is plain math so the component only has to write the result
 * into the DOM once per frame. Coordinates are view-box units (0–112), angles
 * are degrees, clockwise positive like SVG.
 */

export const DOPPEL_LOOP_SECONDS = 12;
/** Where a ping drops into the loop: just before the wind-up for the jump. */
export const DOPPEL_PING_SECONDS = 2.85;
/** Where the routine has settled again after the cap trick. */
const ROUTINE_SETTLED = 9.9;

export const DOPPEL_GROUND = 100.5;
export const DOPPEL_BODY_STROKE = 19;
export const DOPPEL_HAT_STROKE = 7;
/** The 2, drawn around its seat: the point of the foot that rests on the arm tip. */
export const DOPPEL_HAT_PATH = "M-9.5 -13.7A7.5 7.5 0 1 1 2 -12.7L-7 -3.7H14";

const CENTER = { x: 46, y: 70 };
const LIMB_LENGTH = 29.7;
/** Upper-right arm, upper-left arm, lower-right leg, lower-left leg. */
const LIMB_REST = [-45, -135, 45, 135] as const;
const FEET = { x: 46, y: DOPPEL_GROUND };
const RIGHT_FOOT = { x: 67, y: DOPPEL_GROUND };
const LEFT_FOOT = { x: 25, y: DOPPEL_GROUND };
/** How the cap sits when worn: lifted off the tip centre and cocked. */
const HAT_SEAT_LIFT = 9;
const HAT_WORN_TILT = 10;
const HAT_REST = { x: 137, rot: 354 };
/** Where the cap first touches down, and where its first bounce ends. */
const HAT_LANDING = [126, 133] as const;

/** The magnifier, drawn around its lens centre with the handle along +x
 *  (toward the hand): the lens ring, and where the handle starts and ends. */
export const DOPPEL_LENS_RADIUS = 7.5;
export const DOPPEL_LENS_STROKE = 5.5;
export const DOPPEL_LENS_HANDLE = [10.5, 15] as const;
export const DOPPEL_LENS_HANDLE_STROKE = 6;
/** How far from the body centre, along the upper-left arm, the lens sits:
 *  a short stretch of handle shows between the arm tip and the ring. */
const LENS_REACH = LIMB_LENGTH + 23;

export interface DoppelPoint {
  x: number;
  y: number;
}

/** Where the body is and how it is squashed and leaning; `body` is built from it. */
export interface DoppelFrame {
  x: number;
  y: number;
  lean: number;
  sx: number;
  sy: number;
}

export interface DoppelPose {
  frame: DoppelFrame;
  /** SVG transform for the group holding the four limbs and the eyes. */
  body: string;
  /** Limb tips in body space; every limb starts at `center`. */
  center: DoppelPoint;
  limbs: [DoppelPoint, DoppelPoint, DoppelPoint, DoppelPoint];
  eyes: {
    /** Offset of both eyes from their home, in body space. */
    dx: number;
    dy: number;
    /** 1 open, 0 shut. */
    open: number;
    /** Overall eye scale; above 1 when startled. */
    size: number;
  };
  hat: { x: number; y: number; rot: number; sx: number; sy: number };
  bodyShadow: { x: number; scale: number; opacity: number };
  hatShadow: { x: number; scale: number; opacity: number };
  prop: DoppelProp;
}

/** What the figure wears or holds besides its cap. */
export type DoppelPropKind = "none" | "glasses" | "magnifier";

export interface DoppelProp {
  kind: DoppelPropKind;
  /** How much of it shows, 0–1: a prop fades in and out, it never pops. */
  opacity: number;
  /** Where the magnifier's lens is (view-box space) and how it is turned.
   *  Every pose has one, at the tip of the upper-left arm, so a magnifier
   *  being put away follows the arm down. */
  lens: { x: number; y: number; rot: number };
}

type Ease = (u: number) => number;
type Key = readonly [time: number, value: number, ease?: Ease];

const linear: Ease = (u) => u;
const easeIn: Ease = (u) => u * u * u;
const easeOut: Ease = (u) => 1 - (1 - u) ** 3;
const easeInOut: Ease = (u) => (u < 0.5 ? 4 * u * u * u : 1 - (-2 * u + 2) ** 3 / 2);
const easeOutBack: Ease = (u) => 1 + 2.7 * (u - 1) ** 3 + 1.7 * (u - 1) ** 2;

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));
const lerp = (a: number, b: number, u: number) => a + (b - a) * u;
const rad = (deg: number) => (deg * Math.PI) / 180;

/** Piecewise track; each key's ease shapes the segment that arrives at it. */
function track(t: number, keys: readonly Key[]): number {
  const first = keys[0];
  if (t <= first[0]) return first[1];
  for (let i = 1; i < keys.length; i++) {
    const [time, value, ease = easeInOut] = keys[i];
    if (t <= time) {
      const [prevTime, prevValue] = keys[i - 1];
      return lerp(prevValue, value, ease((t - prevTime) / (time - prevTime)));
    }
  }
  return keys[keys.length - 1][1];
}

/** Raised-cosine bump: 1 at `at`, 0 from `half` seconds away. */
function bump(t: number, at: number, half: number): number {
  const d = Math.abs(t - at);
  return d >= half ? 0 : 0.5 * (1 + Math.cos((Math.PI * d) / half));
}

/** A spring that has just been struck: starts at 1, rings down to 0. */
function ring(tau: number, decay: number, frequency: number): number {
  return tau < 0 ? 0 : Math.exp(-decay * tau) * Math.cos(frequency * tau);
}

interface Hop {
  from: number;
  to: number;
  height: number;
}

const JUMP: Hop = { from: 3.25, to: 3.75, height: 15 };
const STARTLE: Hop = { from: 4.74, to: 4.92, height: 3.5 };
const HOPS_OUT: Hop[] = [
  { from: 5.75, to: 6.15, height: 9 },
  { from: 6.2, to: 6.6, height: 9 },
];
const HOPS_HOME: Hop[] = [
  { from: 8.5, to: 8.9, height: 9 },
  { from: 8.95, to: 9.35, height: 9 },
];
const ALL_HOPS: Hop[] = [JUMP, STARTLE, ...HOPS_OUT, ...HOPS_HOME];
/** Hops the cap rides along on. */
const WORN_HOPS: Hop[] = [JUMP, ...HOPS_HOME];

const HAT_DETACH = 3.5;
const HAT_LAND = 4.25;
const HAT_BOUNCE_1 = 4.55;
const HAT_BOUNCE_2 = 4.73;
const HAT_TOSS = 7.22;
const HAT_CATCH = 7.8;

/** 0 on the ground, 1 at the top of a hop. */
function arc(t: number, hop: Hop): number {
  if (t <= hop.from || t >= hop.to) return 0;
  const u = (t - hop.from) / (hop.to - hop.from);
  return 4 * u * (1 - u);
}

/** Vertical squash and stretch around one hop: crouch, stretch, land, recover. */
function hopStretch(t: number, hop: Hop): number {
  const { from, to } = hop;
  const amount = hop.height / 15;
  const mid = (from + to) / 2;
  return (
    1 +
    amount *
      (track(t, [
        [from - 0.22, 1],
        [from - 0.05, 0.955, easeOut],
        [from + 0.07, 1.035, easeOut],
        [mid, 1, easeInOut],
        [to - 0.02, 1.025, easeIn],
        [to + 0.07, 0.945, easeOut],
        [to + 0.2, 1.015, easeOut],
        [to + 0.36, 1, easeInOut],
      ]) -
        1)
  );
}

interface Body extends DoppelFrame {
  /** Per-limb angle offsets from rest. */
  limbs: [number, number, number, number];
}

function bodyAt(t: number): Body {
  const breath = Math.sin((t * 2 * Math.PI) / 2.4);
  let air = 0;
  let height = 0;
  let stretch = 1 + 0.012 * breath;
  for (const hop of ALL_HOPS) {
    const a = arc(t, hop);
    air = Math.max(air, a);
    height += a * hop.height;
    stretch *= hopStretch(t, hop);
  }
  // Bending down, the flick, and the give when the cap lands.
  stretch *= track(t, [
    [6.7, 1],
    [7.15, 0.96],
    [7.24, 0.96],
    [7.42, 1.04, easeOut],
    [7.7, 1],
    [HAT_CATCH, 1],
    [HAT_CATCH + 0.08, 0.955, easeOut],
    [HAT_CATCH + 0.24, 1.015, easeOut],
    [HAT_CATCH + 0.4, 1],
  ]);
  const sy = clamp(stretch, 0.93, 1.05);

  const x = track(t, [
    [HOPS_OUT[0].from, 0],
    [HOPS_OUT[0].to, 16, linear],
    [HOPS_OUT[1].from, 16],
    [HOPS_OUT[1].to, 30, linear],
    [HOPS_HOME[0].from, 30],
    [HOPS_HOME[0].to, 14, linear],
    [HOPS_HOME[1].from, 14],
    [HOPS_HOME[1].to, 0, linear],
  ]);

  const lean =
    track(t, [
      [5.5, 0],
      [5.72, -7, easeOut],
      [5.9, 9],
      [6.6, 9],
      [6.72, 5],
      [7.15, 40],
      [7.25, 40],
      [7.55, -5, easeOut],
      [7.8, 0],
      [8.3, 0],
      [8.48, 5, easeOut],
      [8.62, -9],
      [9.35, -9],
      [9.5, 4, easeOut],
      [9.72, 0],
    ]) +
    // The pleased wiggle once the cap is back on.
    4 * Math.sin((t - 7.92) * 22) * bump(t, 8.1, 0.2);

  const sway = 1.6 * breath;
  const fling = 9 * air;
  const tuck = 7 * air;
  // Upper-right arm: pats the bare tip, reaches for the cap, flicks, catches.
  const reach = track(t, [
    [4.15, 0],
    [4.32, -30, easeOut],
    [4.42, -22],
    [4.52, -32],
    [4.62, -22],
    [4.72, -32],
    [4.95, 0, easeOutBack],
    [6.7, 0],
    [7.15, 40],
    [7.22, 45, easeIn],
    [7.4, -18, easeOut],
    [HAT_CATCH, -4],
    [HAT_CATCH + 0.08, 11, easeOut],
    [HAT_CATCH + 0.26, -3, easeOut],
    [HAT_CATCH + 0.42, 0],
  ]);
  // Upper-left arm swings out as a counterweight while bending down.
  const counter = track(t, [
    [6.7, 0],
    [7.15, -24],
    [7.25, -24],
    [7.5, 10, easeOut],
    [7.8, 0],
  ]);
  // The left leg lifts off the ground with the bend.
  const lift = track(t, [
    [6.75, 0],
    [7.15, 16],
    [7.25, 16],
    [7.6, 0],
  ]);

  return {
    x,
    y: -height,
    lean,
    sx: 1 + (1 - sy) * 0.5,
    sy,
    limbs: [reach - sway - fling, counter + sway + fling, tuck, lift - tuck],
  };
}

function limbTip(index: number, offset: number): DoppelPoint {
  const angle = rad(LIMB_REST[index] + offset);
  return {
    x: CENTER.x + LIMB_LENGTH * Math.cos(angle),
    y: CENTER.y + LIMB_LENGTH * Math.sin(angle),
  };
}

/** Body space to view-box space: squash about the feet, lean on a foot, move. */
function toWorld(body: Body, p: DoppelPoint): DoppelPoint {
  const sx = FEET.x + (p.x - FEET.x) * body.sx;
  const sy = FEET.y + (p.y - FEET.y) * body.sy;
  const pivot = body.lean >= 0 ? RIGHT_FOOT : LEFT_FOOT;
  const a = rad(body.lean);
  const dx = sx - pivot.x;
  const dy = sy - pivot.y;
  return {
    x: pivot.x + dx * Math.cos(a) - dy * Math.sin(a) + body.x,
    y: pivot.y + dx * Math.sin(a) + dy * Math.cos(a) + body.y,
  };
}

function bodyTransform(body: DoppelFrame): string {
  const pivot = body.lean >= 0 ? RIGHT_FOOT : LEFT_FOOT;
  return (
    `translate(${body.x.toFixed(2)} ${body.y.toFixed(2)}) ` +
    `rotate(${body.lean.toFixed(2)} ${pivot.x} ${pivot.y}) ` +
    `translate(${FEET.x} ${FEET.y}) scale(${body.sx.toFixed(4)} ${body.sy.toFixed(4)}) ` +
    `translate(${-FEET.x} ${-FEET.y})`
  );
}

interface HatPose {
  x: number;
  y: number;
  rot: number;
  sx: number;
  sy: number;
}

/** The cap seated on the arm tip, with the lag it picks up from hops. `hops`
 *  are the hops it rides along on, `travel` which way it trails, `tilt` how
 *  much further than usual it is cocked. */
function wornHat(
  t: number,
  body: Body,
  hops: readonly Hop[] = WORN_HOPS,
  travel: number = t > HOPS_HOME[0].from - 0.1 ? 1 : -1,
  tilt = 0,
): HatPose {
  const tip = limbTip(0, body.limbs[0]);
  const seat = toWorld(body, { x: tip.x, y: tip.y - HAT_SEAT_LIFT });
  let lift = 0;
  let squash = 0;
  let lag = 0;
  for (const hop of hops) {
    // The cap leaves the tip a beat late and comes down a beat late.
    lift += 2.2 * arc(t - 0.05, hop);
    squash += 0.2 * ring(t - hop.to - 0.04, 11, 24);
    lag += 7 * bump(t, hop.from + 0.08, 0.14) - 6 * ring(t - hop.to - 0.03, 9, 20);
  }
  const sy = 1 - squash;
  return {
    x: seat.x,
    y: seat.y - lift,
    rot: HAT_WORN_TILT + tilt + body.lean + 0.5 * body.limbs[0] + travel * lag,
    sx: 1 + squash * 0.6,
    sy,
  };
}

/** A thrown arc between two points, peaking `peak` above the straight line. */
function thrown(from: DoppelPoint, to: DoppelPoint, peak: number, u: number): DoppelPoint {
  return { x: lerp(from.x, to.x, u), y: lerp(from.y, to.y, u) - peak * 4 * u * (1 - u) };
}

function hatAt(t: number, body: Body): HatPose {
  if (t < HAT_DETACH || t >= HAT_CATCH) {
    const worn = wornHat(t, body);
    // Landing back on the tip: the cap squashes and rings out.
    const landed = 0.15 * ring(t - HAT_CATCH, 9, 21);
    return { ...worn, sx: worn.sx + landed * 0.6, sy: worn.sy - landed };
  }

  const ground = DOPPEL_GROUND;
  if (t < HAT_LAND) {
    const start = wornHat(HAT_DETACH, bodyAt(HAT_DETACH));
    const u = (t - HAT_DETACH) / (HAT_LAND - HAT_DETACH);
    const p = thrown(start, { x: HAT_LANDING[0], y: ground }, 27, u);
    return { ...p, rot: lerp(start.rot, 300, easeIn(u) * 0.35 + u * 0.65), sx: 1, sy: 1 };
  }
  if (t < HAT_BOUNCE_1) {
    const u = (t - HAT_LAND) / (HAT_BOUNCE_1 - HAT_LAND);
    const p = thrown({ x: HAT_LANDING[0], y: ground }, { x: HAT_LANDING[1], y: ground }, 7, u);
    const squash = 0.22 * bump(t, HAT_LAND, 0.07);
    return { ...p, rot: lerp(300, 346, u), sx: 1 + squash * 0.6, sy: 1 - squash };
  }
  if (t < HAT_BOUNCE_2) {
    const u = (t - HAT_BOUNCE_1) / (HAT_BOUNCE_2 - HAT_BOUNCE_1);
    const p = thrown({ x: HAT_LANDING[1], y: ground }, { x: HAT_REST.x, y: ground }, 2.5, u);
    const squash = 0.12 * bump(t, HAT_BOUNCE_1, 0.06);
    return { ...p, rot: lerp(346, 357, u), sx: 1 + squash * 0.6, sy: 1 - squash };
  }
  if (t < HAT_TOSS) {
    // Rocks on its foot until it comes to rest, then gets nudged by the arm.
    const rock = 3 * ring(t - HAT_BOUNCE_2, 5, 15);
    const nudge = 6 * bump(t, HAT_TOSS, 0.09);
    return { x: HAT_REST.x, y: ground, rot: HAT_REST.rot + rock + nudge, sx: 1, sy: 1 };
  }

  const target = wornHat(HAT_CATCH, bodyAt(HAT_CATCH));
  const u = (t - HAT_TOSS) / (HAT_CATCH - HAT_TOSS);
  // Straight up off the arm tip first, then over to where the tip will be.
  const p = thrown({ x: HAT_REST.x, y: ground }, target, 30, u);
  p.x = lerp(HAT_REST.x, target.x, easeInOut(u) * 0.6 + easeIn(u) * 0.4);
  return { ...p, rot: lerp(HAT_REST.rot + 6, target.rot, easeOut(u)), sx: 1, sy: 1 };
}

function eyesAt(t: number): DoppelPose["eyes"] {
  const dx = track(t, [
    [1.5, 0],
    [1.7, -2.4],
    [2.3, -2.4],
    [2.5, 0],
    [4.0, 0],
    [4.15, 2.2],
    [4.7, 2.2],
    [4.78, 0, easeOut],
    [4.95, 0],
    [5.08, 3.1],
    [7.25, 3.1],
    [7.4, 2.2],
    [7.75, 1.8],
    [7.95, 0],
    [8.4, 0],
    [8.55, -2.6],
    [9.3, -2.6],
    [9.55, 0],
    [10.3, 0],
    [10.45, 2.2],
    [10.95, 2.2],
    [11.1, 0],
  ]);
  const dy = track(t, [
    [4.0, 0],
    [4.15, -2.4],
    [4.7, -2.4],
    [4.78, 0, easeOut],
    [4.95, 0],
    [5.08, 1.4],
    [6.7, 1.4],
    [7.15, 2.2],
    [7.25, 2.2],
    [7.45, -2.6, easeOut],
    [7.75, -2.2],
    [7.95, 0],
    [10.3, 0],
    [10.45, -2.2],
    [10.95, -2.2],
    [11.1, 0],
  ]);
  let shut = 0;
  for (const at of [1.1, 2.9, 5.2, 5.42, 6.68, 9.75, 11.3])
    shut = Math.max(shut, bump(t, at, 0.09));
  // Pleased squint once the cap is back.
  const squint = track(t, [
    [7.84, 0],
    [7.96, 0.62, easeOut],
    [8.36, 0.62],
    [8.5, 0],
  ]);
  // Startled when it spots the cap on the ground; bright-eyed in mid-jump.
  const size = 1 + 0.32 * bump(t, 4.84, 0.2) + 0.1 * arc(t, JUMP) + 0.14 * bump(t, 7.5, 0.25);
  return { dx, dy, open: clamp(1 - Math.max(shut, squint), 0.08, 1), size };
}

const wrap = (seconds: number, loop: number) => ((seconds % loop) + loop) % loop;

/** What a pose wears or holds; the lens is always derived from the arm. */
interface Held {
  kind: DoppelPropKind;
  opacity: number;
}

const EMPTY_HANDED: Held = { kind: "none", opacity: 0 };

/** The magnifier's lens, out along the upper-left arm and turned so its
 *  handle points back into the hand. */
function lensAt(body: Body): DoppelProp["lens"] {
  const angle = LIMB_REST[1] + body.limbs[1];
  const lens = toWorld(body, {
    x: CENTER.x + LENS_REACH * Math.cos(rad(angle)),
    y: CENTER.y + LENS_REACH * Math.sin(rad(angle)),
  });
  return { x: lens.x, y: lens.y, rot: angle + 180 + body.lean };
}

/** A full pose from a body, its cap and its eyes. `hatLoose` is how far the
 *  cap is off the arm (0 worn, 1 on its own), which shows its shadow. */
function assemble(
  body: Body,
  hat: HatPose,
  eyes: DoppelPose["eyes"],
  hatLoose: number,
  held: Held = EMPTY_HANDED,
): DoppelPose {
  const middle = toWorld(body, CENTER);
  const bodyHeight = -body.y;
  const hatHeight = DOPPEL_GROUND - hat.y;
  return {
    frame: { x: body.x, y: body.y, lean: body.lean, sx: body.sx, sy: body.sy },
    body: bodyTransform(body),
    center: CENTER,
    limbs: [
      limbTip(0, body.limbs[0]),
      limbTip(1, body.limbs[1]),
      limbTip(2, body.limbs[2]),
      limbTip(3, body.limbs[3]),
    ],
    eyes,
    hat,
    bodyShadow: {
      x: middle.x,
      scale: clamp(1 - bodyHeight / 45, 0.5, 1) * (0.94 + 0.1 * body.sx),
      opacity: clamp(1 - bodyHeight / 32, 0.35, 1),
    },
    hatShadow: {
      x: hat.x + 2,
      scale: clamp(1 - hatHeight / 90, 0.4, 1),
      opacity: hatLoose * clamp(1 - hatHeight / 70, 0, 1),
    },
    prop: { kind: held.kind, opacity: held.opacity, lens: lensAt(body) },
  };
}

/** The whole pose at `seconds` into the loop (wraps). */
export function doppelPose(seconds: number): DoppelPose {
  const t = wrap(seconds, DOPPEL_LOOP_SECONDS);
  const body = bodyAt(t);
  const hat = hatAt(t, body);
  const hatLoose = track(t, [
    [HAT_DETACH, 0],
    [HAT_DETACH + 0.3, 1],
    [HAT_CATCH - 0.25, 1],
    [HAT_CATCH, 0],
  ]);
  return assemble(body, hat, eyesAt(t), hatLoose);
}

// ── Moods ────────────────────────────────────────────────────────────────

/** What Doppel is doing, as its posture shows it. */
export type DoppelMood =
  | "idle"
  | "thinking"
  | "attention"
  | "asleep"
  | "reading"
  | "searching"
  | "watching";

/** Played once over a mood: `perk` when something urgent arrives, `cheer`
 *  when something was handled, `send` when it starts an agent off on a fix,
 *  `routine` the whole cap trick (for a figure with room around it). */
export type DoppelReaction = "perk" | "cheer" | "send" | "routine";

// Reading: word by word along a line — a quick hop, a short rest — then down
// to the start of the next; after the last line it looks up and goes back to
// the top. Eye offsets stay inside the glasses' rims.
const READING_WORDS = [-1.3, -0.4, 0.5, 1.4] as const;
const READING_LINES = [-0.8, 0, 0.8] as const;
const WORD_HOP = 0.07;
const WORD_REST = 0.32;
const LINE_RETURN = 0.18;
const PAGE_TURN = 0.26;

interface EyeHop {
  at: number;
  length: number;
  dx: number;
  dy: number;
}

/** Every hop of the eyes through one page, in order. */
const READING_HOPS: EyeHop[] = (() => {
  const hops: EyeHop[] = [];
  let t = WORD_REST;
  READING_LINES.forEach((dy, line) => {
    for (const dx of READING_WORDS.slice(1)) {
      hops.push({ at: t, length: WORD_HOP, dx, dy });
      t += WORD_HOP + WORD_REST;
    }
    const next = READING_LINES[line + 1];
    if (next !== undefined) {
      hops.push({ at: t, length: LINE_RETURN, dx: READING_WORDS[0], dy: next });
      t += LINE_RETURN + WORD_REST;
    }
  });
  // Back to the top of the page, blinking on the way.
  hops.push({ at: t + 0.15, length: PAGE_TURN, dx: READING_WORDS[0], dy: READING_LINES[0] });
  return hops;
})();
const PAGE_TURN_AT = READING_HOPS[READING_HOPS.length - 1]!.at;
const READING_BLINKS = [PAGE_TURN_AT + PAGE_TURN / 2];

/** Length of each mood's loop, seconds. */
export const DOPPEL_MOOD_LOOP: Record<DoppelMood, number> = {
  idle: 9,
  thinking: 4.8,
  attention: 7,
  asleep: 8,
  reading: PAGE_TURN_AT + PAGE_TURN + 0.5,
  searching: 6,
  watching: 9,
};

export const DOPPEL_REACTION_SECONDS: Record<DoppelReaction, number> = {
  perk: 1.1,
  cheer: 1.9,
  send: 1.4,
  routine: ROUTINE_SETTLED - DOPPEL_PING_SECONDS,
};

const shut = (t: number, blinks: readonly number[]) =>
  blinks.reduce((s, at) => Math.max(s, bump(t, at, 0.09)), 0);

const rested = (over: Partial<Body> = {}): Body => ({
  x: 0,
  y: 0,
  lean: 0,
  sx: 1,
  sy: 1,
  limbs: [0, 0, 0, 0],
  ...over,
});

/** Perked up: a little taller, arms lifted, eyes wide and on you. */
const PERKED_SY = 1.03;
const PERKED_ARMS = 10;
const PERKED_EYES = { size: 1.14, dy: -1 };

/** Dozing: sagged onto its left foot, arms dropped, eyes shut, cap drooping. */
const ASLEEP_SY = 0.955;
const ASLEEP_LEAN = -4;
const ASLEEP_ARMS = 12;
const ASLEEP_CAP_TILT = 14;

const IDLE_BLINKS = [2.1, 6.9];
const THINKING_BLINKS = [1.4, 3.95];
const ATTENTION_BLINKS = [2.6, 5.6];
const ATTENTION_BOB: Hop = { from: 4.0, to: 4.32, height: 5 };

/** Reading: eyes narrowed and a little smaller behind the glasses, arms
 *  relaxed, a small dip as it goes back to the top of the page. */
const READING_EYES = { size: 0.86, open: 0.72 };
const READING_ARMS = 4;

/** Searching: the magnifier held up in the upper-left arm, leaning in to look
 *  through it. It holds the glass on one spot, then moves it to the next. */
interface SearchSpot {
  /** Upper-left arm, degrees raised from rest. */
  arm: number;
  lean: number;
  dx: number;
  dy: number;
}
const SEARCH_SPOTS: readonly SearchSpot[] = [
  { arm: 15, lean: -2, dx: -2.4, dy: -2 },
  { arm: 21, lean: -3, dx: -2, dy: -2.6 },
  { arm: 12, lean: -1, dx: -2.6, dy: -1.3 },
];
/** When the glass moves on to the next spot, and how long that takes. */
const SEARCH_MOVES = [1.3, 3.0, 4.7] as const;
const SEARCH_MOVE = 0.45;
const SEARCH_BLINKS = [2.4, 5.55];

/** Watching: calm, eyes slowly scanning from one side to the other, the body
 *  following a little. */
const WATCH_GLANCE = { from: 1.2, to: 1.6 };
const WATCH_SCAN = { from: 2.4, to: 5.2 };
const WATCH_BACK = { from: 6.0, to: 6.4 };
const WATCH_EYES = 2.4;
const WATCH_BLINKS = [0.6, 7.6];

/** Calm: still, with a blink now and then and one glance aside. */
function idlePose(t: number): DoppelPose {
  const body = rested();
  const dx = track(t, [
    [4.4, 0],
    [4.6, -2.4],
    [5.7, -2.4],
    [5.9, 0],
  ]);
  const eyes = { dx, dy: 0, open: clamp(1 - shut(t, IDLE_BLINKS), 0.08, 1), size: 1 };
  return assemble(body, wornHat(t, body, [], -1), eyes, 0);
}

/** A look is running: it looks left, right, then up, leaning into each. */
function thinkingPose(t: number): DoppelPose {
  const lean = track(t, [
    [0, 0],
    [0.3, -3],
    [1.2, -3],
    [1.6, 3],
    [2.5, 3],
    [2.8, 0],
  ]);
  const body = rested({ lean, limbs: [-lean, -lean, 0, 0] });
  const dx = track(t, [
    [0, 0],
    [0.3, -2.6],
    [1.2, -2.6],
    [1.6, 2.6],
    [2.5, 2.6],
    [2.8, 1],
    [3.7, 1],
    [4.0, 0],
  ]);
  const dy = track(t, [
    [2.5, 0],
    [2.8, -2.4],
    [3.7, -2.4],
    [4.0, 0],
  ]);
  const eyes = { dx, dy, open: clamp(1 - shut(t, THINKING_BLINKS), 0.08, 1), size: 1 };
  return assemble(body, wornHat(t, body, [], -1), eyes, 0);
}

/** Something new for you: perked up and watching, with a small bob now and then. */
function attentionPose(t: number): DoppelPose {
  const air = arc(t, ATTENTION_BOB);
  const sy = clamp(PERKED_SY * hopStretch(t, ATTENTION_BOB), 0.93, 1.05);
  const body = rested({
    y: -air * ATTENTION_BOB.height,
    sy,
    sx: 1 + (1 - sy) * 0.5,
    limbs: [-PERKED_ARMS - 6 * air, PERKED_ARMS + 6 * air, 4 * air, -4 * air],
  });
  const eyes = {
    dx: 0,
    dy: PERKED_EYES.dy,
    open: clamp(1 - shut(t, ATTENTION_BLINKS), 0.08, 1),
    size: PERKED_EYES.size,
  };
  // The cap rides the small bob rigidly: no ringing, so the pose is still
  // again the moment the bob has settled.
  return assemble(body, wornHat(t, body, [], -1), eyes, 0);
}

/** Off or paused: dozing, perfectly still. */
function asleepPose(): DoppelPose {
  const body = rested({
    lean: ASLEEP_LEAN,
    sy: ASLEEP_SY,
    sx: 1 + (1 - ASLEEP_SY) * 0.5,
    limbs: [ASLEEP_ARMS, -ASLEEP_ARMS, 0, 0],
  });
  const eyes = { dx: 0, dy: 1.2, open: 0.08, size: 1 };
  return assemble(body, wornHat(0, body, [], -1, ASLEEP_CAP_TILT), eyes, 0);
}

/** Eye offsets along a list of hops, starting where the last one lands. */
function hopTrack(t: number, hops: readonly EyeHop[], axis: "dx" | "dy"): number {
  const keys: Key[] = [[0, hops[hops.length - 1]![axis]]];
  for (const hop of hops) {
    keys.push([hop.at, keys[keys.length - 1]![1]], [hop.at + hop.length, hop[axis], easeOut]);
  }
  return track(t, keys);
}

/** Studying the project: glasses on, reading line by line. */
function readingPose(t: number): DoppelPose {
  const dip = bump(t, PAGE_TURN_AT + PAGE_TURN / 2, PAGE_TURN / 2);
  const sy = 1 - 0.015 * dip;
  const body = rested({
    sy,
    sx: 1 + (1 - sy) * 0.5,
    limbs: [READING_ARMS, -READING_ARMS, 0, 0],
  });
  const eyes = {
    dx: hopTrack(t, READING_HOPS, "dx"),
    dy: hopTrack(t, READING_HOPS, "dy"),
    open: clamp(READING_EYES.open * (1 - shut(t, READING_BLINKS)), 0.08, 1),
    size: READING_EYES.size,
  };
  return assemble(body, wornHat(t, body, [], -1), eyes, 0, { kind: "glasses", opacity: 1 });
}

/** One field of a search spot over the loop: held, then moved to the next. */
function searchTrack(t: number, field: keyof SearchSpot, ease: Ease = easeInOut): number {
  const keys: Key[] = [[0, SEARCH_SPOTS[0]![field]]];
  SEARCH_MOVES.forEach((at, i) => {
    const next = SEARCH_SPOTS[(i + 1) % SEARCH_SPOTS.length]!;
    keys.push([at, SEARCH_SPOTS[i]![field]], [at + SEARCH_MOVE, next[field], ease]);
  });
  return track(t, keys);
}

/** Researching: the magnifier held up, leaning in, studying one spot after another. */
function searchingPose(t: number): DoppelPose {
  const lean = searchTrack(t, "lean");
  const body = rested({ lean, limbs: [3, searchTrack(t, "arm"), 0, 0] });
  // The eyes get to the next spot a little before the glass does.
  const eyes = {
    dx: searchTrack(t, "dx", easeOut),
    dy: searchTrack(t, "dy", easeOut),
    open: clamp(1 - shut(t, SEARCH_BLINKS), 0.08, 1),
    size: 1.04,
  };
  return assemble(body, wornHat(t, body, [], -1), eyes, 0, { kind: "magnifier", opacity: 1 });
}

/** Checking the watches: calm, scanning slowly from one side to the other. */
function watchingPose(t: number): DoppelPose {
  const dx = track(t, [
    [WATCH_GLANCE.from, 0],
    [WATCH_GLANCE.to, -WATCH_EYES],
    [WATCH_SCAN.from, -WATCH_EYES],
    [WATCH_SCAN.to, WATCH_EYES],
    [WATCH_BACK.from, WATCH_EYES],
    [WATCH_BACK.to, 0],
  ]);
  const body = rested({ lean: 0.5 * dx });
  const eyes = { dx, dy: -0.4, open: clamp(1 - shut(t, WATCH_BLINKS), 0.08, 1), size: 1 };
  return assemble(body, wornHat(t, body, [], -1), eyes, 0);
}

/** The pose for `mood` at `seconds` into its loop (wraps). */
export function doppelMoodPose(mood: DoppelMood, seconds: number): DoppelPose {
  const t = wrap(seconds, DOPPEL_MOOD_LOOP[mood]);
  switch (mood) {
    case "idle":
      return idlePose(t);
    case "thinking":
      return thinkingPose(t);
    case "attention":
      return attentionPose(t);
    case "asleep":
      return asleepPose();
    case "reading":
      return readingPose(t);
    case "searching":
      return searchingPose(t);
    case "watching":
      return watchingPose(t);
  }
}

/** Where in its loop each mood is most itself, for a figure that cannot move. */
const MOOD_REST_AT: Record<DoppelMood, number> = {
  idle: 0,
  thinking: 3.2,
  attention: 0,
  asleep: 0,
  // Resting on a word in the middle of the first line.
  reading: READING_HOPS[1]!.at - 0.1,
  // Holding the glass on its first spot.
  searching: 0.6,
  // Looking aside at the end of the scan.
  watching: WATCH_SCAN.to + 0.4,
};

/** The one still pose that says `mood` (reduced motion, tiny marks). */
export function doppelMoodRest(mood: DoppelMood): DoppelPose {
  return doppelMoodPose(mood, MOOD_REST_AT[mood]);
}

const blinkWindow = (at: number) => [at - 0.1, at + 0.1] as const;

/** When each mood moves within its loop; outside these it holds still. */
const MOTION: Record<DoppelMood, readonly (readonly [number, number])[] | "always"> = {
  idle: [blinkWindow(IDLE_BLINKS[0]), [4.4, 4.6], [5.7, 5.9], blinkWindow(IDLE_BLINKS[1])],
  thinking: "always",
  attention: [
    blinkWindow(ATTENTION_BLINKS[0]),
    // The bob, with its crouch before and its settle after.
    [ATTENTION_BOB.from - 0.25, ATTENTION_BOB.to + 0.4],
    blinkWindow(ATTENTION_BLINKS[1]),
  ],
  asleep: [],
  // Each hop of the eyes; the page turn carries its blink and dip.
  reading: READING_HOPS.map((hop) => [hop.at, hop.at + hop.length] as const),
  searching: [
    [SEARCH_MOVES[0], SEARCH_MOVES[0] + SEARCH_MOVE],
    blinkWindow(SEARCH_BLINKS[0]),
    [SEARCH_MOVES[1], SEARCH_MOVES[1] + SEARCH_MOVE],
    [SEARCH_MOVES[2], SEARCH_MOVES[2] + SEARCH_MOVE],
    blinkWindow(SEARCH_BLINKS[1]),
  ],
  watching: [
    blinkWindow(WATCH_BLINKS[0]),
    [WATCH_GLANCE.from, WATCH_GLANCE.to],
    [WATCH_SCAN.from, WATCH_SCAN.to],
    [WATCH_BACK.from, WATCH_BACK.to],
    blinkWindow(WATCH_BLINKS[1]),
  ],
};

/** How long the pose for `mood` stays exactly as it is from `seconds` on:
 *  0 while it moves, `Infinity` for a mood that never does. */
export function doppelMoodStill(mood: DoppelMood, seconds: number): number {
  const windows = MOTION[mood];
  if (windows === "always") return 0;
  const first = windows[0];
  if (!first) return Infinity;
  const loop = DOPPEL_MOOD_LOOP[mood];
  const t = wrap(seconds, loop);
  for (const [from, to] of windows) {
    if (t < from) return from - t;
    if (t <= to) return 0;
  }
  return loop - t + first[0];
}

// ── Reactions ────────────────────────────────────────────────────────────

const PERK_HOP: Hop = { from: 0.08, to: 0.3, height: 5 };
const CHEER_HOP: Hop = { from: 0.3, to: 0.8, height: 13 };

/** Startled into attention: a quick hop, eyes flaring wide, arms jolting up.
 *  Ends in the attention pose. */
function perkPose(t: number): DoppelPose {
  const air = arc(t, PERK_HOP);
  const settle = track(t, [
    [0, 0],
    [0.6, 1],
  ]);
  const sy = clamp(lerp(1, PERKED_SY, settle) * hopStretch(t, PERK_HOP), 0.93, 1.05);
  const jolt = track(t, [
    [0, 0],
    [0.15, 22, easeOut],
    [0.6, PERKED_ARMS],
  ]);
  const body = rested({
    y: -air * PERK_HOP.height,
    sy,
    sx: 1 + (1 - sy) * 0.5,
    limbs: [-jolt, jolt, 5 * air, -5 * air],
  });
  const eyes = {
    dx: 0,
    dy: track(t, [
      [0, 0],
      [0.18, -1.6, easeOut],
      [0.6, PERKED_EYES.dy],
    ]),
    open: 1,
    size: track(t, [
      [0, 1],
      [0.18, 1.4, easeOut],
      [0.6, PERKED_EYES.size],
    ]),
  };
  return assemble(body, wornHat(t, body, [PERK_HOP], -1), eyes, 0);
}

/** Pleased: a happy hop with the cap riding along, arms flung up, then a
 *  squint and a little wiggle. Ends at rest. */
function cheerPose(t: number): DoppelPose {
  const air = arc(t, CHEER_HOP);
  const sy = clamp(hopStretch(t, CHEER_HOP), 0.93, 1.05);
  const wiggle = 4 * Math.sin((t - 0.95) * 22) * bump(t, 1.15, 0.22);
  const fling = 22 * air;
  const body = rested({
    y: -air * CHEER_HOP.height,
    lean: wiggle,
    sy,
    sx: 1 + (1 - sy) * 0.5,
    limbs: [-fling, fling, 7 * air, -7 * air],
  });
  const squint = track(t, [
    [0.86, 0],
    [0.98, 0.62, easeOut],
    [1.45, 0.62],
    [1.6, 0],
  ]);
  const eyes = {
    dx: 0,
    dy: -1.2 * air,
    open: clamp(1 - squint, 0.08, 1),
    size: 1 + 0.12 * air,
  };
  return assemble(body, wornHat(t, body, [CHEER_HOP], -1), eyes, 0);
}

/** Sending an agent off: a small wind-up, the upper-left arm pointing out to
 *  the side with a lean behind it, a beat, then back. Ends at rest. */
function sendPose(t: number): DoppelPose {
  const arm = track(t, [
    [0, 0],
    [0.12, 10, easeOut],
    [0.3, -44, easeOut],
    [0.42, -38, easeOut],
    [0.8, -40],
    [1.25, 0],
  ]);
  const lean = track(t, [
    [0, 0],
    [0.12, 2],
    [0.3, -4, easeOut],
    [0.8, -3],
    [1.25, 0],
  ]);
  const sy = track(t, [
    [0, 1],
    [0.12, 0.97],
    [0.3, 1.03, easeOut],
    [0.6, 1],
  ]);
  const body = rested({ lean, sy, sx: 1 + (1 - sy) * 0.5, limbs: [0, arm, 0, 0] });
  const eyes = {
    dx: track(t, [
      [0.1, 0],
      [0.3, -2.6, easeOut],
      [0.85, -2.6],
      [1.25, 0],
    ]),
    dy: 0,
    open: 1,
    size: 1 + 0.1 * bump(t, 0.35, 0.25),
  };
  return assemble(body, wornHat(t, body, [], -1), eyes, 0);
}

/** The pose `seconds` into `reaction`. */
export function doppelReactionPose(reaction: DoppelReaction, seconds: number): DoppelPose {
  const t = clamp(seconds, 0, DOPPEL_REACTION_SECONDS[reaction]);
  switch (reaction) {
    case "perk":
      return perkPose(t);
    case "cheer":
      return cheerPose(t);
    case "send":
      return sendPose(t);
    case "routine":
      return doppelPose(DOPPEL_PING_SECONDS + t);
  }
}

// ── Blending ─────────────────────────────────────────────────────────────

const lerpPoint = (a: DoppelPoint, b: DoppelPoint, u: number): DoppelPoint => ({
  x: lerp(a.x, b.x, u),
  y: lerp(a.y, b.y, u),
});

/** Part way between two props. One prop at a time: a magnifier is put away
 *  before the glasses come out. */
function blendProp(a: DoppelProp, b: DoppelProp, u: number): DoppelProp {
  const lens = {
    x: lerp(a.lens.x, b.lens.x, u),
    y: lerp(a.lens.y, b.lens.y, u),
    rot: lerp(a.lens.rot, b.lens.rot, u),
  };
  if (a.kind === b.kind) return { kind: a.kind, opacity: lerp(a.opacity, b.opacity, u), lens };
  if (a.kind === "none") return { kind: b.kind, opacity: lerp(0, b.opacity, u), lens };
  if (b.kind === "none") return { kind: a.kind, opacity: lerp(a.opacity, 0, u), lens };
  return u < 0.5
    ? { kind: a.kind, opacity: a.opacity * (1 - 2 * u), lens }
    : { kind: b.kind, opacity: b.opacity * (2 * u - 1), lens };
}

/** Part way from `a` (u = 0) to `b` (u = 1): how a figure eases from one mood
 *  or reaction into the next instead of snapping. */
export function doppelBlend(a: DoppelPose, b: DoppelPose, u: number): DoppelPose {
  if (u <= 0) return a;
  if (u >= 1) return b;
  const frame: DoppelFrame = {
    x: lerp(a.frame.x, b.frame.x, u),
    y: lerp(a.frame.y, b.frame.y, u),
    lean: lerp(a.frame.lean, b.frame.lean, u),
    sx: lerp(a.frame.sx, b.frame.sx, u),
    sy: lerp(a.frame.sy, b.frame.sy, u),
  };
  return {
    frame,
    body: bodyTransform(frame),
    center: CENTER,
    limbs: [
      lerpPoint(a.limbs[0], b.limbs[0], u),
      lerpPoint(a.limbs[1], b.limbs[1], u),
      lerpPoint(a.limbs[2], b.limbs[2], u),
      lerpPoint(a.limbs[3], b.limbs[3], u),
    ],
    eyes: {
      dx: lerp(a.eyes.dx, b.eyes.dx, u),
      dy: lerp(a.eyes.dy, b.eyes.dy, u),
      open: lerp(a.eyes.open, b.eyes.open, u),
      size: lerp(a.eyes.size, b.eyes.size, u),
    },
    hat: {
      x: lerp(a.hat.x, b.hat.x, u),
      y: lerp(a.hat.y, b.hat.y, u),
      rot: lerp(a.hat.rot, b.hat.rot, u),
      sx: lerp(a.hat.sx, b.hat.sx, u),
      sy: lerp(a.hat.sy, b.hat.sy, u),
    },
    bodyShadow: {
      x: lerp(a.bodyShadow.x, b.bodyShadow.x, u),
      scale: lerp(a.bodyShadow.scale, b.bodyShadow.scale, u),
      opacity: lerp(a.bodyShadow.opacity, b.bodyShadow.opacity, u),
    },
    hatShadow: {
      x: lerp(a.hatShadow.x, b.hatShadow.x, u),
      scale: lerp(a.hatShadow.scale, b.hatShadow.scale, u),
      opacity: lerp(a.hatShadow.opacity, b.hatShadow.opacity, u),
    },
    prop: blendProp(a.prop, b.prop, u),
  };
}

/** The view box that frames the resting figure tightly, for small marks. */
export const DOPPEL_CROP_VIEWBOX = "5 11 90 90";
