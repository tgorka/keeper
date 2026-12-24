/**
 * The river map's light, water, lanterns and calico (journey E02 S5; EXPERIENCE.md › Light and
 * motion, Art and layering; RJ/AD-10). The art is never edited: light is an SVG overlay multiplied
 * over the landscape, water is DOM and CSS keyframes of `transform` and `opacity` only, and the
 * calico is its three generated poses stacked, one shown by `opacity`. Every element here is
 * decorative (`aria-hidden`), lives inside `.journey-map` below the panels (INV-5), and the moving
 * ones are mounted only while the person's Motion is on (INV-16).
 *
 * Layers, back to front: landscape · {@link LightOverlay} · {@link Lanterns} and
 * the water (`water.tsx`; the backdrop, in the art's own coordinates) · the river's rings (`water.tsx`) · edges ·
 * stones · {@link Calico} (the stones' plane, following the stones).
 */
import { type CSSProperties, useId } from "react";
import { type Light, POSES, type Pose, SCENES, type SceneId } from "./ambience.ts";
import { artSources } from "./art";
import SLOTS from "./slots.json";

const { width: W, height: H } = SLOTS.stage;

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
