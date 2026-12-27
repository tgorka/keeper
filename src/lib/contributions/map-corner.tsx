/**
 * What a phone and a tablet have over the map's corner: a word while the servers do not answer. On a tablet held
 * sideways, where the phone shell draws no bar of its own (the owner's yes of 2026-12-25), also the way to the menu,
 * and a new page in Keeperbook. Where the shell has its bar, held upright or on a smaller screen, the new page is at the
 * end of that. The map stays read only (D-116): the page is made and written in Keeperbook. Beside it are the pen's
 * settings and "Pen only" (`map-pen-only.tsx`).
 */
import { CloudOff, Loader2, Menu, SquarePen } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { MapCornerProps } from "@/components/graph-journey/shell-port";
import { keeperbookShelf } from "@/components/keeperbook/shelf-host";
import { useWideMap } from "@/hooks/use-wide-map";
import { logFailure } from "@/lib/failure";
import { newInKeeperbook } from "@/lib/keeperbook/open-in-keeperbook";
import { ShelfFailure } from "@/lib/keeperbook/shelf";
import { phoneSurfaceFor } from "@/lib/phone-surfaces";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { leadingDrawerStore, useLeadingDrawerStore } from "@/lib/stores/leading-drawer";
import { useMapBarSlot } from "@/lib/stores/map-bar";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { useMapPenOnly } from "./map-pen-only";
import { useOfflineWord } from "./offline-word";

const NOT_MADE = "keeper could not make a page.";
const WAITING_FOR_DRIVES = "Waiting for your drives.";
const NO_WRITABLE_DRIVE = "No drive is ready to write to yet.";

const logMayWrite = logFailure("journey.mayWrite");

type WriteState = "loading" | "none" | "ready";

/**
 * Whether the person may write in some drive here: starts loading so the button stands in place from the first
 * moment, and is asked again as the shelf has news or as drives arrive on the map.
 */
function useWriteState(asked: boolean, drives: readonly string[]): WriteState {
  const [state, setState] = useState<WriteState>("loading");
  const drivesKey = drives.join("\0");
  const lookRef = useRef<(() => void) | null>(null);
  useEffect(() => {
    if (!asked) return;
    let live = true;
    let seq = 0;
    const shelf = keeperbookShelf();
    const look = () => {
      const mine = ++seq;
      void shelf.drives().then((list) => {
        if (live && mine === seq) setState(list.length > 0 ? "ready" : "none");
      }, logMayWrite);
    };
    lookRef.current = look;
    look();
    const stop = shelf.subscribe(look);
    return () => {
      live = false;
      lookRef.current = null;
      stop();
    };
  }, [asked]);
  const prevKey = useRef(drivesKey);
  useEffect(() => {
    if (prevKey.current === drivesKey) return;
    prevKey.current = drivesKey;
    if (asked && drivesKey !== "") lookRef.current?.();
  }, [asked, drivesKey]);
  return asked ? state : "none";
}

/** The menu's button has the focus when the map comes with none, and again once the menu closes. */
function useMenuFocus(there: boolean) {
  const button = useRef<HTMLButtonElement>(null);
  const open = useLeadingDrawerStore((s) => s.isOpen);
  const was = useRef(open);
  useEffect(() => {
    const closed = was.current && !open;
    was.current = open;
    if (!there || open) return;
    // The shell gives it to its own menu button, which is out of reach under the map.
    if (closed || document.activeElement === document.body) {
      button.current?.focus({ preventScroll: true });
    }
  }, [there, open]);
  return button;
}

export default function MapCorner({ drives, at, onRefuse }: MapCornerProps) {
  const wide = useWideMap();
  const bar = useMapBarSlot();
  const menu = useMenuFocus(wide);
  const shown = useCapabilitiesStore((s) => phoneSurfaceFor("keeperbook", s.capabilities) !== null);
  const writeState = useWriteState((wide || bar !== null) && shown, drives);
  const ready = writeState === "ready";
  const reason =
    writeState === "loading"
      ? WAITING_FOR_DRIVES
      : writeState === "none"
        ? NO_WRITABLE_DRIVE
        : undefined;
  const penOnly = useMapPenOnly(wide ? "corner" : "bar", onRefuse);
  const [making, setMaking] = useState(false);
  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);
  const word = useOfflineWord(
    drives,
    at.map(({ domain }) => domain),
  );
  // The level goes a moment after the person has: where they are is the view's to say.
  const onMap = () => here.current && primaryViewStore.getState().view === RIVER_VIEW;
  const make = async () => {
    if (making || !ready) return;
    setMaking(true);
    try {
      await newInKeeperbook(at, keeperbookShelf(), onMap);
    } catch (error: unknown) {
      logFailure("journey.newPage")(error);
      if (here.current) onRefuse(error instanceof ShelfFailure ? error.message : NOT_MADE);
    } finally {
      if (here.current) setMaking(false);
    }
  };
  const Sign = making ? Loader2 : SquarePen;
  const sign = (
    <Sign
      className={making ? "size-4 animate-spin motion-reduce:animate-none" : "size-4"}
      aria-hidden
    />
  );
  // There before it says anything, so that a screen reader hears it.
  const said = (
    <p role="status">
      {word !== null && (
        <span className="journey-corner-word" title="The map shows what this device has.">
          <CloudOff className="size-3.5" aria-hidden />
          {word.name !== null && <bdi>{word.name}</bdi>} {word.says}
        </span>
      )}
    </p>
  );
  if (!wide) {
    const corner = <div className="journey-corner">{said}</div>;
    if (bar === null) return corner;
    return (
      <>
        {corner}
        {penOnly.mark}
        {createPortal(
          <>
            {shown && (
              <button
                type="button"
                disabled={!ready}
                aria-busy={making}
                aria-description={reason}
                title={reason}
                onClick={() => void make()}
                className="flex h-11 min-w-11 items-center gap-2 rounded-sm px-3 text-foreground text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50"
              >
                {sign}
                <span className="max-[30rem]:sr-only">New page</span>
              </button>
            )}
            {penOnly.control}
          </>,
          bar,
        )}
      </>
    );
  }
  return (
    <div className="journey-corner" data-wide>
      <button
        ref={menu}
        type="button"
        aria-label="Open the menu"
        onClick={() => leadingDrawerStore.getState().open()}
      >
        <Menu className="size-5" aria-hidden />
      </button>
      {shown && (
        <button
          type="button"
          disabled={!ready}
          aria-busy={making}
          aria-description={reason}
          title={reason}
          onClick={() => void make()}
        >
          {sign}
          New page
        </button>
      )}
      {penOnly.mark}
      {penOnly.control}
      {said}
    </div>
  );
}
