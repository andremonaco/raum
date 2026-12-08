import { splitProps, type ComponentProps } from "solid-js";

/**
 * The raum mark gone dusty: the logo's corner and its three rays, with web
 * threads strung between them. Sits flush in the top-left corner of whatever
 * it decorates (no tilt, no closed square) so the two edges read as the
 * corner of the room the web grew in.
 */

const ORIGIN = [2, 2] as const;
// The logo's spokes, clockwise from the top edge: the edge itself, the three
// rays (same targets as `RaumLogo`), then the left edge.
const SPOKES: ReadonlyArray<readonly [number, number]> = [
  [98, 2],
  [98, 50],
  [98, 98],
  [50, 98],
  [2, 98],
];
const RINGS = [0.3, 0.52, 0.74];
/** How far each thread's midpoint sags back toward the corner. */
const SAG = 0.86;

const round = (n: number): number => Math.round(n * 100) / 100;
const along = (end: readonly [number, number], t: number): [number, number] => [
  ORIGIN[0] + (end[0] - ORIGIN[0]) * t,
  ORIGIN[1] + (end[1] - ORIGIN[1]) * t,
];

const THREADS: string = RINGS.map((t) => {
  const points = SPOKES.map((end) => along(end, t));
  let d = `M${round(points[0][0])} ${round(points[0][1])}`;
  for (let i = 1; i < points.length; i += 1) {
    const [px, py] = points[i - 1];
    const [x, y] = points[i];
    const cx = ORIGIN[0] + ((px + x) / 2 - ORIGIN[0]) * SAG;
    const cy = ORIGIN[1] + ((py + y) / 2 - ORIGIN[1]) * SAG;
    d += ` Q${round(cx)} ${round(cy)} ${round(x)} ${round(y)}`;
  }
  return d;
}).join(" ");

const RAYS: string = SPOKES.map(([x, y]) => `M${ORIGIN[0]} ${ORIGIN[1]} L${x} ${y}`).join(" ");

export const RaumCobweb = (props: ComponentProps<"svg">) => {
  const [local, rest] = splitProps(props, ["class"]);
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 100 100"
      fill="none"
      stroke="currentColor"
      stroke-linecap="round"
      stroke-linejoin="round"
      class={local.class}
      aria-hidden="true"
      {...rest}
    >
      <path d={RAYS} stroke-width="2.5" />
      <path d={THREADS} stroke-width="1.25" />
    </svg>
  );
};
