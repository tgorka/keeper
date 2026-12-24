/**
 * The river map's moving water: the ambient layer over the landscape and the rings at the river
 * stone. Decorative (`aria-hidden`), mounted only while the person's Motion is on (INV-16), and
 * loaded once the map has drawn (`water-later.tsx`).
 */
import { type AnimationEvent, type CSSProperties, useMemo } from "react";
import { leavesFor, SCENES, type SceneId } from "./ambience.ts";
import type { Rect } from "./layout";
import SLOTS from "./slots.json";
import type { TapRipple } from "./use-ambience";

const { width: W, height: H } = SLOTS.stage;
/** A stage-percent `y` as percent of the stage's width (`cqw`). */
const yToCqw = (y: number) => Math.round(((y * H) / W) * 100) / 100;

/** A maple leaf, 20 units across, its stem at the bottom. */
const LEAF = "M0 5L-6 4L-4 2L-9 -2L-4 -2L-5 -7L-1 -4L1 -11L3 -4L7 -6L5 -1L10 -2L6 2L8 3L1 5L0 10Z";

/** Rings ringing each pool of the art, two each. */
const POOL_RINGS = 2;
/** Pale streaks falling with the waterfall. */
const STREAKS = 8;
/** Shimmers under each glint of the bridge. */
const GLINT_LINES = 3;

/**
 * The ambient water (E02-REQ-37, E02-REQ-39): rings on the art's pools, drifting maple leaves
 * (≤ 12), streaks at the falls, lantern reflections under the bridge and the one tap ripple.
 * Mounted only while Motion is on; every element is keyed by its place, so a watch tick restarts
 * none of them.
 */
export function WaterLayer(props: {
  scene: SceneId;
  ripple: TapRipple | null;
  onRippleEnd(): void;
}) {
  const { scene, ripple, onRippleEnd } = props;
  const data = SCENES[scene];
  const leaves = useMemo(() => leavesFor(data), [data]);
  const endRipple = (event: AnimationEvent<HTMLElement>) => {
    if (event.target === event.currentTarget) onRippleEnd();
  };
  return (
    <div className="journey-water" aria-hidden="true">
      {data.pools.flatMap((pool, index) =>
        Array.from({ length: POOL_RINGS }, (_, ring) => (
          <span
            // biome-ignore lint/suspicious/noArrayIndexKey: a ring is its pool and its turn.
            key={`${pool.x} ${pool.y} ${ring}`}
            className="journey-pool-ring"
            style={{
              left: `${pool.x}%`,
              top: `${pool.y}%`,
              width: `${pool.w}cqw`,
              animationDelay: `${-((index * 1.3 + ring * 1.9) % 3.8)}s`,
            }}
          />
        )),
      )}
      {data.streaks !== undefined && (
        <div
          className="journey-streaks"
          style={{
            left: `${data.streaks.x}%`,
            top: `${data.streaks.y}%`,
            width: `${data.streaks.w}%`,
            height: `${data.streaks.h}%`,
          }}
        >
          {Array.from({ length: STREAKS }, (_, index) => (
            <span
              // biome-ignore lint/suspicious/noArrayIndexKey: a streak is its lane.
              key={index}
              className="journey-streak"
              style={{
                left: `${((index * 37) % 100) * 0.9 + 5}%`,
                animationDuration: `${1.6 + (index % 3) * 0.35}s`,
                animationDelay: `${-((index * 0.61) % 2)}s`,
              }}
            />
          ))}
        </div>
      )}
      {data.glints?.flatMap((glint, index) =>
        Array.from({ length: GLINT_LINES }, (_, line) => (
          <span
            // biome-ignore lint/suspicious/noArrayIndexKey: a shimmer is its glint and its line.
            key={`${glint.x} ${glint.y} ${line}`}
            className="journey-glint"
            style={
              {
                left: `${glint.x}%`,
                top: `${glint.y}%`,
                "--drop": yToCqw(glint.h),
                animationDelay: `${-((index * 0.9 + line * 1.1) % 3.2)}s`,
              } as CSSProperties
            }
          />
        )),
      )}
      {leaves.map((leaf, index) => {
        const style: Record<string, string | number> = {
          animationDuration: `${leaf.duration}s`,
          animationDelay: `${leaf.delay}s`,
        };
        leaf.points.forEach(([x, y], stop) => {
          style[`--x${stop}`] = x;
          style[`--y${stop}`] = y;
          style[`--r${stop}`] = leaf.turns[stop] ?? 0;
        });
        return (
          <span
            // biome-ignore lint/suspicious/noArrayIndexKey: a leaf is its lane down the river.
            key={index}
            className="journey-leaf"
            data-tone={leaf.tone}
            style={style as CSSProperties}
          >
            <svg viewBox="-10 -11 20 22" aria-hidden="true" focusable="false">
              <path d={LEAF} />
            </svg>
          </span>
        );
      })}
      {ripple !== null && (
        <span
          key={ripple.id}
          className="journey-tap-ripple"
          style={{ left: `${ripple.x}%`, top: `${ripple.y}%` }}
          onAnimationEnd={endRipple}
        />
      )}
    </div>
  );
}

/** Rings at the river stone's waterline (E02-REQ-39), in the stones' plane, behind the stone. */
export function RiverRipples({ bounds }: { bounds: Rect }) {
  return (
    <div
      className="journey-river-ripples"
      aria-hidden="true"
      style={{
        left: bounds.left + bounds.width / 2,
        top: bounds.top + bounds.height * 0.91,
        width: bounds.width * 1.25,
      }}
    >
      {[0, 1, 2, 3].map((ring) => (
        <span
          key={ring}
          className="journey-river-ring"
          style={{ animationDelay: `${-ring * 1.3}s` }}
        />
      ))}
    </div>
  );
}
