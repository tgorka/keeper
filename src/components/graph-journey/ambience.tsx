/**
 * The river map's light, water, lanterns and calico (journey E02 S5; EXPERIENCE.md › Light and
 * motion, Art and layering; RJ/AD-10). The art is never edited: light is an SVG overlay multiplied
 * over the landscape, water is DOM and CSS keyframes of `transform` and `opacity` only, and the
 * calico is its three generated poses stacked, one shown by `opacity`. Every element here is
 * decorative (`aria-hidden`), lives inside `.journey-map` below the panels (INV-5), and the moving
 * ones are mounted only while the person's Motion is on (INV-16).
 *
 * Layers, back to front: landscape · {@link LightOverlay} · {@link Lanterns} and
 * {@link WaterLayer} (the backdrop, in the art's own coordinates) · {@link RiverRipples} · edges ·
 * stones · {@link Calico} (the stones' plane, following the stones).
 */
import { CloudSun, Moon, Pause, Play, Sun } from "lucide-react";
import { type AnimationEvent, type CSSProperties, useId, useMemo } from "react";
import {
  LIGHT_LABEL,
  type Light,
  leavesFor,
  POSES,
  type Pose,
  SCENES,
  type SceneId,
} from "./ambience.ts";
import { artSources } from "./art";
import { BAR_BUTTON } from "./bottom-bar";
import type { Rect } from "./layout";
import SLOTS from "./slots.json";
import type { TapRipple } from "./use-ambience";

const { width: W, height: H } = SLOTS.stage;
/** A stage-percent `y` as percent of the stage's width (`cqw`). */
const yToCqw = (y: number) => Math.round(((y * H) / W) * 100) / 100;

/**
 * The light (E02-REQ-36; DESIGN.md › Light): Soft shade is a green shadow over the forest with the
 * open water and the lit windows masked out (feathered), Dusk a cooler, darker veil over all,
 * Original nothing. Only the light shown is mounted, so the feathered mask (a blur over the whole
 * stage) is painted under Soft shade alone and Original paints no overlay at all; a light fades in
 * by `opacity` when it is chosen.
 */
export function LightOverlay({ scene, light }: { scene: SceneId; light: Light }) {
  const id = `journey-light-${useId().replace(/[^\w-]/g, "")}`;
  if (light === "original") return null;
  const data = SCENES[scene];
  const water = data.water.map(([x, y]) => `${(x * W) / 100},${(y * H) / 100}`).join(" ");
  return (
    <svg
      className="journey-light"
      viewBox={`0 0 ${W} ${H}`}
      preserveAspectRatio="none"
      aria-hidden="true"
      focusable="false"
    >
      {light === "soft-shade" && (
        <defs>
          <filter id={`${id}-feather`} x="-5%" y="-5%" width="110%" height="110%">
            <feGaussianBlur stdDeviation="14" />
          </filter>
          <mask id={`${id}-open`} maskUnits="userSpaceOnUse" x="0" y="0" width={W} height={H}>
            <rect width={W} height={H} fill="white" />
            <g filter={`url(#${id}-feather)`} fill="black">
              <polygon points={water} />
              {data.lanterns.map((lantern) => (
                <circle
                  key={`${lantern.x} ${lantern.y}`}
                  cx={(lantern.x * W) / 100}
                  cy={(lantern.y * H) / 100}
                  r={(lantern.r * W) / 100}
                />
              ))}
            </g>
          </mask>
        </defs>
      )}
      {light === "soft-shade" ? (
        <rect className="journey-light-soft" width={W} height={H} mask={`url(#${id}-open)`} />
      ) : (
        <rect className="journey-light-dusk" width={W} height={H} />
      )}
    </svg>
  );
}

/**
 * The lanterns' glow (E02-REQ-38): hot under the pointer, lit once clicked until the focus moves.
 * Drawn still while Motion is off; their flicker runs only while ambience runs.
 */
export function Lanterns(props: { scene: SceneId; hot: number; lit: ReadonlySet<number> }) {
  const { scene, hot, lit } = props;
  return (
    <div className="journey-lanterns" aria-hidden="true">
      {SCENES[scene].lanterns.map((lantern, index) => (
        <span
          // biome-ignore lint/suspicious/noArrayIndexKey: a lantern is its place in scene.json.
          key={index}
          className="journey-lantern"
          data-hot={hot === index ? "" : undefined}
          data-lit={lit.has(index) ? "" : undefined}
          style={
            {
              left: `${lantern.x}%`,
              top: `${lantern.y}%`,
              "--r": lantern.r,
              animationDelay: `${-((index * 0.7) % 3)}s`,
            } as CSSProperties
          }
        >
          <span className="journey-lantern-glow" />
        </span>
      ))}
    </div>
  );
}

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

/**
 * The calico easter egg (E02-REQ-40): three poses stacked, the one shown by `opacity`. Decorative
 * and out of the tab order — `aria-hidden`, no tabindex, no control; the map's own click handler
 * turns it (`useAmbience`).
 */
export function Calico({ at, pose }: { at: { x: number; y: number }; pose: Pose }) {
  return (
    <div
      className="journey-calico"
      aria-hidden="true"
      data-pose={pose}
      style={{ "--x": at.x, "--y": at.y } as CSSProperties}
    >
      {([1, 2, 3] as const).map((p) => {
        const sources = artSources(POSES[p]);
        if (sources === null) return null;
        return (
          <picture key={p} className="journey-calico-pose" data-of={p}>
            <source type="image/avif" srcSet={sources.avif} sizes="4vw" />
            <source type="image/webp" srcSet={sources.webp} sizes="4vw" />
            <img src={sources.fallback} alt="" decoding="async" draggable={false} />
          </picture>
        );
      })}
    </div>
  );
}

const LIGHT_ICON: Record<Light, typeof Sun> = {
  "soft-shade": CloudSun,
  original: Sun,
  dusk: Moon,
};

/** The map's Light cycle and Motion toggle (`L`, `M`; E02-REQ-36, E02-REQ-43). */
export function AmbienceControls(props: {
  light: Light;
  motion: boolean;
  onLight(): void;
  onMotion(): void;
}) {
  const { light, motion, onLight, onMotion } = props;
  const LightIcon = LIGHT_ICON[light];
  return (
    <div className="journey-ambience flex items-center gap-2">
      <button
        type="button"
        className={BAR_BUTTON}
        title={`Light: ${LIGHT_LABEL[light]} (L)`}
        data-testid="journey-light"
        onClick={onLight}
      >
        <LightIcon className="size-3.5" aria-hidden />
        <span>
          <span className="journey-light-label">Light: </span>
          {LIGHT_LABEL[light]}
        </span>
      </button>
      <button
        type="button"
        className={BAR_BUTTON}
        data-testid="journey-motion"
        title={motion ? "Pause motion (M)" : "Resume motion (M)"}
        aria-pressed={motion}
        onClick={onMotion}
      >
        {motion ? (
          <Pause className="size-3.5" aria-hidden />
        ) : (
          <Play className="size-3.5" aria-hidden />
        )}
        {/* The name stays "Motion"; `aria-pressed` carries the state, the word is for the eye. */}
        <span>
          Motion<span aria-hidden="true">{motion ? " on" : " off"}</span>
        </span>
      </button>
    </div>
  );
}
