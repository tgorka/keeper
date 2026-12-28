/**
 * Which views of keeper stand in a room over the River's map (D-123), and what each asks of its box. A view that is not here is
 * drawn as it always was. The size a person chose is kept for each view on this device, by the view's id alone.
 */
import { createStore } from "zustand/vanilla";
import { readCookies } from "@/components/ui/cookie-writer";
import type { MultiStoneSpec } from "@/lib/places/stone-room";
import { foldFlagsCookie, persistFold, readFoldFlags } from "@/lib/stores/fold-cookie";

export interface RoomAsked {
  /** How wide the view is at least, in CSS px. A map without a stone for that opens it in full screen. */
  readonly width: number;
  /** Preferred face width where the map has room for it, in CSS px; falls back to `width`. */
  readonly prefer?: number;
  /** How high the pane under the bar has to be, in CSS px (320 for one column, 420 for two). */
  readonly height?: number;
  /** Multi-stone tiers (widest first) when the view can stand across several rocks in one room. */
  readonly stones?: MultiStoneSpec;
}

/** What a view of one column asks: its rows with their buttons, as they are in a window of 800 px. */
const ONE_COLUMN: RoomAsked = { width: 640 };

/** What a two-column view asks: prefers 900 px where it fits, falls back to 768 px, with a 420 px pane floor under the bar. */
const TWO_COLUMNS: RoomAsked = { width: 768, prefer: 900, height: 420 };

/** Notes across several stones: 3 stones (rail, list, editor) when wide enough, else 2 stones (list with folded rail strip, editor). */
export const NOTES_STONES: MultiStoneSpec = {
  tiers: [
    [
      { id: "rail", min: 180, prefer: 220 },
      { id: "list", min: 240, prefer: 280 },
      { id: "editor", min: 440, prefer: 620 },
    ],
    [
      { id: "list", min: 288, prefer: 320 },
      { id: "editor", min: 440, prefer: 580 },
    ],
  ],
  height: 420,
  map: 700,
};

export const ROOMS = {
  inbox: TWO_COLUMNS,
  archive: TWO_COLUMNS,
  agents: { width: 720, height: 420 },
  files: { width: 648, height: 320 },
  notes: { width: 648, height: 320, stones: NOTES_STONES },
  graph: TWO_COLUMNS,
  sync: ONE_COLUMN,
  home: ONE_COLUMN,
  approval: ONE_COLUMN,
  bridges: ONE_COLUMN,
  recording: ONE_COLUMN,
  recordings: ONE_COLUMN,
  settings: { width: 640, prefer: 721, height: 320 },
} as const satisfies Record<string, RoomAsked>;

export type RoomView = keyof typeof ROOMS;

const VIEWS = Object.keys(ROOMS) as RoomView[];

export const isRoomView = (view: string): view is RoomView =>
  (VIEWS as readonly string[]).includes(view);

/**
 * What becomes of the map under full screen: `covered`, it stays mounted, hidden and out of reach, and nothing in it is drawn or
 * asked again; `unmounted`, it goes, and comes back where it was left. This is the one place that says which.
 */
export type UnderFullScreen = "covered" | "unmounted";
export const UNDER_FULL_SCREEN: UnderFullScreen = "covered";

/** `true` where the person chose full screen for that view. */
export const ROOM_SIZE_COOKIE = "keeper_room_full";
type Chosen = Readonly<Record<RoomView, boolean>>;

const readChosen = (): Chosen =>
  readFoldFlags(
    readCookies(),
    ROOM_SIZE_COOKIE,
    VIEWS,
    Object.fromEntries(VIEWS.map((view) => [view, false])) as Record<RoomView, boolean>,
  );

export const roomSizeStore = createStore<{ full: Chosen }>()(() => ({ full: readChosen() }));

/** The person chose it. What a small map forces is never told here. */
export function chooseRoomSize(view: RoomView, full: boolean): void {
  if (roomSizeStore.getState().full[view] === full) return;
  // What another window of keeper chose meanwhile, for another view, stays.
  const next = { ...readChosen(), [view]: full };
  roomSizeStore.setState({ full: next });
  persistFold(foldFlagsCookie(ROOM_SIZE_COOKIE, VIEWS, next));
}

/**
 * The view that has full screen this once, whatever the person chose for it: that stays as it is. The room of that view takes it, one
 * that stands already or the one that is about to.
 */
export const fullOnceStore = createStore<{ view: RoomView | null }>()(() => ({ view: null }));

/** Test-only: as a window that has just come up reads it. */
export const readRoomSizesForTest = (): void => roomSizeStore.setState({ full: readChosen() });
