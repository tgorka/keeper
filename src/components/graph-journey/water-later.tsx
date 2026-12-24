/**
 * The moving water comes once the map has drawn, in a chunk of its own (`check:journey-chunks`
 * names it in `AFTER_MAP`), as Spike does: it is decoration, and the map does not wait for it.
 */
import { type ComponentProps, useEffect, useSyncExternalStore } from "react";
import { logFailure } from "@/lib/failure";
import { pressedPart } from "./pressed";
import type { RiverRipples, WaterLayer } from "./water";

export const MOVING_WATER = pressedPart("the water", () => import("./water"));

const logWater = logFailure("journey.water");

function useWater() {
  const water = useSyncExternalStore(MOVING_WATER.subscribe, MOVING_WATER.get);
  useEffect(() => {
    if (MOVING_WATER.get() !== null) return;
    // After the frame the map is in.
    let timer: ReturnType<typeof setTimeout> | undefined;
    const frame = requestAnimationFrame(() => {
      timer = setTimeout(() => void MOVING_WATER.load().catch(logWater));
    });
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
    };
  }, []);
  return water;
}

export function LaterWaterLayer(props: ComponentProps<typeof WaterLayer>) {
  const water = useWater();
  return water === null ? null : <water.WaterLayer {...props} />;
}

export function LaterRiverRipples(props: ComponentProps<typeof RiverRipples>) {
  const water = useWater();
  return water === null ? null : <water.RiverRipples {...props} />;
}
