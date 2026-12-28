/**
 * The one thing that needs the person now (all-in-river E04-REQ-02): what the line at the right of a bar
 * says, wherever they are. The gravest first: a recording that runs, one that stands by itself, the keeper
 * account that has to be signed in to or was blocked, no connection to Chats, a sync in trouble, incognito.
 * On an ordinary day there is none.
 *
 * No connection comes before a sync in trouble: it goes by itself, and the row and the flag of Sync go on
 * saying theirs. A file in two versions may wait for days, and would keep the words from the person.
 *
 * {@link needOf} is the whole of the choice, over what the feeds read already. A clock is never part of
 * the words: whoever hears the screen is told of a change once, and not of every second.
 */
import type { PlaceAct, PlaceClock, PlaceVm } from "@/components/graph-journey/places/contract";
import type { DrivesSyncVm } from "@/lib/ipc/gen/DrivesSyncVm";
import { type SyncRead, syncReading } from "./sync-state";

/** The keeper account has to be signed in to again, was blocked, or its settings are of yesterday. */
type AccountNeed = "sign-in" | "blocked" | "account-offline";

export interface Need {
  what: "recording" | "stands" | AccountNeed | "offline" | "sync" | "incognito";
  /** Words that stand alone. */
  text: string;
  /** They are a sentence of the menu's foot, for which the map's bar has no room: what stands of it there. */
  short?: string;
  clock?: PlaceClock;
  /** Ends the recording and saves it. */
  stop?: PlaceAct;
}

export interface Needing {
  /** The place Recordings as it is published, where this device has it. */
  recordings?: Pick<PlaceVm, "reading" | "face">;
  sync: SyncRead;
  /** For every chat, as Settings has it. */
  incognito: boolean;
  /** The keeper account while the foot of the menu speaks of it, in Rust's own words. */
  account?: { state: "needsSignIn" | "blocked" | "offline"; sentence: string } | null;
  /** What the foot of the menu says while no account's chats can be reached. */
  chatsOffline?: string | null;
}

const INCOGNITO: Need = { what: "incognito", text: "Incognito" };

export function needOf({
  recordings,
  sync,
  incognito,
  account = null,
  chatsOffline = null,
}: Needing): Need | null {
  const accountNeed: Need | null = account && {
    what: ACCOUNT_NEED[account.state],
    text: account.sentence,
    short: ACCOUNT_SHORT[account.state],
  };
  // Yesterday's settings do for a day: that is said where there is nothing graver.
  const stale = accountNeed?.what === "account-offline";
  return (
    recordingNeed(recordings) ??
    (stale ? null : accountNeed) ??
    (chatsOffline === null ? null : { what: "offline", text: chatsOffline, short: "Offline" }) ??
    syncNeed(sync) ??
    accountNeed ??
    (incognito ? INCOGNITO : null)
  );
}

const ACCOUNT_NEED = {
  needsSignIn: "sign-in",
  blocked: "blocked",
  offline: "account-offline",
} as const satisfies Record<string, AccountNeed>;

const ACCOUNT_SHORT = {
  needsSignIn: "Sign in",
  blocked: "Account blocked",
  offline: "Account offline",
} as const satisfies Record<keyof typeof ACCOUNT_NEED, string>;

/** What it is called: all it says, and in it what stands on the screen. */
export const needName = ({ text, short = text }: Need): string =>
  text.toLowerCase().includes(short.toLowerCase()) ? text : `${short}. ${text}`;

/** What stands beside `need`: incognito, whatever else there is to say. It is never out of sight while it is on. */
export const besideNeed = (need: Need | null, incognito: boolean): Need | null =>
  incognito && need !== null && need.what !== "incognito" ? INCOGNITO : null;

function recordingNeed(place: Needing["recordings"]): Need | null {
  if (place === undefined) return null;
  const { reading, face } = place;
  const { clock, tone } = reading;
  // One that failed has ended, and a notice says so.
  if (tone === "warn") {
    return clock === undefined
      ? null
      : { what: "stands", text: "Recording paused by itself", clock };
  }
  if (tone !== "live") return null;
  // It begins or is being saved: there is nothing to stop yet, or any more.
  if (clock === undefined)
    return { what: "recording", text: `Recording: ${reading.text.toLowerCase()}` };
  const text = clock.sinceMs === null ? "Recording paused" : "Recording";
  return { what: "recording", text, clock, stop: face.acts.find(({ id }) => id === "finish") };
}

function syncNeed(read: SyncRead): Need | null {
  const { tone, text } = syncReading({ ...read, vm: read.vm && pressing(read.vm, read.offline) });
  if (tone !== "warn") return null;
  // A drive's own name keeps its letters.
  const said = /^(Offline|Not checked)$/.test(text) ? text.toLowerCase() : text;
  return { what: "sync", text: `Sync: ${said}` };
}

/**
 * What of `vm` cannot wait. A link that drops for a moment is no trouble, as it is no notice: only what is offline for long is offline
 * here. Nor is a file in two versions: nothing is lost and nothing stops, it may lie there for weeks, and the line would say so every day.
 * The flag of Sync, its row under `Places` and the notices say it.
 */
const pressing = (vm: DrivesSyncVm, offline: SyncRead["offline"]): DrivesSyncVm => ({
  ...vm,
  domains: vm.domains.map((domain) => ({
    ...domain,
    link:
      domain.link === "offline" && offline[domain.domain] === undefined
        ? "connecting"
        : domain.link,
    drives: domain.drives.map(({ card, ...drive }) => ({
      ...drive,
      card: { ...card, writeBack: card.writeBack && { ...card.writeBack, conflicts: [] } },
    })),
  })),
});
