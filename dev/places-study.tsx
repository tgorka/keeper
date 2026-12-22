/**
 * The places' own parts over the real art, without the map (epic-journey-places). A bench for the
 * stories that draw them: `bun run dev`, then `/dev/places-study.html?stone=messages&scene=bridge`.
 * `stone` names a place of the fixture (`none`: flags alone); `light` is `soft-shade`, `original` or
 * `dusk`; `still` turns Motion off. The real map is the app's own River view.
 */
import "@/index.css";
import "@/components/graph-journey/river.css";
import "@/components/graph-journey/river-controls.css";
import "@/components/graph-journey/places/places.css";
import { useLayoutEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import type { Light } from "@/components/graph-journey/ambience.ts";
import { LightOverlay } from "@/components/graph-journey/ambience.tsx";
import { artSources } from "@/components/graph-journey/art";
import { LANDSCAPES, type LandscapeId } from "@/components/graph-journey/layout";
import { type Flag, PinButton, PlaceFlags } from "@/components/graph-journey/places/flags";
import { PlaceBank, PlaceStone } from "@/components/graph-journey/places/place-stone";
import { placesLayout } from "@/components/graph-journey/places/slots";
import { VisitControls } from "@/components/graph-journey/places/visit-controls";
import { placesFixture } from "./river-places-fixture";

const params = new URLSearchParams(window.location.search);
const scene = (params.get("scene") ?? "bend") as LandscapeId;
const light = (params.get("light") ?? "soft-shade") as Light;
const stoneId = params.get("stone") ?? "messages";
const motion = !params.has("still");

function Study() {
  const places = placesFixture();
  const shown = places.find((place) => place.id === stoneId);
  const map = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  const [onlyFresh, setOnlyFresh] = useState(params.has("fresh"));
  useLayoutEffect(() => {
    const el = map.current;
    if (el === null) return;
    const read = () => setSize({ width: el.clientWidth, height: el.clientHeight });
    read();
    const observer = new ResizeObserver(read);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  const flags: (Flag | null)[] = [
    ...places.slice(0, 4).map((place, slot) => ({
      slot,
      key: place.id,
      title: place.title,
      icon: place.icon,
      cloth: place.cloth,
      reading: place.reading,
      here: place.id === stoneId,
      away: null,
    })),
    {
      slot: 4,
      key: "harbor",
      title: "harbor",
      icon: "bookmark" as const,
      cloth: "jade" as const,
      reading: { tone: "fresh" as const, text: "2 new", icon: "search" as const, onlyFresh: true },
      here: false,
      away: null,
    },
  ];
  const landscape = LANDSCAPES[scene];
  const { flags: boxes, room } = placesLayout({
    ...size,
    filled: flags.map((flag) => flag !== null),
    rightSlots: landscape.right.length,
    sources: false,
    bottomReserve: 0,
  });
  const sources = artSources(landscape.art);
  const river = room?.river ?? { top: size.height * 0.2, bottom: size.height * 0.86 };
  const width = size.width * 0.41;
  const right = room?.right ?? { top: size.height * 0.15, bottom: size.height * 0.9, slots: 4 };
  const links = shown?.face.links ?? [];
  const each = Math.min(size.height * 0.15, (right.bottom - right.top) / Math.max(1, links.length));
  return (
    <section
      className="journey-view"
      data-layout="journey"
      data-light={light}
      data-motion={motion ? "full" : "reduce"}
      style={{ height: "100vh", width: "100vw" }}
    >
      <div className="journey-body">
        <div className="journey-map-shell">
          <nav className="journey-map" aria-label="Study" ref={map}>
            <div className="journey-topline">
              <VisitControls back="Work" forward={null} onBack={() => {}} onForward={() => {}} />
            </div>
            <div className="journey-stage journey-backdrop" data-landscape={scene} aria-hidden>
              {sources !== null && (
                <picture className="journey-landscape">
                  <img src={sources.fallback} alt="" />
                </picture>
              )}
              <LightOverlay scene={scene} light={light} />
            </div>
            <div className="journey-stage journey-plane" data-landscape={scene}>
              {shown !== undefined && size.width > 0 && (
                <ul className="journey-stones" aria-label="Stones">
                  <PlaceStone
                    place={shown}
                    bounds={{
                      left: size.width * 0.47 - width / 2,
                      top: river.top,
                      width,
                      height: river.bottom - river.top,
                    }}
                    cutout={landscape.recordsCutout}
                    onlyFresh={onlyFresh}
                    onOnlyFresh={setOnlyFresh}
                    pin={<PinButton title={shown.title} pinned onToggle={() => {}} />}
                    returnedTo={null}
                    onRow={() => {}}
                    onTarget={() => {}}
                    driveOf={() => undefined}
                  />
                  <PlaceBank
                    links={links}
                    boxes={links.map((_, i) => ({
                      left: size.width * 0.76,
                      top: right.top + i * each,
                      width: size.width * 0.17,
                      height: each * 0.86,
                    }))}
                    onTarget={() => {}}
                    driveOf={() => undefined}
                  />
                </ul>
              )}
              <PlaceFlags
                flags={flags}
                boxes={boxes}
                motion={motion}
                onGo={() => {}}
                onReading={() => {}}
                onMenu={() => {}}
              />
            </div>
          </nav>
        </div>
      </div>
    </section>
  );
}

const root = document.getElementById("root");
if (root === null) throw new Error("no root");
createRoot(root).render(<Study />);
