/**
 * The places' own parts over the real art, without the map (epic-journey-places). A bench for the
 * stories that draw them: `bun run dev`, then `/dev/places-study.html?stone=messages&scene=bridge`.
 * `stone` names a place of the fixture (`none`: flags alone); `light` is `soft-shade`, `original` or
 * `dusk`; `still` turns Motion off. The real map is the app's own River view.
 *
 * `stone=companion` is the companion's own feed over `companion-fixture.ts`; `companion` names its
 * state (`on`, `down`, `readers`…) and `shelf` its shelf. `stone=people` is the People place over
 * `messenger/people-place.ts`. `stone=inbox` is the inbox over the two drives of
 * `river-inbox-fixture.ts`, where `File` and `Undo` do their work; `away` names one that is not reached,
 * and `asks` shows the question of a place.
 */
import "@/index.css";
import "@/components/graph-journey/river.css";
import "@/components/graph-journey/river-controls.css";
import "@/components/graph-journey/places/places.css";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import type { Light } from "@/components/graph-journey/ambience.ts";
import { LightOverlay } from "@/components/graph-journey/ambience.tsx";
import { artSources } from "@/components/graph-journey/art";
import { LANDSCAPES, type LandscapeId } from "@/components/graph-journey/layout";
import { type Flag, PinButton, PlaceFlags } from "@/components/graph-journey/places/flags";
import { PlaceBank, PlaceStone } from "@/components/graph-journey/places/place-stone";
import { placesLayout } from "@/components/graph-journey/places/slots";
import { VisitControls } from "@/components/graph-journey/places/visit-controls";
import type { CoreClient } from "@/lib/core";
import { type FiledItem, fileItem, undoFiling } from "@/lib/drive-filing";
import { type Inbox, type InboxItem, readInbox, workOn } from "@/lib/drive-inbox";
import type { CompanionStatusVm } from "@/lib/ipc/gen/CompanionStatusVm";
import type { Shelf } from "@/lib/ipc/gen/Shelf";
import type { ThreadsPageVm } from "@/lib/ipc/gen/ThreadsPageVm";
import { companionVm } from "@/lib/places/companion";
import { type FilingState, type InboxRead, inboxVm } from "@/lib/places/inbox";
import { companionFake } from "./companion-fixture";
import { usePeoplePlace } from "./messenger/people-place";
import { RIVER_DOMAIN, TEAM_DOMAIN } from "./river-fixture";
import { inboxAnswer, shapeInbox } from "./river-inbox-fixture";
import { placesFixture } from "./river-places-fixture";

const params = new URLSearchParams(window.location.search);
const scene = (params.get("scene") ?? "bend") as LandscapeId;
const light = (params.get("light") ?? "soft-shade") as Light;
const stoneId = params.get("stone") ?? "messages";
const motion = !params.has("still");

const companion = companionFake(params.get("companion") ?? "on");
type Pages = Record<Shelf, ThreadsPageVm>;

/** Companion as its feed makes it, from the shelves of the fixture. */
function useCompanionPlace() {
  const [shelf, setShelf] = useState((params.get("shelf") ?? "active") as Shelf);
  const [read, setRead] = useState<{ status: CompanionStatusVm; pages: Pages } | null>(null);
  const [asked, setAsked] = useState(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `asked` is the ask to read again.
  useEffect(() => {
    const page = (one: Shelf) =>
      companion.call("companion.threads", { shelf: one }) as Promise<ThreadsPageVm>;
    void (async () => {
      const [active, settled, archived] = [
        await page("active"),
        await page("settled"),
        await page("archived"),
      ];
      const status = (await companion.call("companion.status", {})) as CompanionStatusVm;
      setRead({ status, pages: { active, settled, archived } });
    })();
  }, [asked]);
  if (read === null) return null;
  const done = async () => null;
  return companionVm({
    on: true,
    status: read.status,
    active: read.pages.active,
    shelf,
    other: { shelf, page: read.pages[shelf], failed: null },
    archived: read.pages.archived.counts.archived,
    acting: [],
    folders: [],
    messages: "3 unread",
    nowMs: Date.now(),
    go: {
      open: () => {},
      start: done,
      async organize(row, change) {
        await companion.call("companion.organize", { threadId: row.id, change });
        setAsked((n) => n + 1);
        return null;
      },
      async save(threadId) {
        await companion.call("companion.save", { threadId });
        setAsked((n) => n + 1);
        return null;
      },
      file: done,
      shelf: setShelf,
      more: done,
      settings: () => null,
    },
  });
}

const drives = {
  call: async (operation: string, input: unknown) => inboxAnswer(operation, input),
} as unknown as CoreClient;
shapeInbox();

/** The inbox as its feed makes it, over the two drives of the fixture. */
function useInboxPlace() {
  const [read, setRead] = useState<InboxRead[] | null>(null);
  const [asked, setAsked] = useState(0);
  const [filed, setFiled] = useState<FiledItem[]>([]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `asked` is the ask to read again.
  useEffect(() => {
    const at = [
      { ...RIVER_DOMAIN, node: "m-inbox" },
      { ...TEAM_DOMAIN, node: "mt-inbox" },
    ];
    const one = async (drive: (typeof at)[number]): Promise<InboxRead> => {
      if (params.get("away") === drive.domain) return { at: drive, held: null, failed: true };
      return { at: drive, held: await readInbox(drives, drive, drive.node), failed: false };
    };
    void Promise.all(at.map(one)).then(setRead);
  }, [asked]);
  if (read === null) return null;
  const again = () => setAsked((n) => n + 1);
  const held = read[0].held;
  const nothing = () => null;
  const filing: FilingState = {
    filed,
    ask:
      params.has("asks") && held !== null
        ? {
            kind: "place",
            inbox: held.inbox,
            item: held.items[0],
            words: "jo",
            found: [{ nodeId: "m-journal", title: "journal", within: "wiki" }],
            chosen: null,
          }
        : null,
    do: {
      async file(inbox, item) {
        if (item.target === null) return "The map asks where it goes.";
        const came = await fileItem(drives, inbox, item, item.target);
        if (came.kind === "filed") setFiled((was) => [came.item, ...was]);
        again();
        return null;
      },
      async undo(item) {
        const { said } = await undoFiling(drives, item);
        setFiled((was) => was.filter((one) => one !== item));
        again();
        return said;
      },
      elsewhere: nothing,
      words: nothing,
      choose: nothing,
      name: nothing,
      cancel: nothing,
      answer: async () => null,
      finish: async () => null,
      follow: async () => null,
    },
  };
  const work = async (inbox: Inbox, item: InboxItem) => {
    const said = await workOn(drives, inbox, item);
    again();
    return said;
  };
  return inboxVm(read, work, filing);
}

function Study() {
  const own = useCompanionPlace();
  const inbox = useInboxPlace();
  const people = usePeoplePlace();
  const [recordings, messages, ...others] = placesFixture();
  const places = [
    recordings,
    messages,
    ...[own, people, inbox].filter((place) => place !== null),
    ...others,
  ];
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
