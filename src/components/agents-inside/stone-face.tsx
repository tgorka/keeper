/**
 * T3 Code's client on the map's large stone (D-122): keeper's bar, and under it the slot the shell lays the
 * client over. The map loads it once the person stands there (`PlaceFace.draw`) and gives it what the
 * conversation leads to; the first of those stand on the bank, and all of them in the list behind `n links`,
 * which takes the client's place while it is open. Pull requests ask for inline confirmation over the slot
 * before opening GitHub in the browser.
 */
import { openUrl } from "@tauri-apps/plugin-opener";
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
import { logFailure, sayFailure } from "@/lib/failure";
import {
  canonicalGitHubPullUrl,
  lookupPendingPull,
  type PendingPull,
  registerPullConfirm,
  usePendingPullsVersion,
} from "@/lib/places/conversation-neighbours";
import { keptPlaces } from "@/lib/places/kept";
import { COMPANION_PLACE_ID } from "@/lib/places/requested-place";
import { LEAST_VIEW } from "@/lib/places/stone-room";
import { companionStore, useCompanion } from "@/lib/stores/companion";
import {
  companionInsideStore,
  detachCompanion,
  inView,
  standAgain,
  standOnStone,
  stoneAnew,
  useCompanionInside,
} from "@/lib/stores/companion-inside";
import { syncErrorMessage } from "@/lib/stores/sync";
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

const hasAccessNow = (): boolean => {
  const { on, status } = companionStore.getState();
  const reason = status?.reason ?? null;
  return on !== false && reason !== "off" && reason !== "not_connected" && reason !== "revoked";
};

function openErrorSentence(raw: unknown): string {
  if (typeof raw === "string" && raw.trim() !== "") return raw.trim();
  return syncErrorMessage(raw, "This pull request could not be opened in your browser.");
}

/** Every neighbour, by the keys of a list; Escape and its first line lead back to the conversation. */
function Links({
  links,
  note,
  hidden,
  Glyph,
  onTarget,
  onBack,
}: Pick<DrawnFaceProps, "links" | "Glyph" | "onTarget"> & {
  note: string | null;
  hidden: boolean;
  onBack(): void;
}) {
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
    <div ref={list} className="stone-links" data-over-view="" hidden={hidden} onKeyDown={onKeyDown}>
      <button type="button" className="stone-link stone-link-back" onClick={onBack}>
        <ArrowLeft aria-hidden="true" />
        Back to conversation
      </button>
      <ul aria-label="What this conversation leads to">
        {links.map((link: PlaceLink) => (
          <li key={link.id}>
            <button
              type="button"
              className="stone-link"
              data-stone-link={link.id}
              onClick={() => onTarget(link.target)}
            >
              <Glyph icon={link.icon} className="stone-link-icon" />
              <span className="stone-link-verb">{link.verb}</span>{" "}
              <span className="stone-link-title" dir="auto">
                {link.title}
              </span>{" "}
              {link.detail && (
                <span className="stone-link-detail" dir="auto">
                  {link.detail}
                </span>
              )}
            </button>
          </li>
        ))}
      </ul>
      {note !== null && (
        <p className="stone-links-note" role="status">
          {note}
        </p>
      )}
    </div>
  );
}

interface ConfirmingPull {
  pull: PendingPull;
  wasListing: boolean;
  invoker: HTMLElement | null;
  refusal: string | null;
  opening: boolean;
}

/** Inline pull-request confirmation over the hidden client slot, with Cancel focused first. */
function PullConfirm({
  pull,
  refusal,
  opening,
  onCancel,
  onConfirm,
}: {
  pull: PendingPull;
  refusal: string | null;
  opening: boolean;
  onCancel(): void;
  onConfirm(): void;
}) {
  const titleId = useId();
  const cancelRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    cancelRef.current?.focus({ preventScroll: true });
  }, []);
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (
      event.key !== "Escape" ||
      event.ctrlKey ||
      event.metaKey ||
      event.altKey ||
      event.nativeEvent.isComposing
    ) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    onCancel();
  };
  return (
    <div
      role="dialog"
      aria-labelledby={titleId}
      className="stone-confirm"
      data-over-view=""
      onKeyDown={onKeyDown}
    >
      <div className="stone-confirm-card">
        <h4 id={titleId} className="stone-confirm-title">
          Open pull request in browser?
        </h4>
        <p className="stone-confirm-url" dir="ltr">
          {pull.url}
        </p>
        <p className="stone-confirm-note">
          This opens GitHub in your default browser outside keeper.
        </p>
        {refusal !== null && (
          <p className="stone-confirm-refusal" role="alert">
            {refusal}
          </p>
        )}
        <div className="stone-confirm-acts">
          <button ref={cancelRef} type="button" className="stone-confirm-cancel" onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            className="stone-confirm-open"
            disabled={opening}
            aria-busy={opening || undefined}
            onClick={onConfirm}
          >
            {opening ? "Opening…" : "Open in browser"}
          </button>
        </div>
      </div>
    </div>
  );
}

const companionFlag = () =>
  keptPlaces.doc
    .get()
    ?.pins.some((pin) => pin?.kind === "place" && pin.id === COMPANION_PLACE_ID) === true;

export function StoneFace({ title, links, note, Glyph, onTarget, kept, onKept }: DrawnFaceProps) {
  const hint = useId();
  const [listing, setListing] = useState(false);
  const [confirming, setConfirming] = useState<ConfirmingPull | null>(null);
  const slot = useRef<CompanionSlotHandle>(null);
  const slotHost = useRef<HTMLDivElement>(null);
  const bar = useRef<HTMLElement>(null);
  const name = useRef<HTMLHeadingElement>(null);
  const count = useRef<HTMLButtonElement>(null);
  const mounted = useRef(true);
  const restoreRef = useRef<{
    wasListing: boolean;
    invoker: HTMLElement | null;
    linkId: string;
  } | null>(null);

  useLayoutEffect(standOnStone, []);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  // A step back brings the conversation that stood there, wherever T3 went since. Asked for once: from
  // then on what stands is what is kept.
  const [again] = useState(() => (stoneAnew() ? null : kept));
  const asks = useRef(again);
  const vm = useCompanionInside((s) => s.vm);
  const opening = useCompanionInside((s) => s.opening);
  const on = useCompanion((s) => s.on);
  const reason = useCompanion((s) => s.status?.reason ?? null);
  const access =
    on !== false && reason !== "off" && reason !== "not_connected" && reason !== "revoked";
  const pullsVersion = usePendingPullsVersion();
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

  // Keep fresh refs so the mounted pull confirmation handler stays registered without gaps.
  const linksRef = useRef(links);
  linksRef.current = links;
  const listingRef = useRef(listing);
  listingRef.current = listing;
  const vmRef = useRef(vm);
  vmRef.current = vm;
  const accessRef = useRef(access);
  accessRef.current = access;
  const confirmingRef = useRef(confirming);
  confirmingRef.current = confirming;

  const onRequestConfirm = useCallback((linkId: string) => {
    if (!accessRef.current) return;
    if (!linksRef.current.some((one) => one.id === linkId)) return;
    const pull = lookupPendingPull(linkId);
    if (pull === null) return;
    const nowVm = vmRef.current;
    if (nowVm.place !== "inside" || nowVm.state === "none") return;
    if (nowVm.threadId !== pull.threadId) return;
    if (nowVm.environmentId !== null && nowVm.environmentId !== pull.environmentId) return;
    const canonical = canonicalGitHubPullUrl(pull.repository, pull.number);
    if (canonical === null || canonical !== pull.url) return;
    const active = document.activeElement;
    const invoker = active instanceof HTMLElement && active !== document.body ? active : null;
    restoreRef.current = null;
    setConfirming({
      pull,
      wasListing: listingRef.current,
      invoker,
      refusal: null,
      opening: false,
    });
  }, []);

  useEffect(() => registerPullConfirm(onRequestConfirm), [onRequestConfirm]);

  // Clear pending PR confirmation automatically when thread, environment, access, links, or pulls change.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `pullsVersion` signals in-memory pull map updates.
  useEffect(() => {
    if (confirming === null) return;
    const { pull } = confirming;
    const stillValid =
      there &&
      access &&
      threadId === pull.threadId &&
      (environmentId === null || environmentId === pull.environmentId) &&
      links.some((one) => one.id === pull.linkId) &&
      lookupPendingPull(pull.linkId)?.url === pull.url;
    if (!stillValid) {
      restoreRef.current = null;
      setConfirming(null);
    }
  }, [confirming, there, access, threadId, environmentId, links, pullsVersion]);

  const cancelConfirm = useCallback(() => {
    const current = confirmingRef.current;
    if (current === null) return;
    restoreRef.current = {
      wasListing: current.wasListing,
      invoker: current.invoker,
      linkId: current.pull.linkId,
    };
    setConfirming(null);
  }, []);

  const onConfirmOpen = useCallback(() => {
    const current = confirmingRef.current;
    if (current === null || current.opening) return;
    const { pull } = current;
    const nowVm = companionInsideStore.getState().vm;
    const latest = lookupPendingPull(pull.linkId);
    const canonical =
      latest === null ? null : canonicalGitHubPullUrl(latest.repository, latest.number);
    const valid =
      hasAccessNow() &&
      nowVm.place === "inside" &&
      nowVm.state !== "none" &&
      nowVm.threadId === pull.threadId &&
      (nowVm.environmentId === null || nowVm.environmentId === pull.environmentId) &&
      linksRef.current.some((one) => one.id === pull.linkId) &&
      latest !== null &&
      latest.environmentId === pull.environmentId &&
      latest.threadId === pull.threadId &&
      latest.repository === pull.repository &&
      latest.number === pull.number &&
      canonical !== null &&
      canonical === latest.url &&
      canonical === pull.url;
    if (!valid || canonical === null) {
      restoreRef.current = null;
      setConfirming(null);
      return;
    }
    setConfirming((prev) =>
      prev !== null && prev.pull.linkId === pull.linkId
        ? { ...prev, opening: true, refusal: null }
        : prev,
    );
    void openUrl(canonical).then(
      () => {
        if (!mounted.current) return;
        const still = confirmingRef.current;
        if (still === null || still.pull.linkId !== pull.linkId) return;
        restoreRef.current = {
          wasListing: still.wasListing,
          invoker: still.invoker,
          linkId: still.pull.linkId,
        };
        setConfirming(null);
      },
      (raw: unknown) => {
        logFailure("stone.pull.open")(raw);
        if (!mounted.current) return;
        const sentence = openErrorSentence(raw);
        setConfirming((prev) =>
          prev !== null && prev.pull.linkId === pull.linkId
            ? { ...prev, opening: false, refusal: sentence }
            : prev,
        );
      },
    );
  }, []);

  // Restore focus to the invoking control once confirmation closes.
  useLayoutEffect(() => {
    if (confirming !== null || restoreRef.current === null) return;
    const { wasListing, invoker, linkId } = restoreRef.current;
    restoreRef.current = null;
    if (invoker?.isConnected) {
      invoker.focus({ preventScroll: true });
      return;
    }
    const escaped = typeof CSS !== "undefined" && CSS.escape ? CSS.escape(linkId) : linkId;
    if (wasListing) {
      const linkBtn =
        slotHost.current?.querySelector<HTMLElement>(`[data-stone-link="${escaped}"]`) ??
        count.current;
      linkBtn?.focus({ preventScroll: true });
      return;
    }
    const bankBtn = document.querySelector<HTMLElement>(`[data-place-link="${escaped}"]`);
    (bankBtn ?? name.current)?.focus({ preventScroll: true });
  }, [confirming]);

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

  const noteText = note?.trim() ? note.trim() : null;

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
        {noteText !== null && !listing && (
          <p className="stone-note" role="status" title={noteText}>
            {noteText}
          </p>
        )}
        {links.length > 0 && (
          <button
            ref={count}
            type="button"
            aria-expanded={listing}
            className={cn(BAR_BUTTON, "stone-count")}
            onClick={() => {
              if (confirming !== null) {
                restoreRef.current = null;
                setConfirming(null);
              }
              setListing(!listing);
            }}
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
      <div ref={slotHost} className="stone-slot">
        <CompanionSlot
          ref={slot}
          brings={false}
          taken={listing || confirming !== null}
          least={LEAST_VIEW}
        />
        {listing && (
          <Links
            links={links}
            note={noteText}
            hidden={confirming !== null}
            Glyph={Glyph}
            onTarget={onTarget}
            onBack={toConversation}
          />
        )}
        {confirming !== null && (
          <PullConfirm
            pull={confirming.pull}
            refusal={confirming.refusal}
            opening={confirming.opening}
            onCancel={cancelConfirm}
            onConfirm={onConfirmOpen}
          />
        )}
      </div>
    </>
  );
}
