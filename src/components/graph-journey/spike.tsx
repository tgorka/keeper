/**
 * Spike — the owner's longhair tabby easter egg on the River Journey map:
 * - scaled down to match the miniature woodland proportion of the map;
 * - sits strictly on dry land (the mossy top of the left-bank parent rock or the pine bough
 *   emerging from the left forest edge), never on water;
 * - calm, unhurried, non-distracting movements: gentle eye tracking with sea-glass blue-green eyes,
 *   slow blinks, relaxed quirky poses (head tilt, belly-up, dangling paws, loaf, sleeping), a calm
 *   stroll shortly after changing maps, occasional gentle bird play, and petting on click/drag
 *   (eyes closing in bliss + delicate floating heart) without disturbing file selection;
 * - pauses completely when Motion is off or the window is hidden/unfocused (INV-16).
 */
import { type PointerEvent as ReactPointerEvent, useEffect, useRef, useState } from "react";
import { useQuiet } from "@/lib/quiet";
import { artSources } from "./art";
import type { LandscapeId, Rect } from "./layout";
import {
  BIRDS_DURATION_MS,
  BRANCH_MAX_T,
  BRANCH_MIN_T,
  clamp,
  evaluateSpike,
  JUMP_DURATION_MS,
  mix,
  PET_DURATION_MS,
  SPIKE_LEAPS,
  SPIKE_POSES,
  SPIKE_WALKS,
  type SpikeEnvironment,
  type SpikeFrame,
  type SpikeStep,
  swallowOffset,
  walkMetrics,
} from "./spike";
import PIGMENTS from "./spike-pigments.json";
import type { AmbientState } from "./use-ambience";

const rand = (min: number, max: number) => mix(min, max, Math.random());

interface Heart {
  id: number;
  x: number;
  y: number;
}

export interface SpikeProps {
  scene: LandscapeId;
  /** Current focus collection id: a map change triggers a gentle delayed stroll. */
  focus: string;
  /** Visible map stage dimensions in CSS pixels. */
  width: number;
  height: number;
  /** Bounds of the left-bank parent stone in CSS pixels, when present. */
  parentBox: Rect | undefined;
  /** Height reserved at the bottom of the map for the waterline inspector. */
  bottomReserve?: number;
  /** The bough and the stone he may stand on. */
  env: SpikeEnvironment;
  /** Whether ambient motion is currently running (Motion on + visible + focused). */
  ambient: AmbientState;
  /** Whether the person's Motion toggle is on (allows petting animation even on static pause). */
  motion: boolean;
  /** Whether the River map is currently in Dusk light (dims Spike & birds in-canvas at 0.86). */
  dusk?: boolean;
}

const CANVAS_W = 160;
const CANVAS_H = 140;
const CANVAS_DPR = 2;
/** Dusk brightness dimming (`1 - 0.86`), applied in-canvas via `source-atop` instead of a layer CSS filter. */
const DUSK_DIM_ALPHA = 0.14;

function tintDusk(ctx: CanvasRenderingContext2D, width: number, height: number) {
  ctx.save();
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.globalCompositeOperation = "source-atop";
  ctx.globalAlpha = DUSK_DIM_ALPHA;
  ctx.fillStyle = "black";
  ctx.fillRect(0, 0, width, height);
  ctx.restore();
}

function drawSwallow(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  heading: number,
  size: number,
  phase: number,
) {
  const flap = Math.sin(phase);
  const reach = Math.cos(phase);
  ctx.save();
  ctx.translate(x, y);
  ctx.scale(size, size);
  const back = Math.cos(heading) < 0;
  ctx.rotate(back ? heading - Math.PI : heading);
  if (back) ctx.scale(-1, 1);
  ctx.lineJoin = "round";
  ctx.lineCap = "round";
  ctx.lineWidth = 0.8;
  ctx.strokeStyle = PIGMENTS.swallow.outline;
  const fill = (ink: string) => {
    ctx.fillStyle = ink;
    ctx.fill();
    ctx.stroke();
  };
  const wing = (far: boolean) => {
    const a = flap * (far ? -0.8 : 1);
    const tipX = -18 + 6 * reach;
    const tipY = -a * 27 - (far ? 3 : 0);
    ctx.beginPath();
    ctx.moveTo(3, 0);
    ctx.quadraticCurveTo(1, -12 * a, tipX, tipY);
    ctx.quadraticCurveTo(-10, -9 * a, -10, -6 * a);
    ctx.lineTo(-15, -7 * a);
    ctx.quadraticCurveTo(-10, -3 * a, -4, 2);
    ctx.closePath();
    fill(far ? PIGMENTS.swallow.wingFar : PIGMENTS.swallow.wingNear);
    ctx.beginPath();
    ctx.moveTo(2, 0);
    ctx.quadraticCurveTo(-1, -12 * a, tipX, tipY);
    ctx.strokeStyle = PIGMENTS.swallow.wingRim;
    ctx.stroke();
    ctx.strokeStyle = PIGMENTS.swallow.outline;
  };
  wing(true);
  ctx.beginPath();
  ctx.moveTo(-7, 1);
  ctx.lineTo(-26, -6);
  ctx.lineTo(-15, 1);
  ctx.lineTo(-25, 6);
  ctx.lineTo(-5, 4);
  ctx.closePath();
  fill(PIGMENTS.swallow.tail);
  ctx.beginPath();
  ctx.moveTo(-13, 2);
  ctx.quadraticCurveTo(-5, -5, 5, -5);
  ctx.bezierCurveTo(12, -10, 16, -4, 15, 0);
  ctx.lineTo(20, 1);
  ctx.lineTo(14, 2);
  ctx.quadraticCurveTo(5, 10, -13, 2);
  fill(PIGMENTS.swallow.back);
  ctx.beginPath();
  ctx.moveTo(-10, 2);
  ctx.quadraticCurveTo(2, 4, 13, 1);
  ctx.quadraticCurveTo(6, 11, -10, 2);
  ctx.fillStyle = PIGMENTS.swallow.belly;
  ctx.fill();
  ctx.beginPath();
  ctx.ellipse(11, 1, 3.6, 2.2, -0.2, 0, Math.PI * 2);
  ctx.fillStyle = PIGMENTS.swallow.throat;
  ctx.fill();
  ctx.beginPath();
  ctx.arc(11, -3, 0.95, 0, Math.PI * 2);
  ctx.fillStyle = PIGMENTS.swallow.eye;
  ctx.fill();
  wing(false);
  ctx.restore();
}

export function Spike({
  scene,
  focus,
  width,
  height,
  parentBox,
  bottomReserve = 0,
  env,
  ambient: around,
  motion,
  dusk,
}: SpikeProps) {
  const catRef = useRef<HTMLDivElement>(null);
  const furRef = useRef<HTMLCanvasElement>(null);
  const footRef = useRef<HTMLDivElement>(null);
  const birdRef = useRef<HTMLCanvasElement>(null);
  const [hearts, setHearts] = useState<Heart[]>([]);
  const heartSeq = useRef(0);
  const heartTimers = useRef(new Set<ReturnType<typeof setTimeout>>());

  const posesSources = artSources("spike-poses");
  const walkSources = artSources("spike-walk");
  const leapSources = artSources("spike-leap");

  const envRef = useRef<SpikeEnvironment>(env);
  envRef.current = env;

  // While it is quiet it holds still, as the water does.
  const quiet = useQuiet();
  const ambient = quiet && around === "running" ? "held" : around;
  const ambientRef = useRef(ambient);
  ambientRef.current = ambient;
  const motionRef = useRef(motion);
  motionRef.current = motion;
  const duskRef = useRef(dusk);
  duskRef.current = dusk;

  // Mutable animation engine state (no React re-renders per frame).
  const engine = useRef<{
    images: Partial<Record<"poses" | "walk" | "leap", HTMLImageElement>>;
    loaded: boolean;
    place: number | null;
    step: SpikeStep;
    future: SpikeStep[];
    elapsed: number;
    now: number;
    last: number;
    nextPaint: number;
    nextBlink: number;
    gazeX: number;
    gazeY: number;
    aimX: number;
    aimY: number;
    patting: boolean;
    delayedPet: boolean;
    lastPat: number;
    petTimer: ReturnType<typeof setTimeout> | null;
    drawKey: string;
    flock: boolean;
    body: SpikeFrame | null;
    raf: number;
    sleepTimer: ReturnType<typeof setTimeout> | null;
    sleepAt: number;
    initializedFocus: string | null;
    paint: () => void;
    pet: () => void;
    wake: () => void;
  }>({
    images: {},
    loaded: false,
    place: null,
    step: { type: "pose", pose: 1, duration: 12000, from: null },
    future: [],
    elapsed: 0,
    now: 0,
    last: 0,
    nextPaint: 0,
    nextBlink: 4800,
    gazeX: 0,
    gazeY: 0,
    aimX: 0,
    aimY: 0,
    patting: false,
    delayedPet: false,
    lastPat: -2000,
    petTimer: null,
    drawKey: "",
    flock: false,
    body: null,
    raf: 0,
    sleepTimer: null,
    sleepAt: 0,
    initializedFocus: null,
    paint: () => {},
    pet: () => {},
    wake: () => {},
  });

  // Load the three sprite sheets once (preferring AVIF/WebP fallback URL from artSources).
  useEffect(() => {
    const urls: Record<"poses" | "walk" | "leap", string> = {
      poses: posesSources?.fallback ?? "",
      walk: walkSources?.fallback ?? "",
      leap: leapSources?.fallback ?? "",
    };
    if (!urls.poses || !urls.walk || !urls.leap || typeof Image === "undefined") return;
    let alive = true;
    const imgs: Partial<Record<"poses" | "walk" | "leap", HTMLImageElement>> = {};
    const loads = (Object.entries(urls) as ["poses" | "walk" | "leap", string][]).map(
      ([key, src]) =>
        new Promise<void>((resolve) => {
          const img = new Image();
          img.decoding = "async";
          img.onload = () => resolve();
          img.onerror = () => resolve();
          img.src = src;
          imgs[key] = img;
        }),
    );
    void Promise.all(loads).then(() => {
      if (!alive) return;
      engine.current.images = imgs;
      engine.current.loaded = true;
      engine.current.drawKey = "";
      engine.current.paint();
      engine.current.wake();
    });
    return () => {
      alive = false;
    };
  }, [posesSources?.fallback, walkSources?.fallback, leapSources?.fallback]);

  // Core renderer + calm idle state machine.
  useEffect(() => {
    const st = engine.current;

    const pause = (pose: number, duration: number, from: number | null): SpikeStep => ({
      type: "pose",
      pose,
      duration,
      from,
    });
    const makeWalk = (from: number, to: number): SpikeStep => {
      const m = walkMetrics(from, to, envRef.current);
      return { type: "walk", from, to, duration: m.duration, cycles: m.cycles };
    };
    const makeJump = (from: number | null, to: number | null): SpikeStep => ({
      type: "jump",
      from,
      to,
      duration: JUMP_DURATION_MS,
    });
    const makeBirds = (from: number | null): SpikeStep => ({
      type: "birds",
      from,
      duration: BIRDS_DURATION_MS,
    });

    const currentPlace = () =>
      st.step.type === "walk"
        ? mix(st.step.from, st.step.to, clamp(st.elapsed / Math.max(1, st.step.duration)))
        : st.place;

    const clearSleep = (advanceElapsed = true) => {
      if (st.sleepTimer !== null) {
        clearTimeout(st.sleepTimer);
        st.sleepTimer = null;
        if (st.sleepAt > 0 && ambientRef.current === "running") {
          const slept = Math.max(0, performance.now() - st.sleepAt);
          st.now += slept;
          if (advanceElapsed) st.elapsed += slept;
        }
        st.sleepAt = 0;
      }
    };

    const setStep = (next: SpikeStep) => {
      clearSleep(false);
      if (next.type === "walk") {
        const from = st.place ?? BRANCH_MAX_T;
        const m = walkMetrics(from, next.to, envRef.current);
        st.step = { type: "walk", from, to: next.to, duration: m.duration, cycles: m.cycles };
      } else {
        st.step = { ...next, from: st.place };
      }
      st.elapsed = 0;
      st.drawKey = "";
    };

    const play = (queue: SpikeStep[]) => {
      if (st.petTimer !== null) {
        clearTimeout(st.petTimer);
        st.petTimer = null;
      }
      if (st.step.type === "walk") st.place = currentPlace();
      st.future = queue.slice(1);
      setStep(queue[0]);
      st.paint();
    };

    const nextIdle = (): SpikeStep[] => {
      const u = Math.random();
      const here = st.place;
      // Rarely watch / reach for passing swallows (~10%).
      if (u < 0.1) {
        return [makeBirds(here), pause(6, 1600, here), pause(0, rand(18000, 32000), here)];
      }
      // Calm stroll along the branch when perched on the pine bough (~22%, or ~40% when no parent rock).
      if (u < (envRef.current.hasParentRock ? 0.32 : 0.5)) {
        const cur = here ?? 0.44;
        const target = cur < 0.49 ? BRANCH_MAX_T - 0.03 : BRANCH_MIN_T + 0.05;
        return [
          makeWalk(cur, target),
          pause(1, rand(9000, 16000), target),
          pause(5, rand(18000, 30000), target),
        ];
      }
      // Occasional smooth hop between mossy rock and pine branch (~18%, only when parent boulder exists).
      if (u < 0.5 && envRef.current.hasParentRock) {
        const target = here === null ? BRANCH_MAX_T - 0.03 : null;
        return [
          pause(6, 950, here),
          makeJump(here, target),
          pause(0, rand(14000, 26000), target),
          pause(3, rand(18000, 34000), target),
        ];
      }
      // Majority of time (~50%): calm, quirky resting pose watching the user (never distracting).
      const prevPose = st.step.type === "pose" ? st.step.pose : -1;
      const resting = [0, 1, 3, 4, 5, 8].filter((p) => p !== prevPose);
      const chosen = resting[Math.floor(Math.random() * resting.length)] ?? 1;
      return [pause(chosen, rand(18000, 36000), here)];
    };

    const spawnHeart = (x: number, y: number) => {
      if (!motionRef.current) return;
      const id = ++heartSeq.current;
      setHearts((prev) => [...prev.slice(-3), { id, x: x + rand(6, 18), y: y - 58 }]);
      const timer = setTimeout(() => {
        heartTimers.current.delete(timer);
        setHearts((prev) => prev.filter((h) => h.id !== id));
      }, 1500);
      heartTimers.current.add(timer);
    };

    const pet = () => {
      if (st.step.type === "jump") {
        st.delayedPet = true;
        return;
      }
      const nowMs = performance.now();
      if (nowMs - st.lastPat > 420 && st.body !== null) {
        spawnHeart(st.body.x, st.body.y);
        st.lastPat = nowMs;
      }
      const here = currentPlace();
      play([
        { type: "pet", duration: PET_DURATION_MS, from: here },
        pause(1, 7500, here),
        pause(3, 22000, here),
      ]);
      if (ambientRef.current !== "running") {
        st.petTimer = setTimeout(() => {
          if (ambientRef.current !== "running") {
            play([pause(1, 20000, st.place)]);
          }
        }, PET_DURATION_MS);
      }
    };
    st.pet = pet;

    const paint = () => {
      const fur = furRef.current;
      const cat = catRef.current;
      const foot = footRef.current;
      if (!st.loaded || fur === null || cat === null || foot === null) return;
      const ctx = fur.getContext("2d");
      if (ctx === null) return;
      const curEnv = envRef.current;
      const m = evaluateSpike(st.step, st.elapsed, st.place, curEnv);
      const sheetCells =
        m.sheet === "poses" ? SPIKE_POSES : m.sheet === "walk" ? SPIKE_WALKS : SPIKE_LEAPS;
      const cell = sheetCells[m.pose] ?? SPIKE_POSES[0];
      const img = st.images[m.sheet];
      if (img === undefined || !img.complete || img.naturalWidth === 0) return;

      const scale = cell.r * curEnv.spriteScale;
      const belly = m.sheet === "poses" && m.pose === 4;
      const blink =
        ambientRef.current === "running"
          ? Math.max(0, 1 - Math.abs(st.now - st.nextBlink - 105) / 105)
          : 0;
      const look = cell.eyes
        ? `${Math.round(st.gazeX * 16)},${Math.round(st.gazeY * 16)},${Math.round(blink * 16)}`
        : "";
      const inDusk = duskRef.current ?? fur.closest('.journey-view[data-light="dusk"]') !== null;
      const signature = `${m.sheet}-${m.pose}-${m.flip ? 1 : 0}-${look}-${scale.toFixed(3)}-${inDusk ? 1 : 0}`;

      if (signature !== st.drawKey) {
        st.drawKey = signature;
        ctx.setTransform(1, 0, 0, 1, 0, 0);
        ctx.clearRect(0, 0, fur.width, fur.height);
        ctx.save();
        ctx.translate((CANVAS_W * CANVAS_DPR) / 2, (CANVAS_H - 16) * CANVAS_DPR);
        ctx.scale(m.flip ? -CANVAS_DPR : CANVAS_DPR, CANVAS_DPR);
        ctx.imageSmoothingEnabled = true;
        ctx.imageSmoothingQuality = "high";
        if (belly) {
          ctx.translate(0, -85 * scale);
          ctx.rotate(0.515);
        }
        ctx.drawImage(
          img,
          cell.sx,
          cell.sy,
          cell.w,
          cell.h,
          (cell.sx - cell.ax) * scale,
          (cell.sy - cell.ay) * scale,
          cell.w * scale,
          cell.h * scale,
        );
        if (cell.eyes !== undefined) {
          const [x1, y1, x2, y2, r] = cell.eyes;
          for (const [ex, ey] of [
            [x1, y1],
            [x2, y2],
          ]) {
            ctx.save();
            ctx.translate((ex - cell.ax) * scale, (ey - cell.ay) * scale);
            ctx.rotate(Math.atan2(y2 - y1, x2 - x1));
            ctx.scale(r * scale, r * scale);
            ctx.beginPath();
            ctx.ellipse(0, 0, 1.04, 1.03, 0, 0, Math.PI * 2);
            ctx.clip();
            const iris = ctx.createLinearGradient(0, -1, 0, 1);
            iris.addColorStop(0, PIGMENTS.eye.irisTop);
            iris.addColorStop(0.36, PIGMENTS.eye.irisSea);
            iris.addColorStop(0.8, PIGMENTS.eye.irisJade);
            iris.addColorStop(1, PIGMENTS.eye.irisMoss);
            ctx.globalAlpha = 0.72;
            ctx.fillStyle = iris;
            ctx.fillRect(-1.2, -1.2, 2.4, 2.4);
            ctx.globalAlpha = 1;
            ctx.fillStyle = PIGMENTS.eye.pupil;
            ctx.beginPath();
            ctx.ellipse(st.gazeX * 0.18, st.gazeY * 0.13, 0.46, 0.79, 0, 0, Math.PI * 2);
            ctx.fill();
            ctx.fillStyle = PIGMENTS.eye.catchlight;
            ctx.beginPath();
            ctx.arc(-0.31 + st.gazeX * 0.08, -0.42 + st.gazeY * 0.06, 0.2, 0, Math.PI * 2);
            ctx.fill();
            if (blink > 0.02) {
              ctx.fillStyle = PIGMENTS.eye.lidUpper;
              ctx.fillRect(-1.1, -1.1, 2.2, blink * 1.46);
              ctx.fillStyle = PIGMENTS.eye.lidLower;
              ctx.fillRect(-1.1, 1.1, 2.2, -blink * 0.85);
              ctx.strokeStyle = PIGMENTS.eye.lash;
              ctx.lineWidth = 0.2;
              ctx.beginPath();
              ctx.moveTo(-1.1, blink * 1.12 - 1);
              ctx.quadraticCurveTo(0, blink * 1.77 - 1, 1.1, blink * 1.12 - 1);
              ctx.stroke();
            }
            ctx.restore();
          }
        }
        ctx.restore();
        if (inDusk) tintDusk(ctx, fur.width, fur.height);
      }

      const hitW = Math.max(46, cell.w * scale * 0.92);
      const hitH = belly
        ? Math.max(44, 100 * curEnv.spriteScale)
        : Math.max(44, cell.h * scale * 0.96);
      const bottom = belly ? 3 : (cell.h + cell.sy - cell.ay) * scale;
      const dx = clamp((cell.w / 2 + cell.sx - cell.ax) * scale, -8, 8) * (m.flip ? -1 : 1);

      cat.style.width = `${hitW}px`;
      cat.style.height = `${hitH}px`;
      cat.style.transform = `translate3d(${m.x - hitW / 2 + dx}px, ${m.y - hitH + bottom}px, 0)`;
      fur.style.left = `${hitW / 2 - dx - CANVAS_W / 2}px`;
      fur.style.top = `${hitH - bottom - (CANVAS_H - 16)}px`;

      foot.style.width = `${Math.max(36, hitW * 0.86)}px`;
      foot.style.opacity = String(m.ground * 0.72);
      foot.style.transform = `translate3d(${m.x - Math.max(36, hitW * 0.86) / 2}px, ${m.y - 4}px, 0)`;

      cat.dataset.pose = `${m.sheet}-${m.pose}`;
      cat.dataset.action = st.step.type;
      st.body = m;

      // Render passing swallows when in birds mode.
      const birdCanvas = birdRef.current;
      if (birdCanvas !== null) {
        const bctx = birdCanvas.getContext("2d");
        if (bctx !== null) {
          if (st.flock) bctx.clearRect(0, 0, birdCanvas.width, birdCanvas.height);
          st.flock = st.step.type === "birds";
          if (st.flock) {
            const f = curEnv.spriteScale;
            for (let i = 1; i >= 0; i -= 1) {
              const ms = st.elapsed - (i ? 320 : 0);
              if (ms < 0) continue;
              const [ox, oy] = swallowOffset(ms);
              const [ox2, oy2] = swallowOffset(ms + 8);
              const heading = Math.atan2(oy2 - oy, ox2 - ox);
              drawSwallow(
                bctx,
                m.x + ox * f + i * 52 * f,
                m.y + oy * f - i * 24 * f,
                heading,
                (i ? 0.65 : 0.92) * f,
                ms * 0.02 + i,
              );
            }
            if (inDusk) tintDusk(bctx, birdCanvas.width, birdCanvas.height);
          }
        }
      }
    };
    st.paint = paint;

    const tick = (dt: number) => {
      if (ambientRef.current !== "running" || !st.loaded || st.patting) return;
      st.now += dt;
      st.elapsed += dt;
      if (st.now > st.nextBlink + 220) st.nextBlink = st.now + rand(4500, 9500);
      if (st.elapsed >= st.step.duration) {
        if (st.step.type === "walk" || st.step.type === "jump") st.place = st.step.to;
        if (st.delayedPet) {
          st.delayedPet = false;
          setStep(pause(0, 100, st.place));
          pet();
          return;
        }
        if (st.future.length === 0) st.future = nextIdle();
        const next = st.future.shift();
        if (next !== undefined) setStep(next);
      }
      // Ultra-gentle gaze smoothing so Spike never twitches while you work.
      st.gazeX = mix(st.gazeX, st.aimX, clamp(dt * 0.0035));
      st.gazeY = mix(st.gazeY, st.aimY, clamp(dt * 0.0035));
    };

    const wake = () => {
      if (ambientRef.current !== "running") return;
      clearSleep(true);
      if (st.raf === 0) {
        st.last = 0;
        st.nextPaint = 0;
        st.raf = requestAnimationFrame(loop);
      }
    };
    st.wake = wake;

    const loop = (ts: number) => {
      st.raf = 0;
      if (ambientRef.current !== "running") return;
      if (st.last && ts < st.nextPaint) {
        st.raf = requestAnimationFrame(loop);
        return;
      }
      const dt = st.last ? Math.min(80, ts - st.last) : 0;
      st.last = ts;
      st.nextPaint = ts + (st.step.type === "pose" ? 56 : 16);
      const still =
        st.loaded &&
        !st.patting &&
        st.step.type === "pose" &&
        st.now < st.nextBlink - 140 &&
        st.elapsed + dt < st.step.duration &&
        Math.abs(st.aimX - st.gazeX) + Math.abs(st.aimY - st.gazeY) < 0.01;
      tick(dt);
      if (!still) paint();
      if (ambientRef.current !== "running") return;
      if (still) {
        // Sleep until the next blink or pose transition instead of spinning 60 Hz rAF while idle.
        const waitMs = Math.min(
          Math.max(0, st.nextBlink - 140 - st.now),
          Math.max(0, st.step.duration - st.elapsed),
        );
        if (waitMs > 80) {
          st.sleepAt = performance.now();
          st.sleepTimer = setTimeout(
            () => {
              st.sleepTimer = null;
              if (ambientRef.current !== "running") {
                st.sleepAt = 0;
                return;
              }
              const slept = st.sleepAt > 0 ? Math.max(0, performance.now() - st.sleepAt) : 0;
              st.sleepAt = 0;
              st.now += slept;
              st.elapsed += slept;
              st.last = 0;
              st.nextPaint = 0;
              if (st.raf === 0) st.raf = requestAnimationFrame(loop);
            },
            Math.min(waitMs, 60_000),
          );
          return;
        }
      }
      st.raf = requestAnimationFrame(loop);
    };

    if (ambient === "running") {
      clearSleep();
      st.last = 0;
      st.nextPaint = 0;
      paint();
      st.raf = requestAnimationFrame(loop);
    } else {
      clearSleep();
      if (st.raf) {
        cancelAnimationFrame(st.raf);
        st.raf = 0;
      }
      if (!motion) {
        // Settle cleanly into a calm resting pose when Motion is turned off.
        if (st.step.type === "walk") st.place = currentPlace();
        if (st.step.type === "jump" && st.elapsed > st.step.duration * 0.5) st.place = st.step.to;
        st.gazeX = 0;
        st.gazeY = 0;
        if (st.step.type !== "pet") setStep(pause(1, 20000, st.place));
      }
      paint();
    }

    return () => {
      st.wake = () => {};
      clearSleep();
      if (st.raf) {
        cancelAnimationFrame(st.raf);
        st.raf = 0;
      }
    };
  }, [ambient, motion]);

  // Clear all pending heart/pet timers on unmount.
  useEffect(() => {
    const timers = heartTimers.current;
    const st = engine.current;
    return () => {
      for (const timer of timers) clearTimeout(timer);
      timers.clear();
      if (st.petTimer !== null) {
        clearTimeout(st.petTimer);
        st.petTimer = null;
      }
    };
  }, []);

  // Repaint on layout/resize/light changes.
  const layoutKey = `${width}:${height}:${scene}:${bottomReserve}:${parentBox?.left ?? ""}:${parentBox?.top ?? ""}:${parentBox?.width ?? ""}:${parentBox?.height ?? ""}:${dusk ? 1 : 0}`;
  useEffect(() => {
    void layoutKey;
    engine.current.drawKey = "";
    engine.current.paint();
  }, [layoutKey]);

  // Gentle delayed stroll after switching maps / focus collections.
  useEffect(() => {
    const st = engine.current;
    if (st.initializedFocus === focus) return;
    if (st.petTimer !== null) {
      clearTimeout(st.petTimer);
      st.petTimer = null;
    }
    // Wake and consume any prior idle sleep BEFORE replacing `st.step` and
    // resetting `st.elapsed = 0`, so old sleep time cannot expire the new pose.
    st.wake();
    const firstMount = st.initializedFocus === null;
    st.initializedFocus = focus;
    const hasRock = envRef.current.hasParentRock;
    const startOnBranch = !firstMount && motionRef.current;
    const side = startOnBranch
      ? scene === "bridge"
        ? BRANCH_MAX_T - 0.04
        : BRANCH_MIN_T + 0.05
      : null;
    st.place = side;
    const restPose = scene === "falls" ? 5 : scene === "bend" ? 1 : 0;
    if (firstMount || !motionRef.current) {
      st.step = { type: "pose", pose: restPose, duration: rand(14000, 24000), from: side };
      st.future = [];
    } else {
      const fromT = side ?? BRANCH_MAX_T - 0.04;
      const target = fromT > 0.5 ? BRANCH_MIN_T + 0.05 : BRANCH_MAX_T - 0.04;
      const m = walkMetrics(fromT, target, envRef.current);
      st.step = { type: "pose", pose: restPose, duration: rand(4500, 8000), from: side };
      st.future = hasRock
        ? [
            { type: "walk", from: fromT, to: target, duration: m.duration, cycles: m.cycles },
            { type: "pose", pose: 1, duration: rand(12000, 22000), from: target },
            { type: "jump", from: target, to: null, duration: JUMP_DURATION_MS },
            { type: "pose", pose: 4, duration: rand(18000, 32000), from: null },
          ]
        : [
            { type: "walk", from: fromT, to: target, duration: m.duration, cycles: m.cycles },
            { type: "pose", pose: 1, duration: rand(12000, 22000), from: target },
            { type: "pose", pose: 4, duration: rand(18000, 32000), from: target },
          ];
    }
    st.elapsed = 0;
    st.drawKey = "";
    st.paint();
  }, [focus, scene]);

  // Passive window mouse gaze tracking, coalesced to one layout read per animation frame.
  useEffect(() => {
    let moveFrame = 0;
    let pending: { x: number; y: number } | null = null;
    const flushMove = () => {
      moveFrame = 0;
      const pos = pending;
      pending = null;
      if (pos === null || ambientRef.current !== "running") return;
      const cat = catRef.current;
      if (cat === null) return;
      const r = cat.getBoundingClientRect();
      if (r.width === 0 || r.height === 0) return;
      engine.current.aimX = clamp((pos.x - r.left - r.width * 0.5) / (r.width * 4), -1, 1);
      engine.current.aimY = clamp((pos.y - r.top - r.height * 0.25) / (r.height * 4), -1, 1);
      engine.current.wake();
    };
    const onMove = (ev: PointerEvent) => {
      if (ambientRef.current !== "running" || ev.pointerType !== "mouse") return;
      pending = { x: ev.clientX, y: ev.clientY };
      if (moveFrame === 0) moveFrame = requestAnimationFrame(flushMove);
    };
    const onLeave = () => {
      pending = null;
      cancelAnimationFrame(moveFrame);
      moveFrame = 0;
      engine.current.aimX = 0;
      engine.current.aimY = 0;
      engine.current.wake();
    };
    window.addEventListener("pointermove", onMove, { passive: true });
    window.addEventListener("pointerleave", onLeave);
    return () => {
      cancelAnimationFrame(moveFrame);
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerleave", onLeave);
    };
  }, []);

  const onPointerDown = (ev: ReactPointerEvent<HTMLDivElement>) => {
    if (ev.button !== 0) return;
    ev.stopPropagation();
    ev.currentTarget.setPointerCapture?.(ev.pointerId);
    engine.current.wake();
    engine.current.patting = engine.current.step.type !== "jump";
    engine.current.pet();
  };
  const onPointerMove = (ev: ReactPointerEvent<HTMLDivElement>) => {
    if (
      engine.current.patting &&
      ev.buttons === 1 &&
      performance.now() - engine.current.lastPat > 460
    ) {
      engine.current.pet();
    }
  };
  const endPat = () => {
    engine.current.patting = false;
  };

  return (
    <>
      <div ref={footRef} className="journey-spike-shadow" />
      <canvas
        ref={birdRef}
        className="journey-spike-birds"
        width={Math.max(1, Math.round(width))}
        height={Math.max(1, Math.round(height))}
      />
      {/* biome-ignore lint/a11y/noStaticElementInteractions: Spike is a decorative easter egg (aria-hidden, out of tab order). */}
      {/* biome-ignore lint/a11y/useKeyWithClickEvents: Spike is pointer-pettable only and intentionally out of keyboard tab order. */}
      <div
        ref={catRef}
        className="journey-spike"
        data-pose="poses-1"
        data-action="pose"
        title="Spike — click to pet"
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={endPat}
        onPointerCancel={endPat}
        onLostPointerCapture={endPat}
        onClick={(ev) => {
          ev.stopPropagation();
          if (ev.detail === 0) engine.current.pet();
        }}
        onDoubleClick={(ev) => ev.stopPropagation()}
      >
        <canvas
          ref={furRef}
          className="journey-spike-fur"
          width={CANVAS_W * CANVAS_DPR}
          height={CANVAS_H * CANVAS_DPR}
          style={{ width: `${CANVAS_W}px`, height: `${CANVAS_H}px` }}
        />
      </div>
      <div className="journey-spike-hearts">
        {hearts.map((h) => (
          <span
            key={h.id}
            className="journey-spike-heart"
            style={{ left: `${h.x}px`, top: `${h.y}px` }}
          >
            <svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
              <path
                fill="var(--river-edge-links-to)"
                stroke="var(--journey-ink)"
                strokeWidth="1.4"
                d="M12 21C8 17 2 13 2 8Q2 2 8 3Q11 3 12 7Q14 3 17 3Q23 3 22 9C21 14 16 17 12 21Z"
              />
            </svg>
          </span>
        ))}
      </div>
    </>
  );
}
