/**
 * The line at the right of a bar: the one thing that needs the person, while it does (all-in-river E04-REQ-02).
 * The shell gives it to the map's bar and to that of a room in full screen, once the map has drawn.
 *
 * {@link NeedsLine} is the map's: it reads, and says to `lineStore` what there is. {@link RoomEnd} shows the
 * same. What is chosen, and in which words, is `needs-the-person.ts`.
 */
import "./needs-line.css";
import {
  ChevronDown,
  CirclePause,
  CloudOff,
  LogIn,
  Mic,
  ShieldAlert,
  TriangleAlert,
  VenetianMask,
  WifiOff,
} from "lucide-react";
import {
  type FocusEvent,
  type FocusEventHandler,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { toast } from "sonner";
import { useStore } from "zustand";
import { useAccountStatusShown } from "@/components/account/account-status-line";
import { formatElapsed } from "@/hooks/use-recording-session";
import { logFailure } from "@/lib/failure";
import { incognitoGetGlobal, syncNow } from "@/lib/ipc/client";
import { openSetting } from "@/lib/open-setting";
import { needing } from "@/lib/places/all-places";
import { useAllPlaces } from "@/lib/places/all-places-here";
import { goThere, openThing } from "@/lib/places/go-there";
import { type LineNow, lineStore } from "@/lib/places/line-now";
import { besideNeed, type Need, needName, needOf } from "@/lib/places/needs-the-person";
import { publishedStore, showAlso, THE_LINE } from "@/lib/places/published";
import { syncSignal, useSignal } from "@/lib/places/signals";
import { followPresses, meantForAnother } from "@/lib/presses";
import { OFFLINE_PILL_TEXT, useShellOffline } from "@/lib/stores/account-status";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { incognitoStore, useGlobalIncognito } from "@/lib/stores/incognito";

/** Below this much of map there is no room for the words beside Options. */
export const LINE_NEEDS_PX = 1_150;

const ICON = {
  recording: Mic,
  stands: TriangleAlert,
  // As the foot of the menu has them.
  "sign-in": LogIn,
  blocked: ShieldAlert,
  "account-offline": CloudOff,
  offline: WifiOff,
  sync: TriangleAlert,
  incognito: VenetianMask,
};
/** Not the map's own `Pause`: an icon both draw leaves its first load for a file of its own (`check:journey-chunks`). */
const iconOf = ({ what, clock }: Need) =>
  what === "recording" && clock?.sinceMs === null ? CirclePause : ICON[what];

/** Where it leads, in words. */
const WAY = {
  recording: "Go to Recordings",
  stands: "Go to Recordings",
  "sign-in": "Go to the account",
  blocked: "Go to the account",
  "account-offline": "Go to the account",
  offline: "Go to Chats and try again",
  sync: "Go to Sync",
  incognito: "Go to the switch",
};

function lead({ what }: Need): void {
  if (what === "incognito") openSetting("privacy", "incognito-global");
  else if (what === "sign-in" || what === "blocked" || what === "account-offline")
    openSetting("account");
  else if (what === "offline") {
    openThing("inbox");
    void syncNow().catch(logFailure("places.syncNow"));
  } else if (what === "sync") goThere({ place: "sync", view: "sync" });
  else goThere({ place: "recordings", view: "recordings" });
}

async function stop({ stop }: Need): Promise<void> {
  const refused = await stop?.run();
  if (refused) toast(refused, { id: "needs-line" });
}

/** The line of the map's bar, right before Options. */
export default function NeedsLine() {
  useEffect(() => showAlso([THE_LINE]), []);
  // Settings and the open chat keep it from here on; until one of them has asked, nobody knows it.
  useEffect(() => {
    void incognitoGetGlobal().then(
      (on) => incognitoStore.getState().applyGlobal(on),
      logFailure("places.incognito"),
    );
  }, []);
  const places = useStore(publishedStore, (s) => s.places);
  const recordings = places.find(({ id }) => id === "recordings");
  const sync = useSignal(syncSignal);
  const incognito = useGlobalIncognito();
  const account = useAccountStatusShown();
  const { state, sentence } = account ?? {};
  const noChats = useHiddenViews().includes("inbox");
  const chatsOffline = useShellOffline() && !noChats ? OFFLINE_PILL_TEXT : null;
  const need = useMemo(
    () =>
      needOf({
        recordings,
        sync,
        incognito,
        account: state === undefined || sentence === undefined ? null : { state, sentence },
        chatsOffline,
      }),
    [recordings, sync, incognito, state, sentence, chatsOffline],
  );
  const beside = besideNeed(need, incognito);
  const waiting = needing(useAllPlaces(places));

  // Options has `Stop` too while there is no room here, and what is in an open menu may move under a press as this does.
  const stops = need?.stop !== undefined;
  const beganAt = useRef(0);
  useLayoutEffect(() => {
    if (stops) beganAt.current = Date.now();
  }, [stops]);

  const line = useRef<HTMLDivElement>(null);
  const [narrow, setNarrow] = useState(false);
  useLayoutEffect(() => {
    const bar = line.current?.parentElement;
    if (bar == null) return;
    const measure = () => {
      const { clientWidth } = bar.parentElement ?? bar;
      setNarrow(clientWidth > 0 && clientWidth < LINE_NEEDS_PX);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(bar);
    return () => observer.disconnect();
  }, []);
  useEffect(() => {
    lineStore.setState({
      need,
      beside,
      folded: narrow,
      lead: () => need !== null && lead(need),
      leadBeside: () => beside !== null && lead(beside),
      stop: () => {
        if (need !== null && !meantForAnother(beganAt.current)) void stop(need);
      },
    });
  }, [need, beside, narrow]);
  useEffect(() => () => lineStore.setState(lineStore.getInitialState(), true), []);
  return (
    <div
      ref={line}
      className="needs-line"
      data-what={need?.what}
      data-folded={narrow ? "" : undefined}
    >
      <Said
        need={need}
        beside={beside}
        lead={() => need !== null && lead(need)}
        leadBeside={() => beside !== null && lead(beside)}
        stop={() => need !== null && void stop(need)}
      />
      {/* What the button Places and Options are called with, by these ids (`river-view.tsx`). */}
      <span id="journey-places-need" hidden>
        {waitingWords(waiting)}
      </span>
      <span id="journey-options-need" hidden>
        {narrow ? [need, beside].flatMap((one) => one?.text ?? []).join(", ") : ""}
      </span>
    </div>
  );
}

/** The same line at the right of a room's bar in full screen, and the way to the list of all places. */
export function RoomEnd({ onPlaces }: { onPlaces(): void }) {
  const now = useStore(lineStore);
  const waiting = needing(useAllPlaces(useStore(publishedStore, (s) => s.places)));
  return (
    <>
      <div className="needs-line" data-what={now.need?.what}>
        <Said {...now} whole />
      </div>
      <button
        type="button"
        className="room-button"
        aria-label={waiting === 0 ? "Places" : `Places, ${waitingWords(waiting)}`}
        // As the map's: a press leaves the cursor in the view, for the way back.
        onMouseDown={(event) => event.preventDefault()}
        onClick={onPlaces}
      >
        Places
        <ChevronDown aria-hidden />
      </button>
    </>
  );
}

const waitingWords = (count: number): string =>
  count === 0 ? "" : `${count} ${count === 1 ? "needs" : "need"} you`;

function Said({
  need,
  beside,
  lead,
  leadBeside,
  stop,
  whole = false,
}: Pick<LineNow, "need" | "beside" | "lead" | "leadBeside" | "stop"> & {
  /** There is room for a sentence. */
  whole?: boolean;
}) {
  const go = useRef<HTMLButtonElement>(null);
  const status = useRef<HTMLParagraphElement>(null);
  const held = useRef<HTMLElement | null>(null);
  // What somebody stands on may go with what it said: the focus goes to what stands beside it, not nowhere.
  useLayoutEffect(() => {
    if (held.current === null || held.current.isConnected) return;
    held.current = null;
    const { activeElement, body } = document;
    if (activeElement !== null && activeElement !== body) return;
    const after = status.current?.parentElement?.nextElementSibling;
    (go.current ?? (after instanceof HTMLElement ? after : null))?.focus();
  });
  const Icon = need === null ? null : iconOf(need);
  const onFocus = (event: FocusEvent<HTMLElement>) => {
    held.current = event.currentTarget;
  };
  const incognito = [need, beside].find((one) => one?.what === "incognito");
  return (
    <>
      {/* It stood before its words came, so they are heard, once for each change. */}
      <p ref={status} role="status" className="sr-only">
        {need === null || need === incognito ? "" : need.text}
      </p>
      {/* By itself: it is told as it comes, and not again when it has the line or gives it up. */}
      <p className="sr-only" aria-live="polite">
        {incognito?.text}
      </p>
      {need !== null && Icon !== null && (
        <>
          <button
            ref={go}
            type="button"
            className="needs-go"
            aria-label={needName(need)}
            title={need.short === undefined ? WAY[need.what] : `${need.text}\n${WAY[need.what]}`}
            onFocus={onFocus}
            onClick={lead}
          >
            <Icon aria-hidden />
            <span className="needs-words">{(!whole && need.short) || need.text}</span>
            {need.clock !== undefined && <Clock {...need.clock} />}
          </button>
          {need.stop !== undefined && <Stop onFocus={onFocus} onPress={stop} />}
          <span className="needs-mark" aria-hidden>
            <Icon />
          </span>
        </>
      )}
      {beside !== null && (
        <>
          <button
            type="button"
            className="needs-beside"
            aria-label={`Also ${beside.text.toLowerCase()}`}
            title={WAY[beside.what]}
            onFocus={onFocus}
            onClick={leadBeside}
          >
            <VenetianMask aria-hidden />
            <span className="needs-words">{beside.text}</span>
          </button>
          <span className="needs-mark" aria-hidden>
            <VenetianMask />
          </span>
        </>
      )}
    </>
  );
}

/** Ends the recording, and that cannot be taken back: a press that was on its way to what stood here before is none for it. */
function Stop({ onFocus, onPress }: { onFocus: FocusEventHandler<HTMLElement>; onPress(): void }) {
  const button = useRef<HTMLButtonElement>(null);
  const cameAt = useRef(0);
  useEffect(followPresses, []);
  useLayoutEffect(() => {
    const came = () => {
      cameAt.current = Date.now();
    };
    came();
    // It also comes back from under the unfolded search, and when the window grows. The clock beside it changes nothing of it.
    const sized = new ResizeObserver(came);
    if (button.current !== null) sized.observe(button.current);
    return () => sized.disconnect();
  }, []);
  return (
    <button
      ref={button}
      type="button"
      className="needs-stop"
      aria-label="Stop the recording and save it"
      onFocus={onFocus}
      onClick={() => {
        if (!meantForAnother(cameAt.current)) onPress();
      }}
    >
      Stop
    </button>
  );
}

/** Seen and never heard. */
function Clock({ baseMs, sinceMs }: NonNullable<Need["clock"]>) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (sinceMs === null) return;
    const tick = setInterval(() => setNow(Date.now()), 1_000);
    return () => clearInterval(tick);
  }, [sinceMs]);
  const ran = sinceMs === null ? 0 : Math.max(0, now - Number(sinceMs));
  return (
    <span className="needs-clock" aria-hidden>
      {formatElapsed(baseMs + ran)}
    </span>
  );
}
