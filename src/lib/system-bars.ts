/**
 * Android draws its clock and its gesture's line over keeper, dark ones or light ones, and does not look what is under them. It
 * takes the device's day at keeper's start and stays with that, while keeper's day, a page's paper and a dark menu change. So the
 * page looks for itself, and says it whenever something else may stand there.
 */
import { logFailure } from "@/lib/failure";
import { systemBars } from "@/lib/ipc/client";
import { keeperbookStore } from "@/lib/stores/keeperbook";
import { leadingDrawerStore } from "@/lib/stores/leading-drawer";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { wizardStore } from "@/lib/stores/wizard";

/** A layer slides or fades for at most this long before it stands. */
const SLIDES_MS = 400;
const logBars = logFailure("system.bars");

const edge = (side: "top" | "bottom"): number =>
  Number.parseFloat(
    getComputedStyle(document.documentElement).getPropertyValue(`--safe-${side}`),
  ) || 0;

/** The colours over each other at a point, the uppermost first. Under an open menu nothing else is met: keeper's ground is there. */
const coloursAt = (x: number, y: number): string[] =>
  [...document.elementsFromPoint(x, y), document.body].map(
    (one) => getComputedStyle(one).backgroundColor,
  );

let paper: CanvasRenderingContext2D | null | undefined;

/** Whether what they make together is dark; `null` where nothing can be painted. The canvas reads every way to write a colour. */
function isDark(colours: readonly string[]): boolean | null {
  paper ??= Object.assign(document.createElement("canvas"), { width: 1, height: 1 }).getContext(
    "2d",
    { willReadFrequently: true },
  );
  if (!paper) return null;
  paper.fillStyle = "white";
  paper.fillRect(0, 0, 1, 1);
  for (const colour of [...colours].reverse()) {
    paper.fillStyle = colour;
    paper.fillRect(0, 0, 1, 1);
  }
  const [red = 0, green = 0, blue = 0] = paper.getImageData(0, 0, 1, 1).data;
  return 0.299 * red + 0.587 * green + 0.114 * blue < 128;
}

/** What lies under the clock, at the left, and under the line at the foot. */
function look(): { readonly top: boolean; readonly bottom: boolean } | null {
  const top = isDark(coloursAt(innerWidth * 0.05, edge("top") / 2));
  const bottom = isDark(coloursAt(innerWidth / 2, innerHeight - 1 - edge("bottom") / 2));
  return top === null || bottom === null ? null : { top, bottom };
}

/** Tells the bars from now on what they stand on, until the returned function is called. */
export function followSystemBars(): () => void {
  let told = "";
  let frame = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const say = () => {
    const now = look();
    if (now === null || JSON.stringify(now) === told) return;
    told = JSON.stringify(now);
    void systemBars(now.top, now.bottom).catch(logBars);
  };
  /** Once what changed is drawn, and again when it has come to rest. */
  const soon = () => {
    cancelAnimationFrame(frame);
    clearTimeout(timer);
    frame = requestAnimationFrame(() => {
      frame = requestAnimationFrame(say);
    });
    timer = setTimeout(say, SLIDES_MS);
  };
  const back = () => {
    if (document.visibilityState !== "visible") return;
    // Android may have made the window again meanwhile.
    told = "";
    soon();
  };
  const theme = new MutationObserver(soon);
  theme.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] });
  const leave = new AbortController();
  const options = { capture: true, passive: true, signal: leave.signal };
  // A sheet, a menu or a dialog takes the focus when it comes and gives it back when it goes.
  window.addEventListener("focusin", soon, options);
  window.addEventListener("resize", soon, options);
  document.addEventListener("visibilitychange", back, options);
  const stops = [
    primaryViewStore.subscribe(soon),
    keeperbookStore.subscribe(soon),
    leadingDrawerStore.subscribe(soon),
    wizardStore.subscribe(soon),
  ];
  soon();
  return () => {
    leave.abort();
    theme.disconnect();
    for (const stop of stops) stop();
    cancelAnimationFrame(frame);
    clearTimeout(timer);
  };
}
