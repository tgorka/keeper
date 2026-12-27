/**
 * The companion in the whole of keeper's window (AA/AD-1, D-120): beside keeper's own rail the list of
 * conversations, then keeper's bar, and under it the one slot the shell lays T3's own client over. In a
 * window too narrow for both, the list stands over the slot while it is picked from, and the client gives
 * way to it as to anything of keeper's.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useListFolded } from "@/hooks/use-companion-inside";
import { conversationKey, isFresh } from "@/lib/conversation-key";
import { useFullScreenConversationObserver } from "@/lib/places/conversation-neighbours";
import { useCompanion } from "@/lib/stores/companion";
import { foldCompanion, useCompanionInside } from "@/lib/stores/companion-inside";
import { useNewestToast } from "@/lib/stores/newest-toast";
import { AccessLost } from "./access-lost";
import { CompanionBar, detach } from "./companion-bar";
import { CompanionSlot, type CompanionSlotHandle } from "./companion-slot";
import "./companion-view.css";
import { startNew, useCompanionKeys } from "./keys";
import { goRound, RAIL, type Region } from "./regions";
import { useNotice } from "./sidebar/acts";
import { AgentsSidebar, type AgentsSidebarHandle } from "./sidebar/agents-sidebar";
import { showList } from "./sidebar/list-state";
import { NoticeLine } from "./sidebar/notice-line";

/** One that begins to need the person is said once, politely: nothing else moves. */
function Announced() {
  const active = useCompanion((s) => s.active);
  const known = useRef<ReadonlySet<string> | null>(null);
  const [said, setSaid] = useState("");
  useEffect(() => {
    if (active === null) return;
    // One of an older list needed them then; whether it does now nobody knows.
    const needs = active.rows
      .filter((row) => row.state === "needs_you" && isFresh(row))
      .map(conversationKey);
    const had = known.current;
    known.current = new Set(needs);
    if (had === null) return;
    // Said again it must be another text, or it is not heard.
    if (needs.some((id) => !had.has(id))) {
      setSaid((last) => (last.endsWith(".") ? "An agent needs you" : "An agent needs you."));
    } else if (needs.length === 0) setSaid("");
  }, [active]);
  return (
    <p role="status" className="sr-only">
      {said}
    </p>
  );
}

/** Around a toast, over and under it (`app-toaster.tsx` places it so). */
const TOAST_INSET_PX = 12;

/**
 * Room for one toast under the client while the list, where they stand, is away: as much as it takes. The
 * client gives it up and keeps the keyboard, instead of being hidden for it.
 */
function ToastBand() {
  const [height, setHeight] = useState(0);
  const newest = useNewestToast();
  useLayoutEffect(() => {
    if (newest === null) {
      setHeight(0);
      return;
    }
    const toast = document.querySelector<HTMLElement>("[data-sonner-toast][data-front='true']");
    if (toast === null) return;
    const measure = () => setHeight(toast.offsetHeight + 2 * TOAST_INSET_PX);
    measure();
    const size = new ResizeObserver(measure);
    size.observe(toast);
    return () => size.disconnect();
  }, [newest]);
  if (height === 0) return null;
  return (
    <div
      aria-hidden="true"
      data-slot="toast-band"
      className="shrink-0 border-border border-t bg-card"
      style={{ height }}
    />
  );
}

export default function CompanionView() {
  useFullScreenConversationObserver();
  const { folded, narrow } = useListFolded();
  const picking = narrow && !folded;
  const asked = useCompanionInside((s) => s.needsAsked);
  const sidebar = useRef<AgentsSidebarHandle>(null);
  const toggle = useRef<HTMLButtonElement>(null);
  const middle = useRef<HTMLDivElement>(null);
  const slot = useRef<CompanionSlotHandle>(null);
  const notice = useNotice();

  /** What is to be done in the list once it is there. */
  const [then, setThen] = useState<((list: AgentsSidebarHandle) => void) | null>(null);
  const withList = useCallback(
    (run: (list: AgentsSidebarHandle) => void) => {
      if (sidebar.current !== null) run(sidebar.current);
      else {
        foldCompanion(false, narrow);
        setThen(() => run);
      }
    },
    [narrow],
  );
  useEffect(() => {
    if (then === null || folded || sidebar.current === null) return;
    then(sidebar.current);
    setThen(null);
  }, [then, folded]);

  // The list goes away with the focus in it, by a key or by a choice made in it: it stays in keeper.
  const inList = useRef(false);
  useLayoutEffect(() => {
    if (folded && inList.current) toggle.current?.focus();
    if (folded) inList.current = false;
  }, [folded]);

  const toNeeds = useCallback(
    () =>
      withList((list) => {
        showList({ kind: "needs" });
        list.focusList();
      }),
    [withList],
  );
  // The rail's entry asks for it, which knows no list.
  const seen = useRef(asked);
  useEffect(() => {
    if (asked !== seen.current) toNeeds();
    seen.current = asked;
  }, [asked, toNeeds]);

  /** Rail, then list or bar, then client, and round again; what is not there is passed over. */
  const regions = useRef<readonly Region[]>([
    RAIL,
    {
      holds: () => middle.current?.contains(document.activeElement) === true,
      enter: () => {
        if (sidebar.current === null) toggle.current?.focus();
        else sidebar.current.focus();
        return true;
      },
    },
    {
      holds: () => slot.current?.holds() === true,
      enter: () => slot.current?.enter() === true,
    },
  ]).current;
  const left = useCompanionInside((s) => s.left);
  const heard = useRef(left);
  useEffect(() => {
    if (left !== heard.current && left !== null) goRound(regions, left.back, 2);
    heard.current = left;
  }, [left, regions]);

  useCompanionKeys({
    round: (back) => goRound(regions, back),
    b: () => foldCompanion(!folded, narrow),
    o: detach,
    t: startNew,
    "/": () => withList((list) => list.search()),
    j: toNeeds,
  });

  const list = !folded && <AgentsSidebar ref={sidebar} picking={picking} />;
  return (
    <>
      <Announced />
      {/* biome-ignore lint/a11y/noStaticElementInteractions: it only hears where the focus is. */}
      <div
        ref={middle}
        className="contents"
        onFocus={({ target }) => {
          inList.current = target.closest("[data-slot='agents-sidebar']") !== null;
        }}
      >
        {!picking && list}
        <div className="flex min-w-0 flex-1 flex-col">
          <CompanionBar
            folded={folded}
            picking={picking}
            toggle={toggle}
            onToggle={() => foldCompanion(!folded, narrow)}
          />
          {folded && <AccessLost className="border-border border-b bg-card px-3 py-1.5" />}
          {folded && notice !== null && <NoticeLine notice={notice} className="border-b" />}
          <div className="relative flex min-h-0 min-w-0 flex-1">
            <CompanionSlot ref={slot} />
            {picking && (
              <div
                data-over-view=""
                className="absolute inset-0 flex justify-center overflow-hidden bg-background"
              >
                {list}
              </div>
            )}
          </div>
          {folded && <ToastBand />}
        </div>
      </div>
    </>
  );
}
