import { cursorPosition, getCurrentWindow, primaryMonitor } from "@tauri-apps/api/window";
import type { Direction, Rect } from "./layoutTree";
import { terminalMetrics } from "./terminalFont";
import { LAYOUT_UNIT } from "../stores/runtimeLayoutStore";

export type PointerPoint = { x: number; y: number };

/** Read at shortcut time. Native terminal views receive their own mouse events. */
export async function windowPointer(): Promise<PointerPoint | undefined> {
  try {
    const win = getCurrentWindow();
    const [cursor, monitor, origin, scale] = await Promise.all([
      cursorPosition(),
      primaryMonitor(),
      win.innerPosition(),
      win.scaleFactor(),
    ]);
    if (!monitor) return undefined;
    // On macOS Tao reports global cursor pixels at the primary display's scale,
    // and window origin pixels at the window's scale. Subtract in logical points.
    return {
      x: cursor.x / monitor.scaleFactor - origin.x / scale,
      y: cursor.y / monitor.scaleFactor - origin.y / scale,
    };
  } catch {
    return undefined;
  }
}

interface PlacementInput {
  rects: Iterable<Rect>;
  bounds: Pick<DOMRect, "width" | "height" | "top" | "left">;
  focused: string | null;
  maximized: string | null;
  pointer?: PointerPoint;
  fontSize: number;
  gap: number;
  headerHeight: number;
  bodyInset: number;
}

/** Score both halves of a local split against a conventional 80 × 24 terminal.
 * Once a split fits, location wins. In a crowded grid, maximize the limiting
 * dimension so repeated spawns don't keep subdividing the same small pane. */
export function choosePanePlacement(input: PlacementInput) {
  const { bounds, pointer, gap, headerHeight, bodyInset } = input;
  if (bounds.width <= 0 || bounds.height <= 0) return undefined;
  const { cellWidth, cellHeight } = terminalMetrics(input.fontSize);
  const unitX = bounds.width / LAYOUT_UNIT;
  const unitY = bounds.height / LAYOUT_UNIT;
  const pointerX = pointer ? (pointer.x - bounds.left) / unitX : NaN;
  const pointerY = pointer ? (pointer.y - bounds.top) / unitY : NaN;
  const fit = (width: number, height: number) =>
    Math.min(
      (width - gap - 2 * bodyInset) / (80 * cellWidth),
      (height - gap - headerHeight - bodyInset) / (24 * cellHeight),
    );

  let best: { target: string; direction: Direction } | undefined;
  let bestFit = -Infinity;
  let bestPreference = -1;
  for (const rect of input.rects) {
    const width = rect.w * unitX;
    const height = rect.h * unitY;
    const sideBySide = fit(width / 2, height);
    const stacked = fit(width, height / 2);
    const score = Math.max(sideBySide, stacked);

    // Hit-test what is on screen, but score the size after maximize is cleared.
    const expanded = input.maximized === rect.id;
    const x = expanded ? pointerX / LAYOUT_UNIT : (pointerX - rect.x) / rect.w;
    const y = expanded ? pointerY / LAYOUT_UNIT : (pointerY - rect.y) / rect.h;
    const hovered = (!input.maximized || expanded) && x >= 0 && x < 1 && y >= 0 && y < 1;
    const preference = hovered ? 2 : Number(rect.id === (input.maximized ?? input.focused));

    const fitDifference = Math.min(1, score) - Math.min(1, bestFit);
    if ((fitDifference || preference - bestPreference || score - bestFit) <= 0) continue;
    const direction =
      sideBySide >= stacked
        ? hovered && x < 0.5
          ? "left"
          : "right"
        : hovered && y < 0.5
          ? "top"
          : "bottom";
    best = { target: rect.id, direction };
    bestFit = score;
    bestPreference = preference;
  }
  return best;
}
