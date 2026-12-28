/**
 * The sessions that list a room or a person, where a session's lists lead, and the person's act of
 * adding to one or taking out of it (D-53). The People place, the Companion place and an open room ask
 * here; nothing else reads a session's lists.
 *
 * The lists are the frontmatter of a session's `README.md` (`docs/sessions.md`), read from the graph
 * on this device: text that whoever may write to the drive has written. So an address or a path is
 * shown as it stands there, opens nothing by itself, and is of its own drive alone; what leads nowhere
 * is said and stays.
 */
import { getCurrentWindow } from "@tauri-apps/api/window";
import { toast } from "sonner";
import { createStore } from "zustand/vanilla";
import { askGraph } from "@/lib/ask-graph";
import { coreClient, isCoreError } from "@/lib/core";
import type { DomainVm } from "@/lib/core/gen/operations";
import {
  filesReadonlyGet,
  filesReadonlyList,
  filesReadonlyRoots,
  filesReadonlyText,
  filesRoles,
} from "@/lib/ipc/client";
import type { AddressVm } from "@/lib/ipc/gen/AddressVm";
import type { SessionLinkKey } from "@/lib/ipc/gen/SessionLinkKey";
import { roomsAt, roomUris } from "@/lib/ipc/messenger/addresses";
import { sessionLinksEdit } from "@/lib/ipc/messenger/session-links";
import { nodeLink, parseKeeperLink, pathLink } from "@/lib/links/keeper-link";
import { accountsStore } from "@/lib/stores/accounts";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { syncErrorMessage } from "@/lib/stores/sync";
import type { Person, RoomRef, SessionLinks } from "./contract";
import { logCode } from "./people";
import { mayBeRead } from "./readers";

/** A session as its drive holds it. */
export interface SessionHere extends SessionLinks {
  /** The server holding this session's drive, when known. */
  server?: string;
  /** The drive's name in its domain: the root its `people` are written from. */
  drive: string;
  /** Its folder's name: `2026-08-10-keeper`. */
  folder: string;
  /** Its stone on the map: its folder's link, or its README's while the folder is not there. */
  stone: string;
}

/** What was read, and the drives that could not be, or not whole. */
export interface SessionsRead<S = SessionHere> {
  sessions: readonly S[];
  unread: readonly string[];
}

/**
 * `round` rises when a list was changed here, or turned out to be another: who shows one reads it
 * again. `gone` rises when an account signed out: what was read before may name its rooms, so whoever
 * keeps it lets go of it at once, and need not be seen to do so.
 */
export const sessionLinksStore = createStore<{ round: number; gone: number }>()(() => ({
  round: 0,
  gone: 0,
}));
accountsStore.subscribe(({ accounts }, before) => {
  const left = before.accounts.some(
    ({ accountId }) => !accounts.some((one) => one.accountId === accountId),
  );
  // Whose rooms an address leads to is another answer with every account that comes or goes.
  if (!left && accounts.length === before.accounts.length) return;
  sessionLinksStore.setState(({ round, gone }) => ({
    round: round + 1,
    gone: left ? gone + 1 : gone,
  }));
});
const readAgain = () => sessionLinksStore.setState(({ round }) => ({ round: round + 1 }));

const RECORD = "README.md";
/** A session's folder in a sessions folder (`keeper-sessions`'s `model::classify`): zone, state, name. */
const SESSION = /^(?:(.*)\/)?(?:(active)|archive\/\d+)\/([^/._][^/]*)$/;
const SESSIONS_ROLE = "sessions";

/** The session's folder that `path` is; nothing in a session, or in an archive, is one. */
function sessionIn(path: string): { zone: string; active: boolean; name: string } | null {
  const [, zone = "", active, name] = SESSION.exec(path) ?? [];
  if (name === undefined || /(?:^|\/)(?:active|archive)(?:\/|$)/.test(zone)) return null;
  return { zone, active: active !== undefined, name };
}

/**
 * keeper's main window: the one that shows the map itself, may ask a drive for its roles and may write
 * to it. The messages window may do none of that.
 */
export const inMainWindow = (): boolean =>
  !("__TAURI_INTERNALS__" in window) || getCurrentWindow().label === "main";
/** The most rows the operation answers at once, and the most a drive is read for. */
const PAGE = 1000;
const MOST_FILES = 10 * PAGE;

// ── The drive ────────────────────────────────────────────────────────────────────────────────

/** An entry of a drive as `files.ls` lists it. */
interface Entry {
  id: string;
  drive: string;
  path: string;
  name: string;
  file: boolean;
  /** Rises with every change of the entry on its drive, whoever makes it. */
  revision: string;
  node: { id: string; title: string } | null;
}

interface Folder extends Entry {
  entries: Entry[];
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null;

function entryOf(raw: unknown): Entry[] {
  if (!isRecord(raw)) return [];
  const { id, drive, path, name, kind, node, revision } = raw;
  if (![id, drive, path, name, revision].every((text) => typeof text === "string")) return [];
  const mark = isRecord(node) && typeof node.id === "string" ? node : null;
  return [
    {
      id: String(id),
      drive: String(drive),
      path: String(path),
      name: String(name),
      file: kind === "file",
      revision: String(revision),
      node: mark && { id: String(mark.id), title: String(mark.title ?? "") },
    },
  ];
}

/** A folder of a drive and what is in it; `null` when there is none. */
async function folderAt(
  target: DomainVm,
  where: { entry: string } | { drive: string; path: string },
): Promise<Folder | null> {
  try {
    const answer: unknown = await coreClient().call("files.ls", { target, ...where });
    if (!isRecord(answer) || !Array.isArray(answer.entries)) return null;
    const [folder] = entryOf(answer.folder);
    return folder === undefined ? null : { ...folder, entries: answer.entries.flatMap(entryOf) };
  } catch (raw: unknown) {
    const none = isCoreError(raw) && (raw.code === "NOT_FOUND" || raw.reason === "not_a_folder");
    if (none) return null;
    throw raw;
  }
}

/** The entry a folder's node names: `files:<domain>/<entry>`, of its own domain. */
function directoryIn({ domain }: DomainVm, value: unknown): string | null {
  const own = `files:${domain}/`;
  return typeof value === "string" && value.startsWith(own) ? value.slice(own.length) : null;
}

/** A document where it stands: its entry and the folder that holds it. */
interface Place {
  entry: Entry;
  folder: Folder;
}

/** Where the document `node` stands, or `null`. */
async function documentAt(target: DomainVm, node: string): Promise<Place | null> {
  const { rows } = await askGraph(coreClient(), {
    target,
    query:
      "MATCH (folder:Folder)-[:contains]->(file:File) WHERE file.id = $id RETURN folder.`okf:directory`",
    params: JSON.stringify({ id: node }),
  });
  for (const [cell] of rows) {
    const directory = directoryIn(target, cell.value);
    const folder = directory === null ? null : await folderAt(target, { entry: directory });
    const entry = folder?.entries.find((one) => one.node?.id === node);
    if (folder && entry) return { entry, folder };
  }
  return null;
}

/** The path of a note from its drive's root: how a session's `people` write it. */
export async function pathOfNote({
  domain,
  node,
}: Pick<Person, "domain" | "node">): Promise<string | null> {
  const [target] = await domainsHere(domain);
  if (target === undefined) return null;
  return (await documentAt(target, node))?.entry.path ?? null;
}

async function domainsHere(only?: string): Promise<DomainVm[]> {
  const { domains } = await coreClient().call("app.domains", {});
  const here = new Set(domains.map(driveKey));
  for (const drive of kept.keys()) if (!here.has(drive)) kept.delete(drive);
  return domains.filter(({ domain }) => only === undefined || domain === only);
}

// ── The lists ────────────────────────────────────────────────────────────────────────────────

/** A document whose frontmatter has one of the lists. Which file it is, its folder's listing says. */
interface Candidate {
  target: DomainVm;
  node: string;
  title: string;
  /** The folder's entry. */
  folder: string;
  rooms: string[];
  people: string[];
  projects: string[];
}

/** The keys of a session's lists. */
type ListKey = SessionLinkKey | "t3_projects";
const LISTS = (["rooms", "people", "t3_projects"] as const satisfies ListKey[]).map(
  (key) => `file.\`okf:extra\`.${key}`,
);
/**
 * The documents with `key`, whatever they are: the graph knows a title and a frontmatter, and not a
 * file's name. Asked for one key, for `people` may stand in any note.
 */
const listsQuery = (key: ListKey, skip: number) =>
  [
    "MATCH (folder:Folder)-[:contains]->(file:File)",
    `WHERE file.\`okf:extra\`.${key} IS NOT NULL`,
    `RETURN file.id, file.title, folder.\`okf:directory\`, ${LISTS.join(", ")}`,
    `ORDER BY file.id SKIP ${skip}`,
  ].join("\n");

/** A list as frontmatter may hold it: one text stands for a list of one. */
function texts(value: unknown): string[] {
  const all: unknown[] = Array.isArray(value) ? value : [value];
  return all
    .filter((one) => typeof one === "string" || typeof one === "number")
    .map(String)
    .filter((one) => one.trim() !== "");
}

async function listsIn(
  target: DomainVm,
  key: ListKey,
): Promise<{ held: Candidate[]; whole: boolean }> {
  const held: Candidate[] = [];
  let [read, more] = [0, true];
  while (more && read < MOST_FILES) {
    const answer = await askGraph(coreClient(), {
      target,
      query: listsQuery(key, read),
      limit: PAGE,
    });
    if (answer.problem != null) throw new Error(answer.problem.message);
    for (const [node, title, directory, rooms, people, projects] of answer.rows) {
      const folder = directoryIn(target, directory.value);
      if (typeof node.value !== "string" || folder === null) continue;
      held.push({
        target,
        node: node.value,
        title: typeof title.value === "string" ? title.value : "",
        folder,
        rooms: texts(rooms.value),
        people: texts(people.value),
        projects: texts(projects.value),
      });
    }
    read += answer.rows.length;
    more = answer.truncated && answer.rows.length > 0;
  }
  return { held, whole: !more };
}

/**
 * What was read of each drive's lists, by the revision its graph had then: another chat asks the same.
 * It goes with the drive, and whenever this device's domains or the person's accounts change; a drive
 * that does not answer is read anew too, for nobody says that it is the same one that comes back.
 */
type Kept = Map<ListKey, { revision: string; read: ReturnType<typeof listsIn> }>;
let kept = new Map<string, Kept>();
/** Another map, so that what is being read now, of the drives before, is not kept among the new ones. */
const forget = () => {
  kept = new Map();
};
const driveKey = ({ server, domain }: DomainVm) => JSON.stringify([server, domain]);
shellRegistryStore.subscribe(forget);
accountsStore.subscribe((now, before) => {
  if (now.accounts !== before.accounts) forget();
});

/** The revision of a drive's graph on this device, from a question that is only checked and answers no row. */
async function revisionHere(target: DomainVm): Promise<string> {
  const { revision } = await coreClient().call("graph.cypher", {
    target,
    query: "RETURN 1",
    check: true,
  });
  return revision;
}

/** {@link listsIn}, read again only when the drive's graph moved. */
async function listsOf(target: DomainVm, key: ListKey): ReturnType<typeof listsIn> {
  const drive = driveKey(target);
  const here = kept;
  try {
    const revision = await revisionHere(target);
    const had = here.get(drive)?.get(key);
    if (had?.revision === revision) return await had.read;
    // Kept before it is read: whoever asks meanwhile waits for the same answer. One that is newer than
    // `revision` is read once more, and never the other way round.
    const read = listsIn(target, key);
    here.set(drive, (here.get(drive) ?? new Map()).set(key, { revision, read }));
    return await read;
  } catch (raw: unknown) {
    here.delete(drive);
    throw raw;
  }
}

/** The documents with `key` in every drive here, or in `only` one domain's. */
async function lists(
  key: ListKey,
  only?: string,
): Promise<{ held: Candidate[]; unread: string[] }> {
  const asked = await domainsHere(only);
  if (only !== undefined && asked.length === 0) return { held: [], unread: [only] };
  const read = await Promise.allSettled(asked.map((target) => listsOf(target, key)));
  const held: Candidate[] = [];
  const unread: string[] = [];
  read.forEach((one, at) => {
    if (one.status === "fulfilled") held.push(...one.value.held);
    else logCode("sessions.lists")(one.reason);
    if (one.status === "rejected" || !one.value.whole) unread.push(asked[at].domain);
  });
  return { held, unread };
}

/** Whether `zone` is where a drive keeps its sessions, as far as this window may know. */
type Zones = (domain: string, drive: string, zone: string) => Promise<boolean>;

/** Each drive is asked for its roles once in one reading; one this device gives none to says nothing. */
function zonesAsked(): Zones {
  const asked = new Map<string, Promise<string | undefined>>();
  return async (domain, drive, zone) => {
    if (!inMainWindow()) return true;
    const key = JSON.stringify([domain, drive]);
    const role = asked.get(key) ?? filesRoles(domain, drive).then((roles) => roles[SESSIONS_ROLE]);
    asked.set(key, role);
    const kept = await role.catch((raw: unknown) => {
      logCode("sessions.zone")(raw);
      return undefined;
    });
    return kept === undefined || kept === zone;
  };
}

/** The session whose README `one` is; `null` when it is any other file. */
async function sessionOf(one: Candidate, inZone: Zones): Promise<SessionHere | null> {
  const folder = await folderAt(one.target, { entry: one.folder });
  const readme = folder?.entries.find(({ node }) => node?.id === one.node);
  const place = sessionIn(folder?.path ?? "");
  if (!folder || readme?.name !== RECORD || place === null) return null;
  const { server, domain } = one.target;
  const { zone, active, name } = place;
  if (!(await inZone(domain, folder.drive, zone))) return null;
  return {
    server,
    domain,
    node: one.node,
    // A README with no title of its own is called after its file.
    title: /^(readme)?$/i.test(one.title.trim()) ? name : one.title,
    active,
    rooms: one.rooms,
    people: one.people,
    projects: one.projects,
    drive: folder.drive,
    folder: name,
    stone: nodeLink(domain, folder.node?.id ?? one.node),
  };
}

/** The newest active one first: a session's folder begins with its date. */
const newestFirst = (a: SessionHere, b: SessionHere) =>
  Number(b.active) - Number(a.active) ||
  (a.folder === b.folder ? 0 : a.folder < b.folder ? 1 : -1) ||
  (a.domain < b.domain ? -1 : 1);

/** The sessions among `held`, one folder looked at after another: they are few. */
async function sessionsAmong(
  held: readonly Candidate[],
  unread: readonly string[],
): Promise<SessionsRead> {
  const sessions: SessionHere[] = [];
  const failed = new Set(unread);
  const inZone = zonesAsked();
  for (const one of held) {
    try {
      const session = await sessionOf(one, inZone);
      if (session !== null) sessions.push(session);
    } catch (raw: unknown) {
      logCode("sessions.folder")(raw);
      failed.add(one.target.domain);
    }
  }
  return { sessions: sessions.sort(newestFirst), unread: [...failed] };
}

/** A session that lists a room, with the ways it writes that room's address. */
export interface RoomSession extends SessionHere {
  written: readonly string[];
}

/** The sessions that list the room `roomId`, in every drive here. */
export async function sessionsOfRoom(roomId: string): Promise<SessionsRead<RoomSession>> {
  const { held, unread } = await lists("rooms");
  const listing = held.filter(({ rooms }) => rooms.length > 0);
  if (listing.length === 0) return { sessions: [], unread };
  const addresses = [...new Set(listing.flatMap(({ rooms }) => rooms))];
  const [own, ...uris] = await roomUris([roomId, ...addresses]);
  const same = new Set(addresses.filter((_, at) => uris[at] !== null && uris[at] === own));
  const leads = (rooms: readonly string[]) => [
    ...new Set(rooms.filter((address) => same.has(address))),
  ];
  const found = await sessionsAmong(
    listing.filter(({ rooms }) => leads(rooms).length > 0),
    unread,
  );
  return {
    ...found,
    sessions: found.sessions.map((one) => ({ ...one, written: leads(one.rooms) })),
  };
}

/** The sessions that list a person's note: of the drive the note is in, and of no other. */
async function sessionsOfPerson({ domain, node }: Person): Promise<SessionsRead> {
  const { held, unread } = await lists("people", domain);
  const listing = held.filter(({ people }) => people.length > 0);
  if (listing.length === 0) return { sessions: [], unread };
  const note = await documentAt(listing[0].target, node);
  if (note === null) return { sessions: [], unread };
  const { path, drive } = note.entry;
  const found = await sessionsAmong(
    listing.filter(({ people }) => people.includes(path)),
    unread,
  );
  return { ...found, sessions: found.sessions.filter((one) => one.drive === drive) };
}

/** `harbor`, or `harbor and family`. */
const named = (names: readonly string[]) =>
  names.length < 2
    ? names.join("")
    : `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;

export const unreadSentence = (unread: readonly string[]): string =>
  `keeper could not read every session of ${named(unread)}.`;

/**
 * The sessions that list `of`, the newest active one first; a person's are of their note's drive
 * alone. Rejects with an `Error` whose message is the sentence to show when they could not be read.
 */
export async function sessionsOf(of: Person | RoomRef): Promise<readonly SessionLinks[]> {
  const { sessions, unread } =
    "roomId" in of ? await sessionsOfRoom(of.roomId) : await sessionsOfPerson(of);
  if (sessions.length === 0 && unread.length > 0) throw new Error(unreadSentence(unread));
  return sessions;
}

// ── Where the lists lead ─────────────────────────────────────────────────────────────────────

/** An entry of `rooms`; `at` is what its address is, `null` while that could not be asked. */
export interface RoomLink {
  session: SessionHere;
  written: string;
  at: AddressVm | null;
}

/**
 * An entry of `people`: a note that is `here` (`link` is `null` while the map has no node for it), not
 * there (`gone`), a path that leaves the drive and is not followed (`outside`), or one that could not
 * be looked for now (`unread`).
 */
export type PersonLink = { session: SessionHere; written: string } & (
  | { state: "here"; name: string; link: string | null }
  | { state: "gone" | "outside" | "unread" }
);

/** What a project's sessions lead to. */
export interface ProjectLinks {
  /** Those that name it and are active, else the last that did. */
  sessions: readonly SessionHere[];
  rooms: readonly RoomLink[];
  people: readonly PersonLink[];
  /** How many entries are in the lists beside these. */
  more: number;
}

/** The most entries of one list that are followed: a list may hold anything. */
export const MOST_FOLLOWED = 10;

/**
 * Whether `written` is a path from a drive's root and stays in it, by the rule of keeper's links: no
 * `..`, none that begins at another root, no address.
 */
export const staysInside = (domain: string, written: string): boolean =>
  parseKeeperLink(pathLink(domain, written))?.path === written;

type Folders = (session: SessionHere, path: string) => Promise<Folder | null>;

async function followed(
  session: SessionHere,
  written: string,
  folders: Folders,
): Promise<PersonLink> {
  const entry = { session, written };
  if (!staysInside(session.domain, written)) return { ...entry, state: "outside" };
  try {
    const folder = await folders(session, written.slice(0, Math.max(0, written.lastIndexOf("/"))));
    const note = folder?.entries.find(({ path, file }) => file && path === written);
    if (note === undefined) return { ...entry, state: "gone" };
    const { node, name } = note;
    const link = node && nodeLink(session.domain, node.id);
    return { ...entry, state: "here", name: node?.title.trim() || name, link };
  } catch (raw: unknown) {
    logCode("sessions.person")(raw);
    return { ...entry, state: "unread" };
  }
}

/** Each folder of a drive is listed once in one reading. */
function listedOnce(targets: readonly DomainVm[]): Folders {
  const read = new Map<string, Promise<Folder | null>>();
  return ({ domain, drive }, path) => {
    const key = JSON.stringify([domain, drive, path]);
    const target = targets.find((one) => one.domain === domain);
    if (target === undefined) return Promise.resolve(null);
    const listing = read.get(key) ?? folderAt(target, { drive, path });
    read.set(key, listing);
    return listing;
  };
}

/** What each of `projects`, by its key (`ThreadProjectVm.key`), leads to through its sessions. */
export async function projectLinks(projects: readonly string[]): Promise<{
  of: Readonly<Record<string, ProjectLinks>>;
  unread: readonly string[];
}> {
  const { held, unread } = await lists("t3_projects");
  const binding = held.filter((one) => one.projects.some((key) => projects.includes(key)));
  const found = await sessionsAmong(binding, unread);
  const chosen = projects.flatMap((key): [string, SessionHere[]][] => {
    const all = found.sessions.filter((one) => one.projects.includes(key));
    const active = all.filter((one) => one.active);
    return all.length === 0 ? [] : [[key, active.length > 0 ? active : all.slice(0, 1)]];
  });

  const entries = (sessions: readonly SessionHere[], list: "rooms" | "people") =>
    sessions.flatMap((session) => session[list].map((written) => ({ session, written })));
  const addresses = new Set(
    chosen.flatMap(([, sessions]) =>
      entries(sessions, "rooms")
        .slice(0, MOST_FOLLOWED)
        .map(({ written }) => written),
    ),
  );
  let read: AddressVm[] | null = [];
  if (addresses.size > 0) {
    read = await roomsAt([...addresses]).catch((raw: unknown) => {
      logCode("sessions.rooms")(raw);
      return null;
    });
  }
  const at = new Map(read?.map((one) => [one.address, one]));
  const folders = listedOnce(held.map(({ target }) => target));

  const of: Record<string, ProjectLinks> = {};
  for (const [key, sessions] of chosen) {
    const [rooms, people] = [entries(sessions, "rooms"), entries(sessions, "people")];
    const shown = rooms
      .slice(0, MOST_FOLLOWED)
      .map((one): RoomLink => ({ ...one, at: at.get(one.written) ?? null }));
    of[key] = {
      sessions,
      // One room listed twice is one room.
      rooms: shown.filter(
        ({ at: room, written }, index) =>
          shown.findIndex((other) =>
            room?.uri ? other.at?.uri === room.uri : other.written === written,
          ) === index,
      ),
      people: await Promise.all(
        people
          .slice(0, MOST_FOLLOWED)
          .map(({ session, written }) => followed(session, written, folders)),
      ),
      more: Math.max(0, rooms.length - MOST_FOLLOWED) + Math.max(0, people.length - MOST_FOLLOWED),
    };
  }
  return { of, unread: found.unread };
}

/** The most letters shown of an address or a path. */
const MOST_LETTERS = 300;

/**
 * An address or a path as it stands in a README, for a person to read: a sign that is drawn as nothing
 * or turns the letters around it is written out, so what is seen is what is there.
 */
export function asWritten(text: string): string {
  const seen = text.replace(
    /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu,
    (sign) => `⟨U+${(sign.codePointAt(0) ?? 0).toString(16).toUpperCase().padStart(4, "0")}⟩`,
  );
  return seen.length > MOST_LETTERS ? `${seen.slice(0, MOST_LETTERS)}…` : seen;
}

// ── The person's act ─────────────────────────────────────────────────────────────────────────

/** An active session a room or a person can be added to. */
export interface SessionChoice {
  domain: string;
  drive: string;
  /** Its folder's path in the drive. */
  path: string;
  /** Its folder's name: `2026-08-10-keeper`. */
  name: string;
}

/** The sessions folders of the drives that may be written here. keeper's main window alone may ask. */
async function sessionsFolders(
  only?: string,
): Promise<{ domain: string; drive: string; path: string }[]> {
  const roots = (await filesReadonlyRoots()).filter(
    ({ domain, write }) => write.writable && (only === undefined || domain === only),
  );
  const found = await Promise.all(
    roots.map(async ({ domain, drive }) => {
      const path = (await filesRoles(domain, drive))[SESSIONS_ROLE];
      return path === undefined ? [] : [{ domain, drive, path }];
    }),
  );
  return found.flat();
}

/** Whether a drive here keeps sessions: with none there is nothing to add to. */
export const sessionsAreKept = async (): Promise<boolean> => (await sessionsFolders()).length > 0;

/** Every active session, or `only` one domain's, the newest first. keeper's main window alone may ask. */
export async function activeSessions(only?: string): Promise<{
  choices: readonly SessionChoice[];
  unread: readonly string[];
}> {
  const [folders, targets] = await Promise.all([sessionsFolders(only), domainsHere(only)]);
  const choices: SessionChoice[] = [];
  const unread = new Set<string>();
  await Promise.all(
    folders.map(async ({ domain, drive, path }) => {
      const target = targets.find((one) => one.domain === domain);
      const active = path === "" ? "active" : `${path}/active`;
      try {
        if (target === undefined) throw new Error("a drive of no domain here");
        const folder = await folderAt(target, { drive, path: active });
        for (const entry of folder?.entries ?? []) {
          if (entry.file || sessionIn(entry.path)?.zone !== path) continue;
          choices.push({ domain, drive, path: entry.path, name: entry.name });
        }
      } catch (raw: unknown) {
        logCode("sessions.active")(raw);
        unread.add(domain);
      }
    }),
  );
  choices.sort((a, b) => (a.name === b.name ? 0 : a.name < b.name ? 1 : -1));
  return { choices, unread: [...unread] };
}

/** The session of a choice, as {@link linkToSession} takes it, or the sentence that says why none is. */
export async function sessionAt({
  domain,
  drive,
  path,
  name,
}: SessionChoice): Promise<SessionLinks | string> {
  const [target] = await domainsHere(domain);
  const folder = target === undefined ? null : await folderAt(target, { drive, path });
  const readme = folder?.entries.find((entry) => entry.file && entry.name === RECORD);
  if (readme === undefined) return `“${name}” has no README.md yet.`;
  if (readme.node === null) return `The README of “${name}” is not on the map yet.`;
  const { id: node } = readme.node;
  return { domain, node, title: name, active: true, rooms: [], people: [], projects: [] };
}

const CHANGED =
  "This session's README has just changed. Look at what it lists now, and try once more if you still want to.";
const ON_ITS_WAY = "Try again when it is on the drive.";
/** The person was told who reads the drive, and said no: nothing failed, so nobody need tell them. */
export const NOT_WANTED = "Nothing was written.";
const NOT_BACK =
  "The last change made here has not come back from the drive yet, and this one could undo it. Try again in a moment.";
const NOT_LISTED =
  "This session's README does not list it any more. The map shows that after the drive's next import.";
const LISTED = "This session's README lists it already.";
const NOT_FOUND = "keeper does not find this session's README on its drive.";
const NOT_SAVED = "keeper could not change this session's README.";
const NOT_ON_THE_MAP =
  "It is written in the README, but the map does not show it before the drive's next import.";

/** How long a change waits for the one before it to come back from the drive, and between two looks. */
const ARRIVES_MS = 5_000;
const LOOK_MS = 250;
/** The most READMEs in {@link sent}; the oldest goes first. */
export const MOST_SENT = 50;
/**
 * The READMEs written from here that the drive was not yet seen to answer, each with the `revision` that
 * was written `over`. While it still answers that one, its text is the one from before: a change of it
 * would take the last one back. Any later revision ends that, also another device's with the same text.
 */
const sent = new Map<string, { over: string; accepted: boolean }>();
/** One README after another: two at once would each write the text without the other's entry. */
let writing: Promise<unknown> = Promise.resolve();

const keyOf = (domain: string, entry: string) => JSON.stringify([domain, entry]);

function remember(key: string, one: { over: string; accepted: boolean }): void {
  sent.delete(key);
  sent.set(key, one);
  for (const oldest of sent.keys()) {
    if (sent.size <= MOST_SENT) break;
    sent.delete(oldest);
  }
}

/** The revision the drive answers for a document now; `null` when it is not there any more. */
async function revisionOf(target: DomainVm, { entry, folder }: Place): Promise<string | null> {
  const now = await folderAt(target, { entry: folder.id });
  return now?.entries.find(({ id }) => id === entry.id)?.revision ?? null;
}

/** Whether the drive answers what was written here last, waiting a little for it. */
async function lastIsBack(target: DomainVm, place: Place): Promise<boolean> {
  const key = keyOf(target.domain, place.entry.id);
  const last = sent.get(key);
  if (last === undefined) return true;
  const untilMs = Date.now() + ARRIVES_MS;
  while ((await revisionOf(target, place)) === last.over) {
    if (Date.now() >= untilMs) {
      // One that had waited in the queue may have been refused since, and nobody says so here: it holds
      // the README back once and not for good.
      if (!last.accepted) sent.delete(key);
      return false;
    }
    await new Promise((resolve) => setTimeout(resolve, LOOK_MS));
  }
  sent.delete(key);
  return true;
}

/** A document as the drive holds it now, its text brought to this device first. */
async function readNow(
  target: DomainVm,
  place: Place,
): Promise<{ revision: string; text: string } | null> {
  const revision = await revisionOf(target, place);
  if (revision === null) return null;
  await filesReadonlyGet(target.domain, place.entry.id);
  const { text } = await filesReadonlyText(target.domain, place.entry.id);
  return { revision, text };
}

function base64Of(text: string): string {
  let bytes = "";
  for (const byte of new TextEncoder().encode(text)) bytes += String.fromCharCode(byte);
  return btoa(bytes);
}

/** Why the drive did not take the text as the README's own, or `null` when it did. */
function refusalOf(answer: Record<string, unknown>): string | null {
  switch (answer.outcome) {
    case "accepted":
    case "queued":
    case "sent":
      return null;
    case "proposed":
      return "The change waits for review in Approvals.";
    case "conflict_copy": {
      const name = isRecord(answer.conflict) ? answer.conflict.name : undefined;
      return `The README changed elsewhere at the same moment and stays as it is there. keeper kept this change beside it${typeof name === "string" ? ` as “${name}”` : ""}.`;
    }
    case "recreated":
      return "The README had been taken off the drive, so keeper put it back there. The map shows it after the drive's next import.";
    default: {
      const why = answer.refused ?? answer.dropped;
      return typeof why === "string" ? `${NOT_SAVED} (${why})` : NOT_SAVED;
    }
  }
}

/** `value` as the list writes it, when it leads where it says; else the sentence that says it does not. */
async function toWrite(
  target: DomainVm,
  drive: string,
  key: SessionLinkKey,
  value: string,
): Promise<{ entry: string } | string> {
  if (key === "rooms") {
    const [uri] = await roomUris([value]);
    return uri === null ? "This is no room's address." : { entry: uri };
  }
  const outside = `keeper adds only a note of the session's own drive, ${target.domain}.`;
  if (!staysInside(target.domain, value)) return outside;
  const path = value.slice(0, Math.max(0, value.lastIndexOf("/")));
  const folder = await folderAt(target, { drive, path });
  const there = folder?.entries.some((entry) => entry.file && entry.path === value);
  return there ? { entry: value } : outside;
}

async function write(
  { domain, node, title }: SessionLinks,
  key: SessionLinkKey,
  value: string,
  remove: boolean,
): Promise<string | null> {
  const client = coreClient();
  const [target] = await domainsHere(domain);
  const place = target === undefined ? null : await documentAt(target, node);
  const readme = place?.entry.name === RECORD && sessionIn(place.folder.path) !== null;
  if (place === null || !readme) return NOT_FOUND;
  const { id, drive } = place.entry;
  // A text still in this device's queue is not what the drive answers: changing that one would drop it.
  const { queued } = await filesReadonlyList(domain, drive, place.folder.path);
  if (queued !== null) return `${queued} ${ON_ITS_WAY}`;
  const written = remove ? { entry: value } : await toWrite(target, drive, key, value);
  if (typeof written === "string") return written;

  if (!(await lastIsBack(target, place))) return NOT_BACK;
  const before = await readNow(target, place);
  if (before === null) return NOT_FOUND;
  const text = await sessionLinksEdit(before.text, key, written.entry, remove);
  if (text === before.text) {
    // The map may still say otherwise: another device changed the file.
    if (remove) return NOT_LISTED;
    toast(LISTED);
    readAgain();
    return null;
  }
  // Everyone with the drive reads what is added; what is taken out they had read already.
  if (!remove && !(await mayBeRead(target, { drive, session: title, key, entry: written.entry }))) {
    return NOT_WANTED;
  }
  // `files.put` takes no revision to write over, only what is there when it runs: it is read once more,
  // right before.
  const now = await readNow(target, place);
  if (now?.revision !== before.revision || now.text !== before.text) {
    readAgain();
    return CHANGED;
  }
  const answer: unknown = await client.call("files.put", {
    target,
    entry: id,
    content: base64Of(text),
  });
  const put = isRecord(answer) ? answer : {};
  const refusal = refusalOf(put);
  if (refusal !== null) {
    readAgain();
    return refusal;
  }
  remember(keyOf(domain, id), { over: before.revision, accepted: put.outcome === "accepted" });
  try {
    const kept = await client.call("graph.edit", {
      target,
      edit: { kind: "sync_document", node_id: node, before: before.text, text },
    });
    if (!kept.ok) toast(NOT_ON_THE_MAP);
  } catch (raw: unknown) {
    logCode("sessions.map")(raw);
    toast(NOT_ON_THE_MAP);
  }
  readAgain();
  return null;
}

/**
 * Add `value` to the session's list `key`, or take it out: the person's own act, in keeper's main
 * window. Answers `null` when it is written, else the sentence that says why it is not in the README,
 * or not yet. A room is written as its Matrix URI, whatever form it is given in; a person is the path
 * of their note ({@link pathOfNote}) in the session's own drive.
 */
export function linkToSession(
  session: SessionLinks,
  key: SessionLinkKey,
  value: string,
  remove = false,
): Promise<string | null> {
  const written = writing.then(async () => {
    try {
      return await write(session, key, value, remove);
    } catch (raw: unknown) {
      logCode("sessions.link")(raw);
      return syncErrorMessage(raw, NOT_SAVED);
    }
  });
  writing = written;
  return written;
}

/** Take `written` out of the session's list; what `leads` somewhere can be put back at once. */
export async function takeOut(
  session: SessionLinks,
  key: SessionLinkKey,
  written: string,
  leads: boolean,
): Promise<string | null> {
  const refusal = await linkToSession(session, key, written, true);
  if (refusal !== null) return refusal;
  const putBack = async () => {
    const why = await linkToSession(session, key, written);
    if (why !== null && why !== NOT_WANTED) toast.error(why);
  };
  toast(`Taken out of “${session.title}”.`, {
    action: leads ? { label: "Undo", onClick: () => void putBack() } : undefined,
  });
  return null;
}

/** Test-only: forget what was written here. */
export function resetSessionLinksForTest(): void {
  sent.clear();
  forget();
  writing = Promise.resolve();
  sessionLinksStore.setState({ round: 0 });
}
