/**
 * "Pen only" on a tablet's river map (docs/river.md): the switch, which always answers a finger, and the guard it turns on
 * (`map-touch-guard.ts`). It is the page's own setting, per account on this device. Beside it is the way to the pen's other
 * settings, which are the page's own as well (`map-pen-settings.tsx`).
 */
import { Check, SlidersHorizontal } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Icon } from "@/components/keeperbook/page/icons";
import { logFailure } from "@/lib/failure";
import { isPenOnly, setPenOnly, usePenOnly } from "@/lib/pen-only";
import { useAccountStore } from "@/lib/stores/account";
import { usePlatformStore } from "@/lib/stores/platform";
import { cn } from "@/lib/utils";
import type { MapPenSettings } from "./map-pen-settings";
import { guardMap } from "./map-touch-guard";

export const PEN_ONLY_HINT = "Use the pen on the map, or turn off Pen only.";
const HINT_MS = 2_000;

const NOT_OPENED = "keeper could not open the pen settings. Try again.";
const logPanel = logFailure("journey.penSettings");
const IN_BAR =
  "flex h-11 min-w-11 items-center justify-center gap-2 rounded-sm px-3 text-foreground text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring";

/** Guards the map `mark` stands on; whether the hint is to be shown. */
function useMapGuard(account: string | undefined) {
  const [mark, setMark] = useState<HTMLElement | null>(null);
  const on = usePenOnly(account);
  const [hint, setHint] = useState(false);
  /** Said once for each time it is switched on. */
  const said = useRef(false);
  useEffect(() => {
    if (!on) {
      said.current = false;
      setHint(false);
    }
  }, [on]);
  useEffect(() => {
    const map = mark?.closest(".journey-view");
    if (map == null) return;
    return guardMap(
      map,
      () => isPenOnly(account),
      () => {
        // Under an unfolded search the corner is out of sight: it is said the next time.
        const hidden =
          mark?.closest(".journey-corner") != null &&
          map.querySelector('.journey-topline[data-search="open"]') !== null;
        if (said.current || hidden) return;
        said.current = true;
        setHint(true);
      },
    );
  }, [mark, account]);
  useEffect(() => {
    if (!hint) return;
    const timer = setTimeout(() => setHint(false), HINT_MS);
    return () => clearTimeout(timer);
  }, [hint]);
  return { setMark, on, hint };
}

/**
 * The button of the pen's settings, and the panel, which its first press loads. Not by the map's own `pressed.ts`: with that
 * here the build puts more into what the river opens with (`check:journey-chunks`).
 */
function usePenSettings(
  place: "corner" | "bar",
  account: string | undefined,
  onRefuse: (sentence: string) => void,
) {
  const tablet = usePlatformStore((state) => state.tablet);
  const button = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const close = () => setOpen(false);
  const was = useRef(open);
  // At once: the map takes a focus that is nowhere home to its stone.
  useLayoutEffect(() => {
    if (was.current && !open) button.current?.focus({ preventScroll: true });
    was.current = open;
  }, [open]);
  const [Panel, setPanel] = useState<typeof MapPenSettings | null>(null);
  const refuse = useRef(onRefuse);
  refuse.current = onRefuse;
  const waits = open && Panel === null;
  useEffect(() => {
    if (!waits) return;
    let awaited = true;
    import("./map-pen-settings").then(
      (module) => {
        if (awaited) setPanel(() => module.MapPenSettings);
      },
      (error: unknown) => {
        logPanel(error);
        if (!awaited) return;
        setOpen(false);
        refuse.current(NOT_OPENED);
      },
    );
    return () => {
      awaited = false;
    };
  }, [waits]);
  if (!tablet) return { button: null, panel: null };
  return {
    button: (
      <button
        ref={button}
        type="button"
        aria-haspopup="dialog"
        aria-expanded={open}
        title="Pen settings"
        onClick={() => setOpen(!open)}
        className={place === "bar" ? IN_BAR : undefined}
      >
        <SlidersHorizontal className="size-5" strokeWidth={1.65} aria-hidden />
        <span className={place === "bar" ? "sr-only" : "journey-corner-name"}>Pen settings</span>
      </button>
    ),
    panel: open && Panel !== null && (
      <Panel account={account} anchor={button} fromStart={place === "corner"} onClose={close} />
    ),
  };
}

/** `mark` belongs somewhere on the map; the switch and the settings may stand in the bar over it. */
export function useMapPenOnly(place: "corner" | "bar", onRefuse: (sentence: string) => void) {
  const account = useAccountStore((state) => state.vm.id) ?? undefined;
  const { setMark, on, hint } = useMapGuard(account);
  /** What a press here made of it; nothing is said of how it was found. */
  const [told, setTold] = useState("");
  const settings = usePenSettings(place, account, onRefuse);
  const control = (
    <div className="relative flex">
      <button
        type="button"
        aria-pressed={on}
        title="Fingers do nothing on the map. Use the pen."
        onClick={() => {
          setPenOnly(!on, account);
          setTold(on ? "Pen only off" : "Pen only on");
        }}
        className={cn(
          "relative overflow-hidden",
          place === "bar" && IN_BAR,
          place === "bar" && on && "bg-secondary",
          on &&
            "before:absolute before:inset-y-2.5 before:left-0 before:w-[3px] before:rounded-full before:bg-current before:content-['']",
        )}
      >
        <Icon name="penOnly" className="size-5" />
        <span className="journey-corner-name max-[30rem]:sr-only">Pen only</span>
        {on && <Check className="size-4" aria-hidden />}
      </button>
      <span role="status" className="sr-only">
        {told}
      </span>
      {hint && (
        <p
          role="status"
          className={cn(
            "pointer-events-none absolute top-full z-30 mt-2 w-max max-w-[80vw] rounded-md px-3 py-2 text-sm shadow-md",
            place === "bar"
              ? "right-0 border bg-popover text-popover-foreground"
              : "left-0 bg-(--river-pill) text-(--journey-ink)",
          )}
        >
          {PEN_ONLY_HINT}
        </p>
      )}
    </div>
  );
  return {
    mark: (
      <>
        <span ref={setMark} hidden />
        {settings.panel}
      </>
    ),
    control: (
      <>
        {settings.button && <div className="flex">{settings.button}</div>}
        {control}
      </>
    ),
  };
}
