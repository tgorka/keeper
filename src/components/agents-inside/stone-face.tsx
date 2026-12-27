/**
 * T3 Code's client on the map's large stone (D-122): keeper's bar, and under it the slot the shell lays the
 * client over. The map loads it once the person stands there (`PlaceFace.draw`) and gives it what the
 * conversation leads to; the first of those stand on the bank, and all of them in the list behind `n links`,
 * which takes the client's place while it is open.
 */
import { ArrowLeft, Link2 } from "lucide-react";
import {
  type KeyboardEvent,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { toast } from "sonner";
import type {
  DrawnFaceProps,
  PlaceLink,
  ThreadAt,
} from "@/components/graph-journey/places/contract";
import { underDialog } from "@/lib/chord";
import { sayFailure } from "@/lib/failure";
import { keptPlaces } from "@/lib/places/kept";
import { COMPANION_PLACE_ID } from "@/lib/places/requested-place";
import { LEAST_VIEW } from "@/lib/places/stone-room";
import {
  companionInsideStore,
  detachCompanion,
  inView,
  standAgain,
  standOnStone,
  stoneAnew,
  useCompanionInside,
} from "@/lib/stores/companion-inside";
import { cn } from "@/lib/utils";
import { CompanionSlot, type CompanionSlotHandle } from "./companion-slot";
import { BAR_BUTTON, CompanionWays, NOT_DETACHED } from "./companion-ways";
import { goRound, RAIL, type Region } from "./regions";
import { OUT_OF_REACH } from "./slot";
import "./stone-face.css";

const detach = () =>
  void detachCompanion().then(
    (opened) => opened || toast(NOT_DETACHED),
    sayFailure("companion.detach", NOT_DETACHED),
  );

const same = (a: ThreadAt, { threadId, environmentId }: ThreadAt) =>
  a.threadId === threadId &&
  (a.environmentId === null || environmentId === null || a.environmentId === environmentId);

const linksWords = (count: number) => `${count} ${count === 1 ? "link" : "links"}`;

/** Every neighbour, by the keys of a list; Escape and its first line lead back to the conversation. */
function Links({
  links,
  Glyph,
  onTarget,
  onBack,
}: Pick<DrawnFaceProps, "links" | "Glyph" | "onTarget"> & { onBack(): void }) {
  const list = useRef<HTMLDivElement>(null);
  useEffect(() => list.current?.querySelector("button")?.focus({ preventScroll: true }), []);
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const { key, ctrlKey, metaKey, altKey } = event;
    if (ctrlKey || metaKey || altKey || event.nativeEvent.isComposing) return;
    const all = [...(list.current?.querySelectorAll("button") ?? [])];
    const at = all.indexOf(document.activeElement as HTMLButtonElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: all.length - 1 }[key];
    if (to === undefined && key !== "Escape") return;
    // The map has other plans for these.
    event.preventDefault();
    event.stopPropagation();
    if (to === undefined) onBack();
    else all[to]?.focus();
  };
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the keys are its buttons'; it only hears them.
    <div ref={list} className="stone-links" data-over-view="" onKeyDown={onKeyDown}>
      <button type="button" className="stone-link stone-link-back" onClick={onBack}>
        <ArrowLeft aria-hidden="true" />
        Back to conversation
      </button>
      <ul aria-label="What this conversation leads to">
        {links.map((link: PlaceLink) => (
          <li key={link.id}>
            <button type="button" className="stone-link" onClick={() => onTarget(link.target)}>
              <Glyph icon={link.icon} className="stone-link-icon" />
              <span className="stone-link-verb">{link.verb}</span>{" "}
              <span className="stone-link-title" dir="auto">
                {link.title}
              </span>{" "}
              {link.detail && <span className="stone-link-detail">{link.detail}</span>}
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}

const companionFlag = () =>
  keptPlaces.doc
    .get()
    ?.pins.some((pin) => pin?.kind === "place" && pin.id === COMPANION_PLACE_ID) === true;

export function StoneFace({ title, links, Glyph, onTarget, kept, onKept }: DrawnFaceProps) {
  const hint = useId();
  const [listing, setListing] = useState(false);
  const slot = useRef<CompanionSlotHandle>(null);
  const bar = useRef<HTMLElement>(null);
  const name = useRef<HTMLHeadingElement>(null);
  const count = useRef<HTMLButtonElement>(null);

  useLayoutEffect(standOnStone, []);

  // A step back brings the conversation that stood there, wherever T3 went since. Asked for once: from
  // then on what stands is what is kept.
  const [again] = useState(() => (stoneAnew() ? null : kept));
  const asks = useRef(again);
  const vm = useCompanionInside((s) => s.vm);
  const opening = useCompanionInside((s) => s.opening);
  const { threadId, environmentId } = vm;
  // In its own window it is not here: a step back takes it from nobody.
  const there = vm.state !== "none" && vm.place === "inside";
  useEffect(() => {
    // Until the view is there nobody knows what stands in it.
    if (!there) return;
    const wanted = asks.current;
    asks.current = null;
    const { vm: now, opening } = companionInsideStore.getState();
    if (wanted === null || opening !== null) return;
    if (now.threadId !== null && same(wanted, { ...now, threadId: now.threadId })) return;
    const { threadId, environmentId } = wanted;
    inView(standAgain({ threadId, ...(environmentId === null ? {} : { environmentId }) }));
  }, [there]);
  const keep = useRef(onKept);
  keep.current = onKept;
  // biome-ignore lint/correctness/useExhaustiveDependencies: once it is there, or was refused.
  useEffect(() => {
    // What is on its way is not there yet, and what it takes the place of is not kept again.
    // Asked of the store: the effect before this one may have sent it on its way just now.
    if (!there || companionInsideStore.getState().opening !== null) return;
    // One the person has just begun is none yet: nothing takes its place when they come back to it.
    keep.current(threadId === null ? null : { threadId, environmentId });
  }, [there, threadId, environmentId, opening]);

  // Its own flag it has none: Companion's brings it back, where that stands.
  const flag = useSyncExternalStore(keptPlaces.doc.subscribe, companionFlag);

  // Nothing leads anywhere any more: there is no list of it.
  if (listing && links.length === 0) setListing(false);
  const toConversation = useCallback(() => {
    setListing(false);
    count.current?.focus();
  }, []);

  const regions = useRef<readonly Region[]>([
    RAIL,
    {
      holds: () => bar.current?.contains(document.activeElement) === true,
      enter: () => {
        name.current?.focus({ preventScroll: true });
        return true;
      },
    },
    {
      holds: () => slot.current?.holds() === true,
      enter: () => slot.current?.enter() === true,
    },
  ]).current;
  // Out of the client by either key: the bar is what is keeper's here, and Escape goes on to the map.
  const left = useCompanionInside((s) => s.left);
  const heard = useRef(left);
  useEffect(() => {
    if (left !== heard.current && left !== null) regions[1].enter();
    heard.current = left;
  }, [left, regions]);
  useEffect(() => {
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      const { key, shiftKey, altKey, ctrlKey, metaKey, repeat, isComposing } = event;
      if (key !== "F6" || altKey || ctrlKey || metaKey || isComposing) return;
      if (event.defaultPrevented || underDialog()) return;
      // Under the unfolded search or an open file nothing of the stone is in reach.
      if (bar.current?.closest(OUT_OF_REACH) != null) return;
      event.preventDefault();
      if (repeat) return;
      // From elsewhere on the map the bar is the nearest, and the menu the other way.
      const at = regions.findIndex(({ holds }) => holds());
      goRound(regions, shiftKey, at >= 0 ? at : shiftKey ? 1 : 0);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [regions]);

  return (
    <>
      <header ref={bar} data-slot="stone-bar" className="companion-bar stone-bar">
        <h3
          ref={name}
          className="stone-title"
          title={title}
          dir="auto"
          tabIndex={-1}
          data-focus-home=""
          aria-describedby={hint}
        >
          {title}
        </h3>
        <p
          id={hint}
          className="stone-hint"
          title="F6 goes into the conversation and out of it, Escape to the map"
        >
          Esc: map · F6: back
        </p>
        {links.length > 0 && (
          <button
            ref={count}
            type="button"
            aria-expanded={listing}
            className={cn(BAR_BUTTON, "stone-count")}
            onClick={() => setListing(!listing)}
          >
            <Link2 aria-hidden="true" />
            {linksWords(links.length)}
          </button>
        )}
        <button
          type="button"
          data-slot="stone-away"
          title={`Put away: the map under it. ${flag ? "Companion" : "Shift+F11"} brings it back.`}
          className={BAR_BUTTON}
          onClick={() => onTarget({ to: "under" })}
        >
          Put away
        </button>
        <CompanionWays full={false} onDetach={detach} />
      </header>
      <div className="stone-slot">
        <CompanionSlot ref={slot} brings={false} taken={listing} least={LEAST_VIEW} />
        {listing && (
          <Links links={links} Glyph={Glyph} onTarget={onTarget} onBack={toConversation} />
        )}
      </div>
    </>
  );
}
