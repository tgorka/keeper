/**
 * Where a panel may be saved (D-125): the drives of this device whose server said that it knows a saved
 * panel for outside content, with who reads them, and the one chosen last.
 *
 * Only a plain yes of a server that answers now counts. Silence, an older server and no connection are a
 * no, and the state is kept on this device instead. A drive is the person's own when its directory names
 * them and nobody else; any other is saved to by a plain choice, asked again when its readers change.
 */
import { readCookies, writeCookie } from "@/components/ui/cookie-writer";
import type { CoreClient } from "@/lib/core";
import type { DomainAnswer } from "@/lib/core/gen/modules/accounts";
import { filesReadonlyRoots } from "@/lib/ipc/client";

/** The drive that holds keeper's own logs: nobody writes there. */
const RESERVED_DRIVE = "logs";

export interface Reader {
  readonly id: string;
  readonly name: string;
  readonly me: boolean;
}

/** A drive of this device. */
export interface DrivePlace {
  readonly server: string;
  readonly domain: string;
  readonly drive: string;
  /** What a person calls it. */
  readonly label: string;
  /** The person's own alone. */
  readonly own: boolean;
  /** Who reads it; `null` while its directory is not on this device. */
  readonly readers: readonly Reader[] | null;
}

/** Why no drive takes a panel now. */
export type WhyNoDrive =
  | "not_connected"
  | "unreachable"
  | "old_server"
  | "not_writable"
  | "readers_unknown"
  | "unread";

export interface SavePlaces {
  /** The own one first. */
  readonly places: readonly DrivePlace[];
  /** Set where {@link places} is empty. */
  readonly why: WhyNoDrive | null;
}

const WHY_NO_DRIVE: Record<WhyNoDrive, string> = {
  not_connected: "This device is not connected to a drive.",
  unreachable: "The drive cannot be reached right now.",
  old_server: "The drive’s server has to be updated before a panel can be saved there.",
  not_writable: "You may not write to any drive here.",
  readers_unknown: "keeper does not know yet who reads the drive.",
  unread: "keeper could not read which drives there are.",
};

export const whyNoDrive = (why: WhyNoDrive): string => WHY_NO_DRIVE[why];

export const placeKey = ({
  server,
  domain,
  drive,
}: Pick<DrivePlace, "server" | "domain" | "drive">) => JSON.stringify([server, domain, drive]);

const isOwn = ({ kind, members }: DomainAnswer): boolean =>
  kind === "personal" && members?.length === 1 && members[0]?.me === true;

/** Every drive this device holds, and what is known of each; the own ones first. */
async function drivesHere(client: Pick<CoreClient, "call">) {
  const [told, { domains: bound }, roots] = await Promise.all([
    client.call("accounts.domains", {}),
    client.call("app.domains", {}),
    filesReadonlyRoots(),
  ]);
  const drives = roots.flatMap(({ domain, drive, write }) => {
    const server = bound.find((one) => one.domain === domain)?.server;
    const known = told.domains.find((one) => one.name === domain);
    if (server === undefined || known === undefined || drive === RESERVED_DRIVE) return [];
    const alone = roots.filter((one) => one.domain === domain && one.drive !== RESERVED_DRIVE);
    const place: DrivePlace = {
      server,
      domain,
      drive,
      label: alone.length > 1 ? `${known.displayName} › ${drive}` : known.displayName,
      own: isOwn(known),
      readers: known.members?.map(({ actorId: id, name, me }) => ({ id, name, me })) ?? null,
    };
    return [{ place, known, writable: write.writable }];
  });
  drives.sort(
    (a, b) =>
      Number(b.place.own) - Number(a.place.own) || a.place.label.localeCompare(b.place.label),
  );
  return { state: told.state, drives };
}

/** The drives a panel may be saved to now, or why there is none. */
export async function savePlaces(client: Pick<CoreClient, "call">): Promise<SavePlaces> {
  const none = (why: WhyNoDrive): SavePlaces => ({ places: [], why });
  const { state, drives } = await drivesHere(client);
  if (state === "notConnected" || state === "removed") return none("not_connected");
  // What is shown while the server is asked, or cannot be, is what it said another time.
  if (state !== "current") return none("unreachable");
  if (drives.length === 0) return none("not_connected");
  const said = drives.filter(({ known }) => known.savedPanelsOutside === true);
  if (said.length === 0) return none("old_server");
  const writable = said.filter((one) => one.writable);
  if (writable.length === 0) return none("not_writable");
  const places = writable.map(({ place }) => place).filter(({ readers }) => readers !== null);
  return places.length === 0 ? none("readers_unknown") : { places, why: null };
}

/** The drives saved states are looked for in: the person's own and the one chosen last, reached or not. */
export async function readPlaces(client: Pick<CoreClient, "call">): Promise<readonly DrivePlace[]> {
  const { drives } = await drivesHere(client);
  const last = chosenLast();
  return drives
    .map(({ place }) => place)
    .filter((place) => place.own || (last !== null && last.at === placeKey(place)));
}

/** Who reads `place`, as a sentence. */
export function readersSentence({ label, own, readers }: DrivePlace): string {
  if (own) return `Only you, and agents with access to ${label}, can read this file.`;
  const others = (readers ?? []).filter(({ me }) => !me).map(({ name }) => name);
  const shown = others.slice(0, 3).join(", ");
  const more = others.length > 3 ? ` and ${others.length - 3} more` : "";
  const who = shown === "" ? "" : ` People: you, ${shown}${more}.`;
  return `People and agents with access to ${label} can read this file.${who}`;
}

// ── The choice of this device ───────────────────────────────────────────────────────────────────

const COOKIE = "keeper_a2ui_save_place";
const YEAR = 60 * 60 * 24 * 365;

interface Chosen {
  /** {@link placeKey} of the drive. */
  readonly at: string;
  /** {@link readersMark} of who read it then. */
  readonly readers: string;
}

/** A mark of who reads a drive, of which nobody is read back. */
async function readersMark(readers: DrivePlace["readers"]): Promise<string> {
  const ids = (readers ?? []).map(({ id }) => id).sort();
  const sum = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(JSON.stringify(ids)));
  return [...new Uint8Array(sum).subarray(0, 12)]
    .map((byte) => byte.toString(16).padStart(2, "0"))
    .join("");
}

function chosenLast(): Chosen | null {
  const pair = readCookies()
    .split("; ")
    .find((one) => one.startsWith(`${COOKIE}=`));
  if (pair === undefined) return null;
  try {
    const kept: unknown = JSON.parse(decodeURIComponent(pair.slice(COOKIE.length + 1)));
    if (!Array.isArray(kept)) return null;
    const [at, readers] = kept as unknown[];
    return typeof at === "string" && typeof readers === "string" ? { at, readers } : null;
  } catch {
    return null;
  }
}

/** Keeps the person's choice of a drive for this device, with who read it then: neither a name nor a title. */
export async function rememberPlace(place: DrivePlace): Promise<void> {
  const kept = JSON.stringify([placeKey(place), await readersMark(place.readers)]);
  writeCookie(`${COOKIE}=${encodeURIComponent(kept)}; path=/; max-age=${YEAR}; samesite=lax`);
}

/** What is asked of the person before a save. */
export interface PlaceQuestion {
  /**
   * `first`: this device saved to no drive yet, or that one is gone. `readers_changed`: others read it
   * now than when it was chosen. `kept`: the choice stands, and is only shown.
   */
  readonly why: "first" | "readers_changed" | "kept";
  /** What is proposed; `null` where the person has to say it: never a drive others read. */
  readonly place: DrivePlace | null;
}

export async function askedPlace(places: readonly DrivePlace[]): Promise<PlaceQuestion> {
  const own = places.find((place) => place.own) ?? null;
  const last = chosenLast();
  const chosen = last && places.find((place) => placeKey(place) === last.at);
  if (!last || !chosen) return { why: "first", place: own };
  if ((await readersMark(chosen.readers)) === last.readers) return { why: "kept", place: chosen };
  return { why: "readers_changed", place: null };
}
