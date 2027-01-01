/**
 * The river map's light, water, lanterns and calico (journey E02 S5; EXPERIENCE.md › Light and
 * motion, Art and layering; RJ/AD-10). The art is never edited: light is an overlay multiplied
 * over the landscape, water is DOM and CSS keyframes of `transform` and `opacity` only, and the
 * calico is its three generated poses stacked, one shown by `opacity`. Every element here is
 * decorative (`aria-hidden`), lives inside `.journey-map` below the panels (INV-5), and the moving
 * ones are mounted only while the person's Motion is on (INV-16).
 *
 * Layers, back to front: landscape · {@link LightOverlay} · {@link Lanterns} and
 * the water (`water.tsx`; the backdrop, in the art's own coordinates) · the river's rings (`water.tsx`) · edges ·
 * stones · {@link Calico} (the stones' plane, following the stones).
 */
import { type CSSProperties, useEffect, useLayoutEffect, useRef, useState } from "react";
import { type Light, POSES, type Pose, SCENES, type Scene, type SceneId } from "./ambience.ts";
import { artSources } from "./art";
import SLOTS from "./slots.json";

const { width: W, height: H } = SLOTS.stage;

/** How long one light takes to dissolve into the next (`.journey-light-soft`, `river.css`). */
export const LIGHT_DISSOLVE_MS = 600;

/** The stage's units to one of the light's picture, which has no sharp edge to lose. */
const COARSE = 4;
/** How soft the edge of the open water and of a lit window is: a Gaussian's deviation, in the stage's units. */
const FEATHER = 14;

/**
 * The light (E02-REQ-36; DESIGN.md › Light): Soft shade is a green shadow over the forest with the
 * open water and the lit windows left out of it (feathered), Dusk a cooler, darker veil over all,
 * Original nothing. One light dissolves into the next: the one that leaves stays mounted until it has
 * faded ({@link LIGHT_DISSOLVE_MS}), and goes at once while Motion is off (`still`). At rest only the
 * light shown is mounted, and Original paints no overlay at all.
 */
export function LightOverlay(props: { scene: SceneId; light: Light; still?: boolean }) {
  const { scene, light, still = false } = props;
  const [shown, setShown] = useState(light);
  const [leaving, setLeaving] = useState<readonly Light[]>([]);
  if (shown !== light) {
    setShown(light);
    const faded = [...leaving, shown].filter((one) => one !== light && one !== "original");
    setLeaving(still ? [] : faded);
  }
  useEffect(() => {
    if (leaving.length === 0) return;
    const gone = setTimeout(() => setLeaving([]), still ? 0 : LIGHT_DISSOLVE_MS);
    return () => clearTimeout(gone);
  }, [leaving, still]);
  const drawn = (one: Light) => light === one || leaving.includes(one);
  if (!drawn("soft-shade") && !drawn("dusk")) return null;
  return (
    <div className="journey-light" aria-hidden="true">
      {drawn("soft-shade") && (
        <Tint className="journey-light-soft" lit={light === "soft-shade"} scene={scene} />
      )}
      {drawn("dusk") && <Tint className="journey-light-dusk" lit={light === "dusk"} />}
    </div>
  );
}

/**
 * One light over the whole stage; `lit` rises or sinks by `opacity` from wherever it is. The open water
 * and the lit windows of `scene` are left out of it.
 */
function Tint({ className, lit, scene }: { className: string; lit: boolean; scene?: SceneId }) {
  const tint = useRef<HTMLCanvasElement>(null);
  const [up, setUp] = useState(false);
  useLayoutEffect(() => {
    if (tint.current !== null && scene !== undefined) drawShade(tint.current, SCENES[scene]);
  }, [scene]);
  useLayoutEffect(() => {
    // Read once unlit, so a tint that was just mounted has something to rise from.
    if (tint.current !== null) void getComputedStyle(tint.current).opacity;
    setUp(lit);
  }, [lit]);
  return (
    <canvas
      ref={tint}
      className={className}
      data-lit={up ? "" : undefined}
      width={W / COARSE}
      height={Math.round(H / COARSE)}
    />
  );
}

/**
 * Drawn once. An SVG mask with a blur is worked out anew whenever anything over the landscape changes, which on a
 * large screen took WebKitGTK half a second each time.
 */
function drawShade(on: HTMLCanvasElement, { water, lanterns }: Scene) {
  // Read often, it says: such a canvas is no layer of its own, which might not be multiplied over the art.
  const ink = on.getContext("2d", { willReadFrequently: true });
  if (!ink) return;
  const { width, height } = on;
  // Clears it, and all that was set to draw another landscape's.
  on.width = width;
  const x = (percent: number) => (percent * width) / 100;
  const y = (percent: number) => (percent * height) / 100;
  ink.fillStyle = getComputedStyle(on).color;
  ink.fillRect(0, 0, width, height);
  // Left out by the shadow alone of what lies beside the canvas: a shadow is blurred in every engine.
  // The shadow of a fill that is seen through would leave the most of it there.
  ink.globalCompositeOperation = "destination-out";
  ink.fillStyle = "black";
  ink.shadowColor = "black";
  ink.shadowBlur = (2 * FEATHER) / COARSE;
  ink.shadowOffsetX = 2 * width;
  ink.translate(-2 * width, 0);
  ink.beginPath();
  for (const [left, top] of water) ink.lineTo(x(left), y(top));
  ink.fill();
  for (const lantern of lanterns) {
    ink.beginPath();
    ink.arc(x(lantern.x), y(lantern.y), x(lantern.r), 0, 2 * Math.PI);
    ink.fill();
  }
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
            {sources.avif !== "" && <source type="image/avif" srcSet={sources.avif} sizes="4vw" />}
            <source type="image/webp" srcSet={sources.webp} sizes="4vw" />
            <img src={sources.fallback} alt="" decoding="async" draggable={false} />
          </picture>
        );
      })}
    </div>
  );
}
