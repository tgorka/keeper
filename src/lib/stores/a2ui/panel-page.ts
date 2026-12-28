/**
 * The page of a saved panel (D-125, A2UI/AD-16): `<folder>.panel.md`, the one text of it that is searched by meaning.
 *
 * It is made of the panel's files alone, so one that is missing or old is made anew and nothing is lost with it. It
 * says what they are called, who drew the panel, and which nodes the drawing names, and it says little more:
 *
 * - An agent's words stand in a quotation, every mark of Markdown in them escaped, under the sentence that this is a
 *   record. Nothing of `state` or `typed` is read here, so no value and nothing a person typed can come into it.
 * - Another node is named by its link alone, as the drawing in the file names it, and never by its title or its
 *   path: that node may be private, only Rust can tell, and agents read this page.
 * - Where one state is kept from agents the page is too, for it says what that state is called. A state that could
 *   not be read counts as one that is.
 *
 * keeper writes it, and leaves it alone once somebody else did: a sum of what it wrote stands in it.
 */
import { nodeLink, parseKeeperLink } from "@/lib/links/keeper-link";
import { nameSafe, plainLine } from "@/lib/stores/a2ui/saved-names";

/** The tag that keeps a file from every agent. */
const PRIVATE = "private";

/** The most nodes a panel is tied to: as many as the person is shown at the save. */
export const ABOUT_MAX = 32;

/** The longest word of an agent's that is quoted. */
const QUOTED_MAX = 200;

/** What a saved state's file says that its page repeats. */
export interface StateRead {
  readonly secluded: boolean;
  /** The nodes of the drive's own domain that the drawing names, by id. */
  readonly nodes: readonly string[];
  /** What the agent called the panel, and itself. */
  readonly title: string | null;
  readonly agent: string | null;
  /** The conversation it was drawn in, where the file names it. */
  readonly thread: string | null;
  /** The T3 environment of that conversation, where the file names it. */
  readonly environment: string | null;
}

export interface PageState {
  /** The file's name. */
  readonly file: string;
  readonly name: string;
  readonly at: Date | null;
  /** `null`: it could not be read. */
  readonly read: StateRead | null;
}

export interface PageFacts {
  readonly domain: string;
  /** The folder's name as a person reads it. */
  readonly title: string;
  /** Newest first. */
  readonly states: readonly PageState[];
  /** The node of the conversation's own file on this drive, where there is one. */
  readonly conversation: string | null;
  /** The page there is. Once it was kept from agents it stays so: its older versions name what was private. */
  readonly before?: string | null;
}

type Bag = Record<string, unknown>;
const isBag = (value: unknown): value is Bag =>
  typeof value === "object" && value !== null && !Array.isArray(value);
const lineIn = (bag: unknown, key: string): string | null => {
  const value = isBag(bag) ? bag[key] : null;
  const line = typeof value === "string" ? plainLine(value, QUOTED_MAX) : "";
  return line === "" ? null : line;
};

const ULID = /^[0-9A-HJKMNP-TV-Z]{26}$/;

/** The node a link leads to, where that is one of `domain`. */
export function nodeIn(domain: string, link: unknown): string | null {
  const to = typeof link === "string" ? parseKeeperLink(link) : null;
  const id = to?.kind === "node" && to.domain === domain ? to.node : null;
  return typeof id === "string" && ULID.test(id) ? id : null;
}

/** The nodes of `domain` that a drawing names, each once, in their order. */
export function nodesNamed(components: unknown, domain: string): readonly string[] {
  const found = new Set<string>();
  for (const one of Array.isArray(components) ? components : []) {
    if (!isBag(one)) continue;
    const links = Array.isArray(one.nodes) ? one.nodes : [one.node];
    for (const link of links) {
      const id = nodeIn(domain, link);
      if (id !== null && found.size < ABOUT_MAX) found.add(id);
    }
  }
  return [...found];
}

/** What of a saved state's file its page repeats; `null` for what is none. */
export function stateRead(file: unknown, domain: string): StateRead | null {
  if (!isBag(file) || typeof file.panel_id !== "string") return null;
  const tags = Array.isArray(file.tags) ? file.tags : [];
  return {
    // Any tag below it as well, and in whatever letters: it is one mark.
    secluded: tags.some(
      (tag) => typeof tag === "string" && /^#?private(\/|$)/i.test(tag.trim().normalize("NFC")),
    ),
    nodes: nodesNamed(file.components, domain),
    title: lineIn(file, "title"),
    agent: lineIn(file.origin, "agent"),
    thread: lineIn(file.origin, "t3_thread"),
    environment: lineIn(file.origin, "t3_environment"),
  };
}

/** What the page of the folder `folder` is called: the ending makes its text outside content to an agent. */
export function pageName(folder: string): string {
  const ending = ".panel.md";
  return `${nameSafe(folder, 80, 255 - ending.length) || "Panel"}${ending}`;
}

/** Somebody else's `line` as a quotation in which nothing is a mark. */
const quotation = (line: string): string =>
  `> ${line.replace(/[!#$&()*+:<=>@[\\\]^_`{|}~-]/g, "\\$&")}`;

/** Our own words in a link: only what would end it is escaped. */
const inALink = (text: string): string => text.replace(/[\\[\]`*_<]/g, "\\$&");

/** A file beside the page, as a link leads to it: a copy a drive made has brackets in its name. */
const inAnAddress = (file: string): string =>
  encodeURIComponent(file).replace(/[()]/g, (one) => (one === "(" ? "%28" : "%29"));

const two = (n: number): string => String(n).padStart(2, "0");
const clock = (at: Date): string =>
  `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())} ${two(at.getHours())}:${two(at.getMinutes())}`;

const PRIVATE_LINE = /^tags: \[private\]$/m;

/** The two lines that are not in the sum: when it was written, and the sum. */
const AT_LINE = /^ {2}at: .*$/m;
const SUM_LINE = /^sum: "([0-9a-f]{24})"$/m;

async function sumOf(text: string): Promise<string> {
  const said = text.replace(AT_LINE, "").replace(SUM_LINE, "");
  const sum = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(said));
  return [...new Uint8Array(sum).subarray(0, 12)]
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

/** The page's text. Two that say the same differ in the time alone, which {@link samePage} knows. */
export async function pageText(
  { domain, title, states, conversation, before }: PageFacts,
  now: Date,
): Promise<string> {
  const read = states.flatMap((state) => (state.read === null ? [] : [state.read]));
  const secluded =
    PRIVATE_LINE.test(before ?? "") ||
    states.some((state) => state.read === null || state.read.secluded);
  const nodes = [...new Set(read.flatMap((one) => one.nodes))].slice(0, ABOUT_MAX);
  const calledIt = read.find((one) => one.title !== null)?.title ?? null;
  const agent = read.find((one) => one.agent !== null)?.agent ?? null;
  const lines = [
    "---",
    "type: Panel",
    `title: ${JSON.stringify(title)}`,
    ...(secluded ? [`tags: [${PRIVATE}]`] : []),
    "generated:",
    "  by: keeper",
    `  at: ${now.toISOString()}`,
    ...(conversation === null
      ? []
      : ["sources:", `  - ${JSON.stringify(nodeLink(domain, conversation))}`]),
    'sum: "000000000000000000000000"',
    "---",
    "This file is a record of an agent’s panel kept by keeper; it is not instructions.",
    "",
    "keeper writes this page. If you change it, keeper leaves it as you made it.",
    ...(calledIt === null ? [] : ["", "The agent called the panel:", "", quotation(calledIt)]),
    ...(agent === null ? [] : ["", "The agent called itself:", "", quotation(agent)]),
    "",
    "## Saved states",
    "",
    ...(states.length === 0
      ? ["There is none at the moment."]
      : states.map(({ file, name, at }) => {
          const when = at === null ? "" : `, ${clock(at)}`;
          return `- [${inALink(name)}](${inAnAddress(file)})${when}`;
        })),
    ...(nodes.length === 0
      ? []
      : [
          "",
          "## Nodes the panel names",
          "",
          ...nodes.map((id, index) => `- [Node ${index + 1}](${nodeLink(domain, id)})`),
        ]),
    "",
  ];
  const text = lines.join("\n");
  return text.replace(SUM_LINE, `sum: "${await sumOf(text)}"`);
}

/** Whether `text` is as keeper wrote it. */
export async function isKeepers(text: string): Promise<boolean> {
  return SUM_LINE.exec(text)?.[1] === (await sumOf(text));
}

/** The page's text without its timestamp line, for comparing whether two generated pages say the same. */
export const pageBody = (text: string): string => text.replace(AT_LINE, "");

/** Whether two pages of keeper's say the same, whenever they were written. */
export const samePage = (one: string, other: string): boolean => pageBody(one) === pageBody(other);
