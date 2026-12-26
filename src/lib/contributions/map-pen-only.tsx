/**
 * "Pen only" on a tablet's river map (docs/river.md): the switch, which always answers a finger, and the guard it turns on
 * (`map-touch-guard.ts`). It is the page's own setting, per account on this device.
 */
import { Check } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Icon } from "@/components/keeperbook/page/icons";
import { isPenOnly, setPenOnly, usePenOnly } from "@/lib/pen-only";
import { useAccountStore } from "@/lib/stores/account";
import { cn } from "@/lib/utils";
import { guardMap } from "./map-touch-guard";

export const PEN_ONLY_HINT = "Use the pen on the map, or turn off Pen only.";
const HINT_MS = 2_000;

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

/** `mark` belongs somewhere on the map; the switch may stand in the bar over it. */
export function useMapPenOnly(place: "corner" | "bar") {
  const account = useAccountStore((state) => state.vm.id) ?? undefined;
  const { setMark, on, hint } = useMapGuard(account);
  /** What a press here made of it; nothing is said of how it was found. */
  const [told, setTold] = useState("");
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
          place === "bar" &&
            "flex h-11 items-center gap-2 rounded-sm px-3 text-foreground text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring",
          place === "bar" && on && "bg-secondary",
          on &&
            "before:absolute before:inset-y-2.5 before:left-0 before:w-[3px] before:rounded-full before:bg-current before:content-['']",
        )}
      >
        <Icon name="penOnly" className="size-5" />
        <span className="journey-corner-word max-[30rem]:sr-only">Pen only</span>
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
  return { mark: <span ref={setMark} hidden />, control };
}
