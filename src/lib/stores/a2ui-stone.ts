/**
 * What the `Agent surfaces` stone of the map knows beside the surfaces themselves (D-125, *On the River*):
 * which one is open, which came since the person last stood there, and how far each was scrolled. Ids,
 * moments and offsets alone, in memory: a surface's title and state are its agent's, and stand in the mirror.
 *
 * An agent opens nothing here. Only a press, or coming to a stone with one surface alone, does.
 */
import { createStore } from "zustand/vanilla";
import { landOnRiverNow } from "@/lib/places/requested-place";
import { a2uiApp, heldBeside } from "@/lib/stores/a2ui-app";
import type { A2uiMirror, A2uiMirrorState, A2uiSurfaceEntry } from "@/lib/stores/a2ui-mirror";
import { isHostedSlot } from "@/lib/stores/a2ui-slots";

export const AGENT_SURFACES_PLACE_ID = "agent-surfaces";

/** What a draft names of a panel: a link to what the person saved of it, and that by its name on the drive. */
export interface PanelSubject {
  readonly title: string;
  readonly link: string;
}

/** A cached panel subject, tagged by the signed-in person who read it so it is never offered to another. */
export interface OwnedSubject {
  readonly by: string;
  readonly subject: PanelSubject;
}

export interface A2uiStoneState {
  /** The surface that is open; `null`: the list. */
  readonly open: string | null;
  /** It was opened from the list, so the way back leads there first. */
  readonly fromList: boolean;
  /** When a surface came, by this window's clock. One that was there before it looked has none. */
  readonly came: Readonly<Record<string, number>>;
  /** Those an agent opened that the person has neither seen in the list nor opened. */
  readonly fresh: readonly string[];
  /** The person stands there, and no view over it. */
  readonly standing: boolean;
  /** The list is on the screen. */
  readonly listing: boolean;
  /** What a conversation can be asked about a surface, by who read it; none for one that was never saved. */
  readonly subjects: Readonly<Record<string, OwnedSubject>>;
}

const EMPTY: A2uiStoneState = {
  open: null,
  fromList: false,
  came: {},
  fresh: [],
  standing: false,
  listing: false,
  subjects: {},
};

export const a2uiStoneStore = createStore<A2uiStoneState>(() => EMPTY);

/**
 * The surfaces that stand on the stone, the newest first. One in a slot of the map, or restored beside such a
 * one, is drawn there and nowhere else.
 */
export function onStone(
  { surfaces }: Pick<A2uiMirrorState, "surfaces">,
  slots: Readonly<Record<string, string>>,
  { came }: Pick<A2uiStoneState, "came">,
): readonly A2uiSurfaceEntry[] {
  return Object.values(surfaces)
    .filter(({ slot, surfaceId }) => !isHostedSlot(slot) && slots[surfaceId] === undefined)
    .sort((a, b) => (came[b.surfaceId] ?? 0) - (came[a.surfaceId] ?? 0));
}

/** The surfaces on the stone now. */
export const surfacesOnStone = (): readonly A2uiSurfaceEntry[] =>
  onStone(a2uiApp().store.getState(), heldBeside.getState().slots, a2uiStoneStore.getState());

const without = <T>(all: Readonly<Record<string, T>>, gone: readonly string[]) =>
  Object.fromEntries(Object.entries(all).filter(([id]) => !gone.includes(id)));

/** How long a surface that the person brought back may take to come. */
const COMES_MS = 3_000;
/** Those that Rust has made at the person's word and no batch has named yet: until when, and whether they open. */
const expected = new Map<string, { readonly untilMs: number; readonly opens: boolean }>();

let watching: { readonly mirror: A2uiMirror; readonly stop: () => void } | null = null;

/**
 * Notes from now on which surfaces come and go, for as long as the window is open. What is there as this begins
 * is not new: keeper cannot say when it came.
 */
export function watchArrivals(): void {
  const mirror = a2uiApp();
  if (watching?.mirror === mirror) return;
  watching?.stop();
  const { store } = mirror;
  let known: ReadonlySet<string> | null = null;
  const look = ({ opened, surfaces }: A2uiMirrorState) => {
    // Closed and opened again, the stream brings what it had: only what this window never saw is new.
    if (!opened) return;
    const now = new Set(Object.keys(surfaces));
    const was = known;
    known = now;
    if (was === null) {
      for (const id of now) expected.delete(id);
      return;
    }
    const arrived = [...now].filter((id) => !was.has(id));
    const gone = [...was].filter((id) => !now.has(id));
    if (arrived.length === 0 && gone.length === 0) return;
    for (const id of gone) {
      tops.delete(id);
      subjectFrom.delete(id);
    }
    const atMs = Date.now();
    const theirs = arrived.filter((id) => atMs <= (expected.get(id)?.untilMs ?? 0));
    const opens = theirs.find((id) => expected.get(id)?.opens);
    for (const id of arrived) expected.delete(id);
    a2uiStoneStore.setState(({ came, fresh, subjects }) => ({
      came: { ...without(came, gone), ...Object.fromEntries(arrived.map((id) => [id, atMs])) },
      fresh: [
        ...fresh.filter((id) => !gone.includes(id)),
        ...arrived.filter((id) => !theirs.includes(id)),
      ],
      subjects: without(subjects, gone),
    }));
    if (opens !== undefined) openOnList(opens);
  };
  look(store.getState());
  watching = { mirror, stop: store.subscribe(look) };
}

/**
 * The person brought `surfaceId` here themselves, by a restore or an undo: it is no news, also where its batch comes
 * only after Rust's answer. `opens`: where they stand at the list it is open again; one they opened since stays.
 */
export function broughtBack(surfaceId: string, opens = false): void {
  if (a2uiApp().store.getState().surfaces[surfaceId] === undefined) {
    expected.set(surfaceId, { untilMs: Date.now() + COMES_MS, opens });
    watchArrivals();
    return;
  }
  noNews(surfaceId);
  if (opens) openOnList(surfaceId);
}

/** Whether `surfaceId` was brought back by the person and its batch is still awaited. */
export function isComing(surfaceId: string): boolean {
  const one = expected.get(surfaceId);
  if (one === undefined) return false;
  if (Date.now() <= one.untilMs) return true;
  expected.delete(surfaceId);
  return false;
}

function noNews(surfaceId: string): void {
  a2uiStoneStore.setState(({ fresh }) => ({ fresh: fresh.filter((id) => id !== surfaceId) }));
}

function openOnList(surfaceId: string): void {
  const { standing, open } = a2uiStoneStore.getState();
  if (standing && open === null) openSurface(surfaceId);
}

/**
 * Opens `surfaceId` on the stone; `null` leads to the list. One that is not there opens nothing, now or later: an
 * agent that made another under its id would have moved the person.
 */
export function openSurface(surfaceId: string | null, fromList = true): void {
  if (surfaceId !== null) {
    if (!surfacesOnStone().some((one) => one.surfaceId === surfaceId)) return;
    noNews(surfaceId);
  }
  a2uiStoneStore.setState({ open: surfaceId, fromList: surfaceId !== null && fromList });
}

/** `since` holds from the call on, and `after` once whoever called it last has called the answer. */
function lasting(since: Partial<A2uiStoneState>, after: Partial<A2uiStoneState>) {
  let holders = 0;
  return (): (() => void) => {
    holders += 1;
    a2uiStoneStore.setState(since);
    return () => {
      holders -= 1;
      // Not when it is mounted twice, as React does while it is developed.
      queueMicrotask(() => {
        if (holders === 0) a2uiStoneStore.setState(after);
      });
    };
  };
}

/** The person came to the stone, or is back from a view that stood over it. */
export const standOnSurfaces = lasting({ standing: true }, { standing: false });
/** The list is on the screen: what is in it is no news once it goes. */
export const seeList = lasting({ listing: true }, { listing: false, fresh: [] });

/** Which bar instance last wrote each surface's subject, so an older bar unmounting does not wipe a newer bar's. */
const subjectFrom = new Map<string, symbol>();

/** What can be asked about `surfaceId`, as `by` read it on the drives; `null` clears it (only if `from` still owns it). */
export function tellSubject(
  surfaceId: string,
  subject: PanelSubject | null,
  by: string | null = null,
  from?: symbol,
): void {
  a2uiStoneStore.setState(({ subjects }) => {
    if (subject === null || by === null) {
      if (from !== undefined && subjectFrom.get(surfaceId) !== from) return {};
      subjectFrom.delete(surfaceId);
      return surfaceId in subjects ? { subjects: without(subjects, [surfaceId]) } : {};
    }
    if (from !== undefined) subjectFrom.set(surfaceId, from);
    else subjectFrom.delete(surfaceId);
    return { subjects: { ...subjects, [surfaceId]: { by, subject } } };
  });
}

/** What can be asked about `surfaceId` for `who`, and for nobody else. */
export const subjectFor = (
  subjects: Readonly<Record<string, OwnedSubject>>,
  surfaceId: string,
  who: string | null,
): PanelSubject | null => {
  if (who === null) return null;
  const owned = subjects[surfaceId];
  return owned !== undefined && owned.by === who ? owned.subject : null;
};

/** Clears every cached panel subject (as when who is signed in changes). */
export function clearSubjects(): void {
  subjectFrom.clear();
  a2uiStoneStore.setState(({ subjects }) =>
    Object.keys(subjects).length === 0 ? {} : { subjects: {} },
  );
}

/** Leads to `surfaceId` on the stone; `false` where there is no river for one, and nothing was asked. */
export function showOnStone(surfaceId: string): boolean {
  if (a2uiStoneStore.getState().standing) {
    openSurface(surfaceId);
    return true;
  }
  return landOnRiverNow(AGENT_SURFACES_PLACE_ID, {
    own: true,
    onArrive: () => openSurface(surfaceId),
  });
}

/** How far each surface, and the list (`""`), was scrolled as the person left it. */
const tops = new Map<string, number>();
export const scrolledTo = (of: string): number => tops.get(of) ?? 0;
export function rememberScroll(of: string, top: number): void {
  if (top > 0) tops.set(of, top);
  else tops.delete(of);
}

/** Test-only. */
export function resetA2uiStoneForTest(): void {
  watching?.stop();
  watching = null;
  tops.clear();
  expected.clear();
  subjectFrom.clear();
  a2uiStoneStore.setState(EMPTY, true);
}
