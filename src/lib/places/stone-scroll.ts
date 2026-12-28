/** How far the rows and the stone of `place` are scrolled now: what coming back to its list restores. */
export function stoneScroll(place: string): { top: number; bodyTop: number } {
  const stone =
    typeof document === "undefined"
      ? null
      : document.querySelector<HTMLElement>(`[data-place-stone="${place}"]`);
  const of = (part: string) => Math.round(stone?.querySelector<HTMLElement>(part)?.scrollTop ?? 0);
  return { top: of(".journey-face-scroller"), bodyTop: of(".place-stone-body") };
}
