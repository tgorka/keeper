/**
 * The people of a drive, read from the graph this device holds (D-53): each document of `type:
 * person`, with its `handles`. Nothing is kept of them but what a caller shows, and nothing of them
 * is written to a log: a failure is logged by its code alone.
 */
import { askGraph } from "@/lib/ask-graph";
import { type CoreOutput, coreClient, isCoreError } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import type { Person } from "./contract";

/** The most people read of one drive: the most rows one query answers. */
export const PEOPLE_MOST = 1_000;

/** `type` is a note's `okf:type`, and `handles` stands with every other key of its own in `extra`. */
const PEOPLE_QUERY =
  "MATCH (p:File) WHERE toLower(p.type) = 'person' RETURN p, p.extra ORDER BY p.title";

/** A drive's graph, as the operations name it. */
export interface DriveAt {
  server: string;
  domain: string;
}

/** Log that something failed, without what it was about: a message may name a room or a person. */
export function logCode(source: string): (raw: unknown) => void {
  return (raw) => {
    const { code } = (typeof raw === "object" && raw !== null ? raw : {}) as { code?: unknown };
    const reason = isCoreError(raw) ? `/${raw.reason}` : "";
    logFailure(source)(new Error(typeof code === "string" ? `${code}${reason}` : "failed"));
  };
}

/**
 * What cannot be seen, or turns the letters after it around: a name could hide its address so. What
 * joins the parts of one picture or two letters of the Arabic script is seen by what it does.
 */
const UNSEEN =
  /(?<![\p{Extended_Pictographic}\p{Emoji_Modifier}\p{Script=Arabic}]|\u{FE0F})(?:[\u{200C}-\u{200D}]|[\u{FE0E}-\u{FE0F}])|(?![\u{200C}-\u{200D}]|[\u{FE0E}-\u{FE0F}])(?:[\p{Cc}\p{Cf}\p{Default_Ignorable_Code_Point}]|[\u{2028}-\u{2029}]|\u{2800})/gu;

/** `text` of a note or a room as it is shown: what hides in it is drawn, not obeyed. */
export const plain = (text: string): string => text.replace(UNSEEN, "\uFFFD");

/** A letter an address of plain ones has none of: another alphabet's `а` looks as `a` does. */
const UNUSUAL = /[^ -~]/u;
/** Whether `address` holds a letter that may be taken for another, or that nobody sees. */
export const isUnusual = (address: string): boolean => UNUSUAL.test(address);

/** `address` letter by letter, each unusual one by its number, so no two are ever spelled alike. */
const lettersOf = (address: string): string[] =>
  [...address].map((letter) =>
    isUnusual(letter) ? `\\u{${letter.codePointAt(0)?.toString(16)}}` : letter,
  );

/** The longest an address is where others stand beside it. */
const ADDRESS_MOST = 64;
/** An address as it is spelled, cut in its middle where it is long: {@link spelling} is the whole. */
export function shortAddress(address: string): string {
  const spelled = lettersOf(address).join("");
  return spelled.length <= ADDRESS_MOST ? spelled : `${spelled.slice(0, 31)}…${spelled.slice(-32)}`;
}

/** What a line of the place holds without being cut. */
const LINE = 36;
/** The whole of an address as it is spelled, in lines that are never cut. */
export function spelling(address: string): string[] {
  const lines = [""];
  for (const letter of lettersOf(address)) {
    if (lines[lines.length - 1].length + letter.length > LINE) lines.push("");
    lines[lines.length - 1] += letter;
  }
  return lines;
}

/** What to say where the people of a drive would stand: never "none". */
export const peopleUnread = (domain: string): string =>
  `The people of ${domain} could not be read.`;

/** The drives this device holds, each once. */
export async function drivesHere(): Promise<DriveAt[]> {
  const { domains } = await coreClient().call("app.domains", {});
  const each = new Map<string, DriveAt>();
  for (const { server, domain } of domains) {
    // A link to a node names its domain alone, so one of a name is all that can be led to.
    if (!each.has(domain)) each.set(domain, { server, domain });
  }
  return [...each.values()];
}

/** A note's `handles`: one, or a list of them; anything else there is none. */
function handlesOf(extra: unknown): string[] {
  const { handles } = (typeof extra === "object" && extra !== null ? extra : {}) as {
    handles?: unknown;
  };
  const written = Array.isArray(handles) ? handles : [handles];
  const each = written
    .filter((one) => typeof one === "string" || typeof one === "number")
    .map((one) => String(one).trim());
  return [...new Set(each)].filter((one) => one !== "");
}

const byName = (a: Person, b: Person) => a.name.localeCompare(b.name) || (a.node < b.node ? -1 : 1);

/** The people of one drive, by name; `more` when it has more than are read. */
export async function readPeople(at: DriveAt): Promise<{ people: Person[]; more: boolean }> {
  const { domain } = at;
  const { ok, problem, rows, truncated } = await askGraph(coreClient(), {
    target: { server: at.server, domain },
    query: PEOPLE_QUERY,
    limit: PEOPLE_MOST,
  });
  if (!ok || problem) throw new Error("The query was not answered.");
  const people = rows.flatMap(([note, extra]): Person[] => {
    const { node } = note?.nodes[0] ?? {};
    if (node === undefined) return [];
    return [{ domain, node: node.id, name: node.title, handles: handlesOf(extra?.value) }];
  });
  return { people: people.sort(byName), more: truncated };
}

async function driveOf(domain: string): Promise<DriveAt> {
  const at = (await drivesHere()).find((one) => one.domain === domain);
  if (at === undefined) throw new Error("The drive is not on this device.");
  return at;
}

/**
 * The people of `domain`, by name, at most {@link PEOPLE_MOST}. Rejects with an `Error` whose message
 * is the sentence to show.
 */
export async function peopleOf(domain: string): Promise<readonly Person[]> {
  try {
    return (await readPeople(await driveOf(domain))).people;
  } catch (raw: unknown) {
    logCode("people.read")(raw);
    throw new Error(peopleUnread(domain));
  }
}

// ── Where a note is ──────────────────────────────────────────────────────────────────────────

type NodeView = CoreOutput<"graph.view_node">;

/** The drive's entry a folder's node stands for: `okf:directory` is `files:<domain>/<entry>`. */
function folderEntry(view: NodeView): string | null {
  const written = view.properties.find(({ key }) => key === "okf:directory")?.value;
  if (typeof written !== "string" || !written.startsWith("files:")) return null;
  return written.slice(written.lastIndexOf("/") + 1).trim() || null;
}

/** The path of `entry` in a folder's listing, or `null`. */
function pathIn(listed: CoreOutput<"files.ls">, entry: string): string | null {
  const entries = "entries" in listed ? listed.entries : [];
  for (const one of entries as { id?: unknown; path?: unknown }[]) {
    if (one?.id === entry && typeof one.path === "string") return one.path;
  }
  return null;
}

/**
 * The path of a person's note in its drive, or `null` when no listing here has it. The graph knows a
 * note's title and not its file's name, so its folder is listed: ask for one person, not for a list.
 * Before each question `wanted` is asked: once it says no, nothing more is, and the answer is `null`.
 */
export async function pathOf(
  { domain, node }: Person,
  wanted: () => boolean = () => true,
): Promise<string | null> {
  const client = coreClient();
  if (!wanted()) return null;
  const target = await driveOf(domain);
  if (!wanted()) return null;
  const view = await client.call("graph.view_node", { target, node });
  const entry = view.locator?.entry_id;
  if (!entry) return null;
  if (view.parent != null && wanted()) {
    const folder = folderEntry(
      await client.call("graph.view_node", { target, node: view.parent.id }),
    );
    if (folder !== null && wanted()) {
      const path = pathIn(await client.call("files.ls", { target, entry: folder }), entry);
      if (path !== null) return path;
    }
  }
  // At the top of a drive its folder is the drive's own root.
  if (!wanted()) return null;
  const { drives } = await client.call("files.drives", { target });
  for (const drive of drives as { root_id?: unknown }[]) {
    if (!wanted()) return null;
    if (typeof drive?.root_id !== "string") continue;
    const path = pathIn(await client.call("files.ls", { target, entry: drive.root_id }), entry);
    if (path !== null) return path;
  }
  return null;
}
