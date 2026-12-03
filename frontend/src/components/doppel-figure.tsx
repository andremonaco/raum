/**
 * doppel, the x²: a chunky x with eyes at its crossing and a small 2 worn as
 * a cap on its upper-right arm tip, where an exponent sits. It is doppel's
 * face and its brand mark; the poses come from `lib/doppelRig.ts`.
 *
 * Without a `mood` it is the still mark (the dock, pane headers). With one it
 * is alive: it holds the mood's pose, blinks and glances, eases from mood to
 * mood, and plays reactions (`doppelReact`, or `greet` once on mount). It only
 * redraws while something moves; between blinks it sleeps on a timer. With
 * `prefers-reduced-motion` it shows each mood as one still pose and skips
 * reactions. `still` forces that for marks too small to see motion on.
 *
 * Props are drawn the way the eyes are, never in colour: reading glasses in
 * the face's sunken tone over the eyes, a magnifier stroked in the figure's
 * own colour (and extruded with it) in the upper-left arm.
 */

import {
  type Accessor,
  type Component,
  For,
  Show,
  createEffect,
  createSignal,
  createUniqueId,
  on,
  onCleanup,
  onMount,
  untrack,
} from "solid-js";

import {
  DOPPEL_BODY_STROKE,
  DOPPEL_CROP_VIEWBOX,
  DOPPEL_GROUND,
  DOPPEL_HAT_PATH,
  DOPPEL_HAT_STROKE,
  DOPPEL_LENS_HANDLE,
  DOPPEL_LENS_HANDLE_STROKE,
  DOPPEL_LENS_RADIUS,
  DOPPEL_LENS_STROKE,
  DOPPEL_REACTION_SECONDS,
  type DoppelMood,
  type DoppelPose,
  type DoppelProp,
  type DoppelPropKind,
  type DoppelReaction,
  doppelBlend,
  doppelMoodPose,
  doppelMoodRest,
  doppelMoodStill,
  doppelPose,
  doppelReactionPose,
} from "../lib/doppelRig";
import { doppelReaction } from "../lib/doppel";

const EYES = [40.6, 51.4] as const;
const EYE_Y = 69;
/** Reading glasses: a round rim around each eye, a bridge and two short
 *  temples, all inside the body's silhouette so the sunken tone shows. */
const GLASSES_RIM = 4.4;
const GLASSES_STROKE = 1.5;
const GLASSES_FRAME = "M45 68Q46 67.1 47 68M36.2 68.4L33.4 67.6M55.8 68.4L58.6 67.6";
/** How far above the eyes the glasses start as they fade in. */
const GLASSES_DROP = 4;
/** How long a change of mood or the start and end of a reaction take to ease in. */
const BLEND_MS = 280;

/** Wall slices from the base up to just under the face, shaded toward the canvas. */
function wallSlices(depth: number) {
  const count = Math.round(depth * 3);
  return Array.from({ length: count }, (_, i) => {
    const t = (count - i) / count;
    return {
      shift: `translate(${(depth * t).toFixed(2)} ${(depth * t).toFixed(2)})`,
      stroke: `color-mix(in oklab, currentColor ${Math.round(50 - 16 * t)}%, var(--app-canvas))`,
    };
  });
}

const hatTransform = (hat: DoppelPose["hat"]) =>
  `translate(${hat.x.toFixed(2)} ${hat.y.toFixed(2)}) rotate(${hat.rot.toFixed(2)}) ` +
  `scale(${hat.sx.toFixed(4)} ${hat.sy.toFixed(4)})`;

const eyeTransform = (eyes: DoppelPose["eyes"], x: number) =>
  `translate(${(x + eyes.dx).toFixed(2)} ${(EYE_Y + eyes.dy).toFixed(2)}) ` +
  `scale(${eyes.size.toFixed(3)} ${(eyes.size * eyes.open).toFixed(3)})`;

/** How much of `kind` shows in a pose: none unless it is the prop it holds. */
const propOpacity = (prop: DoppelProp, kind: DoppelPropKind) =>
  prop.kind === kind ? prop.opacity : 0;

const lensTransform = (lens: DoppelProp["lens"]) =>
  `translate(${lens.x.toFixed(2)} ${lens.y.toFixed(2)}) rotate(${lens.rot.toFixed(2)})`;

/** The glasses come down onto the eyes as they fade in. */
const glassesTransform = (shown: number) =>
  `translate(0 ${(-(1 - shown) * GLASSES_DROP).toFixed(2)})`;

const easeInOut = (u: number) => (u < 0.5 ? 4 * u * u * u : 1 - (-2 * u + 2) ** 3 / 2);

/** `prefers-reduced-motion`, followed as the user changes it. One listener
 *  for every figure, made on first use. */
let reducedMotion: Accessor<boolean> | undefined;
function prefersReducedMotion(): Accessor<boolean> {
  if (reducedMotion) return reducedMotion;
  const query =
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(prefers-reduced-motion: reduce)")
      : null;
  const [reduced, setReduced] = createSignal(query?.matches ?? false);
  query?.addEventListener?.("change", (e) => setReduced(e.matches));
  reducedMotion = reduced;
  return reduced;
}

/** Forget the shared reduced-motion listener (tests stub `matchMedia`). */
export function __resetDoppelFigureForTests(): void {
  reducedMotion = undefined;
}

export interface DoppelFigureProps {
  class?: string;
  /** Extrusion in view-box units; 0 draws the flat mark for small sizes. */
  depth?: number;
  /** Alive in this mood. Without it, the still mark. */
  mood?: DoppelMood;
  /** One still pose per mood, no motion (tiny marks). */
  still?: boolean;
  /** Play the reactions fired with `doppelReact`. */
  reacts?: boolean;
  /** Played once as the figure appears. */
  greet?: DoppelReaction | null;
  /** A stage: a ground with contact shadows, the full view box, and room for
   *  the whole cap trick when it cheers. */
  stage?: boolean;
}

export const DoppelFigure: Component<DoppelFigureProps> = (props) => {
  const id = createUniqueId();
  const depth = () => props.depth ?? 0;
  const reduced = prefersReducedMotion();
  const animated = () => props.mood !== undefined && !props.still && !reduced();
  const restOf = (mood: DoppelMood | undefined) => (mood ? doppelMoodRest(mood) : doppelPose(0));
  // The first frame; later ones are written into the DOM directly.
  const first = untrack(() => (animated() ? doppelMoodPose(props.mood!, 0) : restOf(props.mood)));

  let hat: SVGGElement | undefined;
  let body: SVGGElement | undefined;
  let face: SVGGElement | undefined;
  const limbs: SVGLineElement[] = [];
  const eyes: SVGGElement[] = [];
  let bodyShadow: SVGEllipseElement | undefined;
  let hatShadow: SVGEllipseElement | undefined;
  let glasses: SVGGElement | undefined;
  let magnifier: SVGGElement | undefined;

  const apply = (pose: DoppelPose) => {
    if (!hat || !body || !face) return;
    hat.setAttribute("transform", hatTransform(pose.hat));
    body.setAttribute("transform", pose.body);
    face.setAttribute("transform", pose.body);
    pose.limbs.forEach((tip, i) => {
      limbs[i]?.setAttribute("x2", tip.x.toFixed(2));
      limbs[i]?.setAttribute("y2", tip.y.toFixed(2));
    });
    EYES.forEach((x, i) => eyes[i]?.setAttribute("transform", eyeTransform(pose.eyes, x)));
    if (glasses && magnifier) {
      const shown = propOpacity(pose.prop, "glasses");
      glasses.setAttribute("opacity", shown.toFixed(3));
      glasses.setAttribute("transform", glassesTransform(shown));
      magnifier.setAttribute("opacity", propOpacity(pose.prop, "magnifier").toFixed(3));
      magnifier.setAttribute("transform", lensTransform(pose.prop.lens));
    }
    if (bodyShadow && hatShadow) {
      // Each shadow narrows and fades as its owner leaves the ground.
      bodyShadow.setAttribute("cx", pose.bodyShadow.x.toFixed(2));
      bodyShadow.setAttribute("rx", (25 * pose.bodyShadow.scale).toFixed(2));
      bodyShadow.setAttribute("opacity", (0.34 * pose.bodyShadow.opacity).toFixed(3));
      hatShadow.setAttribute("cx", pose.hatShadow.x.toFixed(2));
      hatShadow.setAttribute("rx", (12 * pose.hatShadow.scale).toFixed(2));
      hatShadow.setAttribute("opacity", (0.3 * pose.hatShadow.opacity).toFixed(3));
    }
  };

  // ── The animation engine: mood loop, reactions over it, blends between. ──
  let current = first;
  // The mood it starts in; changes arrive through the effect below.
  let mood: DoppelMood = untrack(() => props.mood) ?? "idle";
  let moodStart = 0;
  let reaction: { kind: DoppelReaction; start: number } | null = null;
  let blend: { from: DoppelPose; start: number } | null = null;
  let frame = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let svg: SVGSVGElement | undefined;
  // Nothing is drawn while the window is hidden or the figure is off screen
  // (scrolled away, in a collapsed bar): the loop sleeps until it shows.
  let pageShown = typeof document === "undefined" || !document.hidden;
  let inView = true;
  const showing = () => pageShown && inView;

  const stop = () => {
    if (frame) cancelAnimationFrame(frame);
    if (timer) clearTimeout(timer);
    frame = 0;
    timer = undefined;
  };

  const target = (now: number): DoppelPose => {
    if (reaction) {
      const s = (now - reaction.start) / 1000;
      if (s < DOPPEL_REACTION_SECONDS[reaction.kind]) return doppelReactionPose(reaction.kind, s);
      // Done: ease back into the mood from the top of its loop.
      reaction = null;
      blend = { from: current, start: now };
      moodStart = now;
    }
    return doppelMoodPose(mood, (now - moodStart) / 1000);
  };

  const tick = (now: number) => {
    frame = 0;
    let pose = target(now);
    if (blend) {
      const u = (now - blend.start) / BLEND_MS;
      if (u >= 1) blend = null;
      else pose = doppelBlend(blend.from, pose, easeInOut(Math.max(0, u)));
    }
    apply(pose);
    current = pose;
    schedule(now);
  };

  const schedule = (now: number) => {
    if (!showing() || !animated()) return;
    if (reaction || blend) {
      frame = requestAnimationFrame(tick);
      return;
    }
    const still = doppelMoodStill(mood, (now - moodStart) / 1000);
    if (still < 0.05) frame = requestAnimationFrame(tick);
    else if (Number.isFinite(still)) {
      timer = setTimeout(() => {
        timer = undefined;
        frame = requestAnimationFrame(tick);
      }, still * 1000);
    }
  };

  const kick = () => {
    stop();
    if (showing()) frame = requestAnimationFrame(tick);
  };

  const play = (kind: DoppelReaction) => {
    if (!animated()) return;
    const now = performance.now();
    reaction = { kind: kind === "cheer" && props.stage ? "routine" : kind, start: now };
    blend = { from: current, start: now };
    kick();
  };

  /** Hidden or shown again: sleep, or pick the loop up in the current mood. */
  const updateShowing = (update: () => void) => {
    const was = showing();
    update();
    if (was === showing()) return;
    if (!showing()) stop();
    else if (animated()) kick();
  };

  onMount(() => {
    // Marks (no mood, or `still`) never move: nothing to watch for them.
    if (props.mood === undefined || props.still) return;
    const onPage = () => updateShowing(() => (pageShown = !document.hidden));
    document.addEventListener("visibilitychange", onPage);
    onCleanup(() => document.removeEventListener("visibilitychange", onPage));
    if (svg && typeof IntersectionObserver === "function") {
      const io = new IntersectionObserver((entries) =>
        updateShowing(() => (inView = entries[entries.length - 1]?.isIntersecting ?? inView)),
      );
      io.observe(svg);
      onCleanup(() => io.disconnect());
    }
    if (!animated()) return;
    moodStart = performance.now();
    if (props.greet) play(props.greet);
    else schedule(moodStart);
  });
  onCleanup(stop);

  // Reduced motion switched on or off while shown: settle on the mood's one
  // still pose, or come alive in it.
  createEffect(
    on(
      animated,
      (alive) => {
        if (!alive) {
          stop();
          reaction = null;
          blend = null;
          if (props.mood) apply(restOf(props.mood));
          current = props.mood ? restOf(props.mood) : current;
          return;
        }
        mood = props.mood ?? mood;
        moodStart = performance.now();
        blend = { from: current, start: moodStart };
        kick();
      },
      { defer: true },
    ),
  );

  createEffect(
    on(
      () => props.mood,
      (next) => {
        if (!next) return;
        if (!animated()) {
          apply(restOf(next));
          return;
        }
        if (next === mood) return;
        mood = next;
        const now = performance.now();
        // A reaction in flight plays out; the new mood takes over after it.
        if (!reaction) {
          moodStart = now;
          blend = { from: current, start: now };
        }
        kick();
      },
      { defer: true },
    ),
  );

  createEffect(
    on(
      doppelReaction,
      (r) => {
        if (r && props.reacts) play(r.kind);
      },
      { defer: true },
    ),
  );

  return (
    <svg
      ref={(el) => (svg = el)}
      aria-hidden="true"
      viewBox={props.stage ? "0 0 112 112" : DOPPEL_CROP_VIEWBOX}
      fill="none"
      stroke-linecap="round"
      stroke-linejoin="round"
      // Hops and the cap trick travel past the view box.
      overflow="visible"
      class={props.class}
      data-testid="doppel-figure"
      data-mood={props.mood ?? "mark"}
    >
      <defs>
        {/* The posed figure, colourless: every <use> below paints it once. */}
        <g id={`${id}-figure`}>
          {/* The cap first, so the arm tip it sits on overlaps its foot. */}
          <g
            ref={(el) => (hat = el)}
            transform={hatTransform(first.hat)}
            stroke-width={DOPPEL_HAT_STROKE}
          >
            <path d={DOPPEL_HAT_PATH} />
          </g>
          {/* The magnifier, before the body for the same reason: the arm tip
              covers the end of its handle. */}
          <g
            ref={(el) => (magnifier = el)}
            transform={lensTransform(first.prop.lens)}
            opacity={propOpacity(first.prop, "magnifier")}
          >
            <circle r={DOPPEL_LENS_RADIUS} stroke-width={DOPPEL_LENS_STROKE} />
            <line
              x1={DOPPEL_LENS_HANDLE[0]}
              y1={0}
              x2={DOPPEL_LENS_HANDLE[1]}
              y2={0}
              stroke-width={DOPPEL_LENS_HANDLE_STROKE}
            />
          </g>
          <g ref={(el) => (body = el)} transform={first.body} stroke-width={DOPPEL_BODY_STROKE}>
            <For each={first.limbs}>
              {(tip, i) => (
                <line
                  ref={(el) => (limbs[i()] = el)}
                  x1={first.center.x}
                  y1={first.center.y}
                  x2={tip.x}
                  y2={tip.y}
                />
              )}
            </For>
          </g>
        </g>
        <filter id={`${id}-soft`} x="-50%" y="-200%" width="200%" height="500%">
          <feGaussianBlur stdDeviation="1.6" />
        </filter>
      </defs>
      <Show when={props.stage}>
        <g fill="black" filter={`url(#${id}-soft)`}>
          <ellipse
            ref={(el) => (bodyShadow = el)}
            cx={first.bodyShadow.x}
            cy={DOPPEL_GROUND + depth() * 0.7}
            rx={25 * first.bodyShadow.scale}
            ry={3.4}
            opacity={0.34 * first.bodyShadow.opacity}
          />
          <ellipse
            ref={(el) => (hatShadow = el)}
            cx={first.hatShadow.x}
            cy={DOPPEL_GROUND + depth() * 0.7}
            rx={12}
            ry={2.2}
            opacity={0}
          />
        </g>
      </Show>
      <For each={wallSlices(depth())}>
        {(slice) => (
          <use href={`#${id}-figure`} transform={slice.shift} style={{ stroke: slice.stroke }} />
        )}
      </For>
      <use href={`#${id}-figure`} stroke="currentColor" />
      <g ref={(el) => (face = el)} transform={first.body}>
        <For each={EYES}>
          {(x, i) => (
            <g ref={(el) => (eyes[i()] = el)} transform={eyeTransform(first.eyes, x)}>
              <ellipse rx="2.6" ry="4" fill="var(--surface-sunken)" />
              <Show when={depth() > 0}>
                <circle cx="-0.8" cy="-1.7" r="0.85" fill="currentColor" opacity=".9" />
              </Show>
            </g>
          )}
        </For>
        <g
          ref={(el) => (glasses = el)}
          opacity={propOpacity(first.prop, "glasses")}
          transform={glassesTransform(propOpacity(first.prop, "glasses"))}
          stroke="var(--surface-sunken)"
          stroke-width={GLASSES_STROKE}
        >
          <For each={EYES}>
            {(x) => (
              <circle
                cx={x}
                cy={EYE_Y}
                r={GLASSES_RIM}
                fill="var(--surface-sunken)"
                fill-opacity=".28"
              />
            )}
          </For>
          <path d={GLASSES_FRAME} />
        </g>
      </g>
    </svg>
  );
};

export default DoppelFigure;
