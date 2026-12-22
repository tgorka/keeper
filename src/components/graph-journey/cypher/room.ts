/**
 * The box the panel's lists stay in: what holds the panel, inside the window. The panel's root may
 * have no box (the bar lays its parts out itself), so it is the nearest element that has one.
 */
export function roomOf(floats: HTMLElement): {
  left: number;
  top: number;
  right: number;
  bottom: number;
} {
  let holder = floats.parentElement;
  let box = holder?.getBoundingClientRect();
  while (holder !== null && box?.width === 0) {
    holder = holder.parentElement;
    box = holder?.getBoundingClientRect();
  }
  const { innerWidth, innerHeight } = window;
  const room = {
    left: Math.max(0, box?.left ?? 0),
    top: Math.max(0, box?.top ?? 0),
    right: Math.min(innerWidth, box?.right ?? innerWidth),
    bottom: Math.min(innerHeight, box?.bottom ?? innerHeight),
  };
  floats.style.setProperty("--room", `${room.right - room.left}px`);
  return room;
}
