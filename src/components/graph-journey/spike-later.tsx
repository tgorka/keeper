/**
 * Spike comes once the map has drawn, in a chunk of his own (`check:journey-chunks` names him in
 * `AFTER_MAP`): the map does not wait for him. His bough is a part of the scene and is there with it. He
 * was never on it before his pictures were, so nobody sees that he comes later; and where he does not
 * come at all, the map lacks nothing a person needs.
 */
import { useEffect, useSyncExternalStore } from "react";
import { logFailure } from "@/lib/failure";
import { artSources } from "./art";
import { pressedPart } from "./pressed";
import type { SpikeProps } from "./spike.tsx";
import { SCENE_Y_OFFSET, spikeEnvironment } from "./spike-bough";

export const SPIKE = pressedPart("Spike", () =>
  import("./spike.tsx").then((module) => module.Spike),
);

const logSpike = logFailure("journey.spike");

export function LaterSpike(props: Omit<SpikeProps, "env">) {
  const { scene, width, height, parentBox, bottomReserve } = props;
  const Spike = useSyncExternalStore(SPIKE.subscribe, SPIKE.get);
  useEffect(() => {
    if (SPIKE.get() !== null) return;
    // After the frame the map is in.
    let timer: ReturnType<typeof setTimeout> | undefined;
    const frame = requestAnimationFrame(() => {
      timer = setTimeout(() => void SPIKE.load().catch(logSpike));
    });
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
    };
  }, []);
  const env = spikeEnvironment(width, height, parentBox, SCENE_Y_OFFSET[scene], bottomReserve);
  const bough = artSources("spike-pine");
  return (
    <div className="journey-spike-layer" aria-hidden="true">
      {bough !== null && (
        <picture
          className="journey-spike-pine"
          style={{
            left: `${env.pineLeft}px`,
            top: `${env.pineTop}px`,
            width: `${env.pineWidth}px`,
          }}
        >
          {bough.avif !== "" && <source type="image/avif" srcSet={bough.avif} sizes="25vw" />}
          <source type="image/webp" srcSet={bough.webp} sizes="25vw" />
          <img src={bough.fallback} alt="" decoding="async" draggable={false} />
        </picture>
      )}
      {Spike !== null && <Spike {...props} env={env} />}
    </div>
  );
}
