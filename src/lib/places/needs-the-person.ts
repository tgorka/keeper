/**
 * The one thing that needs the person now (all-in-river E04-REQ-02): what the line at the right of a bar
 * says, wherever they are. On an ordinary day there is none.
 *
 * First what the person can mend: a recording that runs, or runs and hears nothing, one that stands by itself, the keeper account that
 * has to be signed in to, a sync in trouble. Then what passes: the chats offline. Last what stands for weeks
 * and nobody at this computer can change: the keeper account blocked, its settings of yesterday. Then
 * incognito, which stands beside every other as well. Drives and chats that are offline together are one
 * trouble, and one word.
 *
 * {@link needOf} is the whole of the choice, over what the feeds read already. A clock is never part of
 * the words: whoever hears the screen is told of a change once, and not of every second.
 */
import type { PlaceAct, PlaceClock, PlaceVm } from "@/components/graph-journey/places/contract";
import { listedDrives, STATE_LOOK, type SyncRead, syncReading } from "./sync-state";

/** The keeper account has to be signed in to again, was blocked, or its settings are of yesterday. */
type AccountNeed = "sign-in" | "blocked" | "account-offline";

export interface Need {
  what: "recording" | "silent" | "stands" | AccountNeed | "offline" | "sync" | "incognito";
  /** Words that stand alone. */
  text: string;
  /** They are longer than the map's bar has room for: what stands of them there. */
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

/** The default's, as its switch is called: an account or a chat may have its own. */
const INCOGNITO: Need = { what: "incognito", text: "Incognito by default", short: "Incognito" };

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
  const chats: Need | null =
    chatsOffline === null ? null : { what: "offline", text: chatsOffline, short: "Offline" };
  const drives = pressing(sync);
  return (
    recordingNeed(recordings) ??
    (accountNeed?.what === "sign-in" ? accountNeed : null) ??
    (chats !== null && isOnlyOffline(drives) ? chats : syncNeed(drives)) ??
    chats ??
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
  const stop = face.acts.find(({ id }) => id === "finish");
  if (tone === "warn") {
    // One that failed has ended, and a notice says so.
    if (clock === undefined) return null;
    if (clock.sinceMs === null)
      return { what: "stands", text: "Recording paused by itself", clock };
    // It runs and loses something with each second, as its flag says: those words, and no time beside them.
    return { what: "silent", text: reading.text, stop };
  }
  if (tone !== "live") return null;
  // It begins or is being saved: there is nothing to stop yet, or any more.
  if (clock === undefined)
    return { what: "recording", text: `Recording: ${reading.text.toLowerCase()}` };
  const text = clock.sinceMs === null ? "Recording paused" : "Recording";
  return { what: "recording", text, clock, stop };
}

function syncNeed(read: SyncRead): Need | null {
  const { tone, text } = syncReading(read);
  if (tone !== "warn") return null;
  // A drive's own name keeps its letters.
  const said = /^(Offline|Not checked)$/.test(text) ? text.toLowerCase() : text;
  return { what: "sync", text: `Sync: ${said}` };
}

/** Whether every drive in trouble is out of reach and nothing more. */
function isOnlyOffline(read: SyncRead): boolean {
  const troubled = listedDrives(read).filter(({ state }) => STATE_LOOK[state.kind].tone === "warn");
  return troubled.length > 0 && troubled.every(({ state }) => state.kind === "offline");
}

/**
 * What of `read` cannot wait. A link that drops for a moment is no trouble, as it is no notice: only what is offline for long is offline
 * here. Nor is a file in two versions: nothing is lost and nothing stops, it may lie there for weeks, and the line would say so every day.
 * The flag of Sync, its row under `Places` and the notices say it.
 */
const pressing = (read: SyncRead): SyncRead => ({
  ...read,
  vm: read.vm && {
    ...read.vm,
    domains: read.vm.domains.map((domain) => ({
      ...domain,
      link:
        domain.link === "offline" && read.offline[domain.domain] === undefined
          ? "connecting"
          : domain.link,
      drives: domain.drives.map(({ card, ...drive }) => ({
        ...drive,
        card: { ...card, writeBack: card.writeBack && { ...card.writeBack, conflicts: [] } },
      })),
    })),
  },
});
