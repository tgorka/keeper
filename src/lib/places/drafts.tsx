/**
 * Drafts on the river map (all-in-river E03-REQ-04): what waits to be sent, by programs on this computer
 * and by the person. A row and the flag say whose it is and for which room, and none of its words: a
 * list is seen by whoever looks at the screen. A press opens one whole on the stone
 * (`drafts-stone-body.tsx`), and only there is it changed, sent or thrown away.
 *
 * {@link draftsVm} is the whole of what the place says, over plain values.
 */
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import {
  type OwnDraftsState,
  requery,
  useDraftsWait,
  useOwnDrafts,
} from "@/components/approval/own-drafts";
import type {
  PlaceReading,
  PlaceReturn,
  PlaceRow,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import type { AccountVm } from "@/lib/ipc/client";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import { useAccountsStore } from "@/lib/stores/accounts";
import {
  draftsStoneStore,
  isOwnRow,
  ownRow,
  programRow,
  useDraftsStone,
} from "@/lib/stores/drafts-stone";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { type ProposedDraftsState, rowsMoved, useDrafted } from "@/lib/stores/proposed-drafts";
import { DRAFTS_SIGN } from "./later";
import { publishPlace } from "./published";
import { requestedPlaceStore } from "./requested-place";
import { stoneScroll } from "./stone-scroll";

const ID = DRAFTS_SIGN.id;

/** What another window wrote is saved by then, once this one is in front again. */
export const SETTLED_MS = 400;
/** The map is on its way here for so long, after it took the request. */
const COMING_MS = 1_000;

/** The one draft that is open, whole: loaded by the press, never with the map. */
export const loadDraftsStoneBody = () =>
  import("@/components/approval/drafts-stone-body").then((module) => module.DraftsStoneBody);

export interface DraftsState {
  /** What programs on this computer drafted; `null` until it was read. */
  programs: readonly MessagesDraftVm[] | null;
  programsFailed: string | null;
  rooms: ProposedDraftsState["rooms"];
  own: Pick<OwnDraftsState, "rows" | "read" | "queryFailed">;
  accounts: readonly Pick<AccountVm, "accountId" | "userId">[];
  /** The row of the draft that is open, and what its room was called when it was last listed. */
  open: string | null;
  openTitle: string | null;
  returnTo: PlaceReturn | null;
  go: DraftsGo;
}

export interface DraftsGo {
  open(row: string): void;
  back(): void;
  leave(): void;
  again(): null;
}

/** The rows: programs' drafts first, then the person's own, the newest of each first. */
export function draftRows({
  programs,
  rooms,
  own,
  accounts,
  go,
}: Pick<DraftsState, "programs" | "rooms" | "own" | "accounts" | "go">): PlaceRow[] {
  // With one account there is nothing to tell apart.
  const from = (who: string, account: string | undefined) =>
    accounts.length > 1 && account !== undefined ? `${who}, ${account}` : who;
  const row = (id: string, title: string, detail: string, atMs: number) => ({
    id,
    title,
    detail,
    atMs,
    opens: true,
    target: { to: "elsewhere" as const, run: () => go.open(id) },
  });
  const newest = (a: { atMs: number }, b: { atMs: number }) => b.atMs - a.atMs;
  return [
    ...(programs ?? [])
      .map((draft): PlaceRow & { atMs: number } => {
        const found = rooms[draft.room];
        // Which of several accounts sends it the person says on its card.
        const account = found?.length === 1 ? found[0].accountId : undefined;
        const title =
          found === undefined
            ? "Looking for its room…"
            : (found[0]?.name ?? "For a room you are not in");
        const userId = accounts.find(({ accountId }) => accountId === account)?.userId;
        return {
          ...row(programRow(draft.id), title, from("From a program", userId), draft.atMs),
          icon: "agent",
          tone: "warn",
        };
      })
      .sort(newest),
    ...own.rows
      .map((draft): PlaceRow & { atMs: number } => ({
        ...row(
          ownRow(draft.accountId, draft.roomId),
          draft.displayName,
          from("You", draft.accountUserId),
          draft.updatedTs,
        ),
        icon: "person",
      }))
      .sort(newest),
  ];
}

function reading({ programs, programsFailed, own }: DraftsState): PlaceReading {
  const toSend = programs?.length ?? 0;
  if (toSend > 0) return { tone: "warn", text: `${toSend} to send`, icon: "mail" };
  if (own.rows.length > 0) {
    return { tone: "quiet", text: `${own.rows.length} not sent`, icon: "mail" };
  }
  if (programsFailed !== null || own.queryFailed) {
    return { tone: "warn", text: "Not checked", icon: "warning", unknown: "now" };
  }
  if (programs === null || !own.read) {
    return { tone: "quiet", text: "Not read yet", icon: "mail", unknown: "yet" };
  }
  return { tone: "quiet", text: "Nothing waits", icon: "mail" };
}

/** What could not be read, and that what stands here may be old. */
function unread({ programsFailed, own }: DraftsState): string | null {
  const said = [
    programsFailed === null
      ? null
      : `Drafts from programs on this computer could not be read now: ${programsFailed}`,
    !own.queryFailed
      ? null
      : own.read
        ? "Your own drafts could not be read just now, so these may be out of date."
        : "Your own drafts could not be read.",
  ].filter((sentence) => sentence !== null);
  return said.length === 0 ? null : said.join(" ");
}

/** What Drafts is on the map now. Whether it is there at all is the feed's to say. */
export function draftsVm(state: DraftsState): PlaceVm {
  const { programs, own, open, openTitle, returnTo, go } = state;
  const rows = draftRows(state);
  const said = reading(state);
  const place = { ...DRAFTS_SIGN, folders: [], reading: said, ties: [] };
  const note = unread(state);
  if (open !== null) {
    return {
      ...place,
      face: {
        crumb: rows.find(({ id }) => id === open)?.title ?? openTitle ?? "A draft",
        acts: [],
        cancel: go.back,
        cancelLabel: "All drafts",
        body: loadDraftsStoneBody,
        bodyKey: open,
        rows: [],
        empty: "",
        links: [],
        note,
        onLeave: go.leave,
      },
    };
  }
  const known = programs !== null && own.read;
  return {
    ...place,
    face: {
      lead: rows.length === 0 ? null : "Nothing goes before you read it whole and press Send.",
      acts: own.queryFailed
        ? [{ id: "again", label: "Try again", icon: "sync", run: go.again }]
        : [],
      rows,
      empty:
        note !== null
          ? "What waits to be sent is not known now."
          : known
            ? "Nothing waits to be sent."
            : "Reading what waits to be sent.",
      links: [],
      note,
      returnTo,
      onLeave: go.leave,
    },
  };
}

const go: DraftsGo = {
  open(row) {
    const { top, bodyTop } = stoneScroll(ID);
    // The card comes under the pointer: the second half of a double click there sends nothing.
    rowsMoved();
    draftsStoneStore.getState().openRow(row, top, bodyTop);
  },
  back: () => draftsStoneStore.getState().back(),
  leave: () => draftsStoneStore.getState().leave(),
  again() {
    void requery();
    return null;
  },
};

const stone = () => document.querySelector(`[data-place-stone="${ID}"]`);

/** Whether the focus is the stone's or nobody's: a draft that goes meanwhile takes it from nobody else. */
function hasFocus(): boolean {
  const { activeElement } = document;
  return (
    activeElement === null ||
    activeElement === document.body ||
    stone()?.contains(activeElement) === true
  );
}

/** Publishes Drafts while something waits, or a person stands there. */
export function DraftsPlace() {
  // Where Approvals is hidden drafts are neither read nor sent, and the notice has none of them.
  const hidden = useHiddenViews().includes("approval");
  useEffect(() => {
    if (hidden) publishPlace(ID, null);
  }, [hidden]);
  return hidden ? null : <DraftsHere />;
}

/**
 * Whether the map was asked to come here: the place stands for it, though its last draft just went, or
 * the request would wait for the next one and take the person there out of whatever they do then.
 */
function useComing(): boolean {
  const asked = useStore(requestedPlaceStore, ({ placeId }) => placeId === ID);
  const [coming, setComing] = useState(asked);
  useEffect(() => {
    if (asked) {
      setComing(true);
      return;
    }
    const timer = setTimeout(() => setComing(false), COMING_MS);
    return () => clearTimeout(timer);
  }, [asked]);
  return asked || coming;
}

function DraftsHere() {
  const programs = useDrafted((state) => state.drafts);
  const programsFailed = useDrafted((state) => state.failed);
  const rooms = useDrafted((state) => state.rooms);
  const { rows: ownRows, read, queryFailed } = useOwnDrafts();
  const accounts = useAccountsStore((state) => state.accounts);
  const open = useDraftsStone((state) => state.open);
  const unfinished = useDraftsStone((state) => state.unfinished);
  const left = useDraftsStone((state) => state.left);
  const returnRow = useDraftsStone((state) => state.returnRow);
  const returnTop = useDraftsStone((state) => state.returnTop);
  const returnBodyTop = useDraftsStone((state) => state.returnBodyTop);
  const returnSeq = useDraftsStone((state) => state.returnSeq);
  const waits = useDraftsWait();
  const coming = useComing();

  // The messages window writes and sends drafts too (D-53), and says so in its own page alone: they are
  // read again when this window comes to the front.
  useEffect(() => {
    let settled: ReturnType<typeof setTimeout> | undefined;
    const onFocus = () => {
      clearTimeout(settled);
      settled = setTimeout(() => void requery(), SETTLED_MS);
    };
    window.addEventListener("focus", onFocus);
    return () => {
      window.removeEventListener("focus", onFocus);
      clearTimeout(settled);
    };
  }, []);

  const rows = useMemo(
    () => draftRows({ programs, rooms, own: { rows: ownRows, read, queryFailed }, accounts, go }),
    [programs, rooms, ownRows, read, queryFailed, accounts],
  );
  /** The rows as they were while the open draft was among them, and what its room was called. */
  const last = useRef<{ ids: string[]; title: string | null }>({ ids: [], title: null });
  const listed = rows.find(({ id }) => id === open);
  if (listed !== undefined) last.current = { ids: rows.map(({ id }) => id), title: listed.title };

  // The open draft was sent, thrown away, or went elsewhere: the list is back, on the row that has its
  // place, or on the stone when none is left. One nobody has read yet may still come, and words that
  // are not finished hold their card.
  const isKnown = open !== null && (isOwnRow(open) ? read : programs !== null);
  const isGone = isKnown && listed === undefined && unfinished !== open;
  useLayoutEffect(() => {
    if (!isGone || open === null) return;
    const next = rows[Math.max(0, last.current.ids.indexOf(open))] ?? rows[rows.length - 1];
    draftsStoneStore.getState().gone(hasFocus() ? (next?.id ?? open) : null);
  }, [isGone, open, rows]);

  const openTitle = last.current.title;
  const vm = useMemo(
    () =>
      draftsVm({
        programs,
        programsFailed,
        rooms,
        own: { rows: ownRows, read, queryFailed },
        accounts,
        open,
        openTitle,
        returnTo:
          returnRow !== null && returnSeq > 0
            ? { row: returnRow, top: returnTop, bodyTop: returnBodyTop, seq: returnSeq }
            : null,
        go,
      }),
    [
      programs,
      programsFailed,
      rooms,
      ownRows,
      read,
      queryFailed,
      accounts,
      open,
      openTitle,
      returnRow,
      returnTop,
      returnBodyTop,
      returnSeq,
    ],
  );
  useEffect(() => {
    // Asked anew when the person leaves the stone: nobody is moved off it because nothing waits there.
    void left;
    publishPlace(ID, waits || coming || open !== null || stone() !== null ? vm : null);
  }, [vm, waits, coming, open, left]);

  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      publishPlace(ID, null);
      queueMicrotask(() => {
        if (!mounted.current) draftsStoneStore.getState().leave();
      });
    };
  }, []);
  return null;
}
