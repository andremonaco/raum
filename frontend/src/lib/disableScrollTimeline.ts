/**
 * Side-effect module: hide the `ScrollTimeline` constructor from
 * OverlayScrollbars. Must be imported BEFORE `overlayscrollbars*`, which
 * feature-detects `window.ScrollTimeline` once at module evaluation.
 *
 * With the API present, OverlayScrollbars positions each thumb through a
 * scroll-driven WAAPI animation whose end keyframe is
 * `translateY(calc(-100% + 100cqh))`, created once and never refreshed. WebKit
 * (WKWebView / WebKitGTK) resolves that keyframe when the animation is created,
 * so once the track or the thumb changes size afterwards (worktree rows
 * loading in below the open tab, the change list growing) the thumb's travel
 * is stale and it stops short of the bottom of the rail.
 *
 * Without the API it falls back to writing `--os-scroll-percent` on scroll and
 * positioning the thumb with pure percentages, which always track the live
 * layout. Nothing else in raum uses the JS `ScrollTimeline` API; CSS
 * `animation-timeline` is unaffected.
 */
if (typeof window !== "undefined") {
  Reflect.deleteProperty(window, "ScrollTimeline");
}

export {};
