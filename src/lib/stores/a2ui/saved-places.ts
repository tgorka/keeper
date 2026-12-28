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
import type { A2uiPanelOrigin } from "@/lib/ipc/gen/A2uiPanelOrigin";
import { apart } from "@/lib/stores/a2ui/saved-names";

/** The drive that holds keeper's own logs: nobody writes there. */
const RESERVED_DRIVE = "logs";

/** The longest name of a drive or a person that is shown whole. */
const NAME_SHOWN = 60;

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
  /** The person may change what is on it. */
  readonly writable: boolean;
  /** The domain has a graph (`graphRoot` present). */
  readonly hasGraph: boolean;
}

/** Why no drive takes a panel now. */
export type WhyNoDrive =
  | "not_connected"
  | "reading"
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
  reading: "keeper is still asking the server which drives you have.",
  unreachable: "Your drives cannot be reached right now.",
  old_server: "The drive’s server has to be updated before a panel can be saved there.",
  not_writable: "You may not write to a drive that takes saved panels.",
  readers_unknown: "keeper does not know yet who reads your drives.",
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
    // The names are other people's text: they stand in keeper's own sentences.
    const domainName = apart(known.displayName, NAME_SHOWN);
    const readers = known.members?.map(({ actorId: id, name, me }) => {
      return { id, name: apart(name, NAME_SHOWN), me };
    });
    const place: DrivePlace = {
      server,
      domain,
      drive,
      label: alone.length > 1 ? `${domainName} › ${apart(drive, NAME_SHOWN)}` : domainName,
      own: isOwn(known),
      readers: readers ?? null,
      writable: write.writable,
      hasGraph: Boolean(known.graphRoot),
    };
    return [{ place, known }];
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
  if (state !== "current") return none(state === "reading" ? "reading" : "unreachable");
  if (drives.length === 0) return none("not_connected");
  const said = drives.filter(({ known }) => known.savedPanelsOutside === true);
  if (said.length === 0) return none("old_server");
  const writable = said.filter(({ place }) => place.writable);
  if (writable.length === 0) return none("not_writable");
  const places = writable.map(({ place }) => place).filter(({ readers }) => readers !== null);
  return places.length === 0 ? none("readers_unknown") : { places, why: null };
}

/** The drives saved states are looked for in: the person's own and those this device saved to, reached or not. */
export async function readPlaces(client: Pick<CoreClient, "call">): Promise<readonly DrivePlace[]> {
  const { drives } = await drivesHere(client);
  const used = chosenLast()?.used ?? [];
  return drives.map(({ place }) => place).filter((one) => one.own || used.includes(placeKey(one)));
}

/**
 * Whose `place` is by what its server says now: the person's own alone, or read by others too. `unknown` where the
 * directory is not of now, whatever it said another time.
 */
export async function whoseNow(
  client: Pick<CoreClient, "call">,
  place: DrivePlace,
): Promise<"own" | "others" | "unknown"> {
  const { state, drives } = await drivesHere(client);
  const now = drives.find((one) => placeKey(one.place) === placeKey(place));
  if (state !== "current" || now === undefined || now.place.readers === null) return "unknown";
  return now.place.own ? "own" : "others";
}

/** Who can read a file on `place`, as a sentence; `secluded`: it is kept from agents. */
export function readersSentence({ label, own, readers }: DrivePlace, secluded = false): string {
  if (own) {
    return secluded
      ? "Only you can read this file."
      : `Only you, and agents with access to ${label}, can read this file.`;
  }
  const others = (readers ?? []).filter(({ me }) => !me).map(({ name }) => name);
  const you = readers?.some(({ me }) => me) ? "you, " : "";
  const shown = others.slice(0, 3).join(", ");
  const more = others.length > 3 ? ` and ${others.length - 3} more` : "";
  const who = shown === "" ? "" : ` People: ${you}${shown}${more}.`;
  return `People${secluded ? "" : " and agents"} with access to ${label} can read this file.${who}`;
}

/**
 * What the file on `place` says of who drew the panel, as a sentence; `null` where it says nothing. The
 * conversation's id goes into a file nobody else reads alone (`exported` in `saved-states.ts`).
 */
export function originSentence(
  origin: A2uiPanelOrigin | null,
  { own }: Pick<DrivePlace, "own">,
): string | null {
  const { agent, t3_thread: thread } = origin ?? {};
  if (own && thread !== undefined) {
    return "The file also says who drew this panel, and names the T3 conversation by its id.";
  }
  // A name that holds the id is left out with it.
  const isId = thread !== undefined && agent?.toLowerCase().includes(thread.toLowerCase());
  return agent === undefined || isId ? null : "The file also says which agent drew this panel.";
}

// ── The choice of this device ───────────────────────────────────────────────────────────────────

const COOKIE = "keeper_a2ui_save_place";
const YEAR = 60 * 60 * 24 * 365;

/** How many drives are remembered: what a cookie has room for. */
const USED_MAX = 6;

interface Chosen {
  /** {@link placeKey} of the drive. */
  readonly at: string;
  /** {@link readersMark} of who read it then. */
  readonly readers: string;
  /** Every drive saved to, the last first. */
  readonly used: readonly string[];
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
    const [readers, ...used] = kept.filter((one) => typeof one === "string");
    const [at] = used;
    return at === undefined || readers === undefined ? null : { at, readers, used };
  } catch {
    return null;
  }
}

/** Keeps the person's choice of a drive for this device, with who read it then: neither a name nor a title. */
export async function rememberPlace(place: DrivePlace): Promise<void> {
  const at = placeKey(place);
  const before = (chosenLast()?.used ?? []).filter((one) => one !== at);
  const used = [at, ...before].slice(0, USED_MAX);
  const kept = JSON.stringify([await readersMark(place.readers), ...used]);
  writeCookie(`${COOKIE}=${encodeURIComponent(kept)}; path=/; max-age=${YEAR}; samesite=lax`);
}

/** What is asked of the person before a save. */
export interface PlaceQuestion {
  /**
   * `first`: this device saved to no drive yet, or that one is gone. `readers_changed`: others read it
   * now than when it was chosen. `kept`: the choice stands, and is only shown. The other four are asked at
   * the save itself, which was not done: `readers_differ` from those that were shown; `not_own`, nobody else
   * reads it yet, but it is the person's own drive no more; `graph_changed`, the drive got or lost its graph
   * meanwhile; and `gone`, the drive takes no panel any more.
   */
  readonly why:
    | "first"
    | "readers_changed"
    | "kept"
    | "readers_differ"
    | "not_own"
    | "graph_changed"
    | "gone";
  /** What is proposed; `null` where the person has to say it: never a drive others read. */
  readonly place: DrivePlace | null;
  /** Of `gone`: why no drive takes one, where none does. */
  readonly none?: WhyNoDrive;
}

/**
 * Whether `shown` is still what the person was told as they pressed `Save state`: the drive, its server's yes and
 * who reads it. Else the question to ask anew, over the drives there are now.
 */
export async function askedAtTheSave(
  client: Pick<CoreClient, "call">,
  shown: DrivePlace,
): Promise<
  | { readonly same: DrivePlace }
  | { readonly places: readonly DrivePlace[]; readonly question: PlaceQuestion }
> {
  const { places, why } = await savePlaces(client);
  const now = places.find((place) => placeKey(place) === placeKey(shown));
  if (now === undefined) {
    return { places, question: { why: "gone", place: null, ...(why && { none: why }) } };
  }
  const [before, after] = await Promise.all([readersMark(shown.readers), readersMark(now.readers)]);
  if (before !== after) return { places, question: { why: "readers_differ", place: null } };
  // What the file says of its panel was made for a drive of the person's own.
  if (shown.own && !now.own) return { places, question: { why: "not_own", place: null } };
  // What the form promised about the graph was made for the drive as shown.
  if (shown.hasGraph !== now.hasGraph) {
    return { places, question: { why: "graph_changed", place: null } };
  }
  return { same: now };
}

export async function askedPlace(places: readonly DrivePlace[]): Promise<PlaceQuestion> {
  const own = places.find((place) => place.own) ?? null;
  const last = chosenLast();
  const chosen = last && places.find((place) => placeKey(place) === last.at);
  if (!last || !chosen) return { why: "first", place: own };
  if ((await readersMark(chosen.readers)) === last.readers) return { why: "kept", place: chosen };
  return { why: "readers_changed", place: null };
}
