import { Description, Title } from "@kobalte/core/popover";
import { For, Show, createSignal, createUniqueId, onCleanup, onMount } from "solid-js";
import {
  DOPPEL_BODY_STROKE,
  DOPPEL_GROUND,
  DOPPEL_HAT_PATH,
  DOPPEL_HAT_STROKE,
  DOPPEL_PING_SECONDS,
  doppelPose,
  type DoppelPose,
} from "../lib/doppelRig";
import { activeCount, waitingCount } from "../stores/terminalStore";
import { Button } from "./ui/button";
import { Popover, PopoverContent, PopoverPortal, PopoverTrigger } from "./ui/popover";
import "./doppel.css";

const EYES = [40.6, 51.4] as const;
const EYE_Y = 69;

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

/**
 * Doppel, the x²: a chunky x with eyes at its crossing and a small 2 worn as a
 * cap on its upper-right arm tip, where an exponent sits. The pose comes from
 * `doppelPose`; see `lib/doppelRig.ts` for the routine.
 *
 * `depth` is the extrusion in view-box units (0 draws the flat mark for small
 * sizes). `startAt` set makes it live: the routine plays from that second, on
 * a ground with contact shadows.
 */
function DoppelMark(props: { class: string; depth?: number; startAt?: number }) {
  const id = createUniqueId();
  const depth = () => props.depth ?? 0;
  const still = doppelPose(0);

  let hat: SVGGElement | undefined;
  let body: SVGGElement | undefined;
  let face: SVGGElement | undefined;
  const limbs: SVGLineElement[] = [];
  const eyes: SVGGElement[] = [];
  let bodyShadow: SVGEllipseElement | undefined;
  let hatShadow: SVGEllipseElement | undefined;

  const apply = (pose: DoppelPose) => {
    if (!hat || !body || !face) return;
    hat.setAttribute("transform", hatTransform(pose.hat));
    body.setAttribute("transform", pose.body);
    face.setAttribute("transform", pose.body);
    pose.limbs.forEach((tip, i) => {
      limbs[i].setAttribute("x2", tip.x.toFixed(2));
      limbs[i].setAttribute("y2", tip.y.toFixed(2));
    });
    EYES.forEach((x, i) => eyes[i].setAttribute("transform", eyeTransform(pose.eyes, x)));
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

  onMount(() => {
    const startAt = props.startAt;
    if (startAt === undefined) return;
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const origin = performance.now() - startAt * 1000;
    let frame = requestAnimationFrame(function tick(now) {
      apply(doppelPose((now - origin) / 1000));
      frame = requestAnimationFrame(tick);
    });
    onCleanup(() => cancelAnimationFrame(frame));
  });

  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 112 112"
      fill="none"
      stroke-linecap="round"
      stroke-linejoin="round"
      // The routine travels past the view box.
      overflow="visible"
      class={props.class}
    >
      <defs>
        {/* The posed figure, colourless: every <use> below paints it once. */}
        <g id={`${id}-figure`}>
          {/* The cap first, so the arm tip it sits on overlaps its foot. */}
          <g
            ref={(el) => (hat = el)}
            transform={hatTransform(still.hat)}
            stroke-width={DOPPEL_HAT_STROKE}
          >
            <path d={DOPPEL_HAT_PATH} />
          </g>
          <g ref={(el) => (body = el)} transform={still.body} stroke-width={DOPPEL_BODY_STROKE}>
            <For each={still.limbs}>
              {(tip, i) => (
                <line
                  ref={(el) => (limbs[i()] = el)}
                  x1={still.center.x}
                  y1={still.center.y}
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
      <Show when={props.startAt !== undefined}>
        <g fill="black" filter={`url(#${id}-soft)`}>
          <ellipse
            ref={(el) => (bodyShadow = el)}
            cx={still.bodyShadow.x}
            cy={DOPPEL_GROUND + depth() * 0.7}
            rx={25}
            ry={3.4}
            opacity={0.34}
          />
          <ellipse
            ref={(el) => (hatShadow = el)}
            cx={still.hatShadow.x}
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
      <g ref={(el) => (face = el)} transform={still.body}>
        <For each={EYES}>
          {(x, i) => (
            <g ref={(el) => (eyes[i()] = el)} transform={eyeTransform(still.eyes, x)}>
              <ellipse rx="2.6" ry="4" fill="var(--surface-sunken)" />
              <Show when={depth() > 0}>
                <circle cx="-0.8" cy="-1.7" r="0.85" fill="currentColor" opacity=".9" />
              </Show>
            </g>
          )}
        </For>
      </g>
    </svg>
  );
}

/** An app handle listed in Doppel's card. */
export interface DoppelAction {
  label: string;
  onSelect: () => void;
}

function DoppelCard(props: { actions: DoppelAction[]; onAction: (action: DoppelAction) => void }) {
  const [pings, setPings] = createSignal(0);
  const mood = () => (waitingCount() > 0 ? "waiting" : activeCount() > 0 ? "working" : "quiet");
  const status = () => {
    const waiting = waitingCount();
    const active = activeCount();
    if (waiting > 0) return waiting === 1 ? "1 agent needs input" : `${waiting} agents need input`;
    if (active > 0) return active === 1 ? "1 agent working" : `${active} agents working`;
    return "All quiet in raum";
  };

  return (
    <PopoverContent class="doppel-card w-64 max-w-[calc(100vw-16px)] p-0" data-mood={mood()}>
      <div
        class="grid h-28 place-items-center border-b border-border-subtle bg-canvas text-foreground"
        aria-hidden="true"
      >
        {/* Remount the mark so a ping drops into the routine at the jump. */}
        <For each={[pings()]}>
          {(ping) => (
            <DoppelMark class="w-[6.5rem]" depth={4} startAt={ping > 0 ? DOPPEL_PING_SECONDS : 0} />
          )}
        </For>
      </div>

      <div class="flex items-center justify-between gap-2 p-3">
        <div>
          <Title class="text-sm font-semibold text-foreground">Doppel</Title>
          <Description
            class="mt-0.5 flex items-center gap-1.5 text-xs text-muted-foreground"
            aria-live="polite"
          >
            <span class="doppel-status size-1.5 shrink-0 rounded-full" aria-hidden="true" />
            {status()}
          </Description>
        </div>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          class="text-muted-foreground"
          onClick={() => setPings((n) => n + 1)}
        >
          Ping
        </Button>
      </div>
      <Show when={props.actions.length > 0}>
        <div class="flex flex-col border-t border-border-subtle p-1">
          <For each={props.actions}>
            {(action) => (
              <button
                type="button"
                class="focus-ring rounded-md px-2 py-1.5 text-left text-xs text-foreground-subtle hover:bg-hover hover:text-foreground"
                onClick={() => props.onAction(action)}
              >
                {action.label}
              </button>
            )}
          </For>
        </div>
      </Show>
      <span class="sr-only" role="status">
        {pings() > 0 ? "Doppel responded." : ""}
      </span>
    </PopoverContent>
  );
}

export function Doppel(props: { actions?: DoppelAction[] }) {
  const [open, setOpen] = createSignal(false);
  return (
    <Popover placement="bottom-end" gutter={8} open={open()} onOpenChange={setOpen}>
      <PopoverTrigger
        type="button"
        aria-label="Doppel"
        title="Doppel"
        class="focus-ring grid size-7 shrink-0 place-items-center rounded-md text-foreground-subtle hover:bg-hover hover:text-foreground data-[expanded]:bg-selected data-[expanded]:text-foreground"
      >
        <DoppelMark class="pointer-events-none w-5" />
      </PopoverTrigger>
      <PopoverPortal>
        <DoppelCard
          actions={props.actions ?? []}
          onAction={(action) => {
            setOpen(false);
            action.onSelect();
          }}
        />
      </PopoverPortal>
    </Popover>
  );
}
