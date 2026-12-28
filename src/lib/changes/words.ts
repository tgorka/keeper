/**
 * What a change that a program proposes says to a person (all-in-river story 4.5): one table over the kinds of operations and
 * their members, as Rust sends them (`wire_list.rs`).
 *
 * **No sentence hides anything.** A member is said in words, or it only says over which version the change was made and stands in
 * the whole record, or, where the table does not know it, it is said as it is. `words.test.ts` holds the table against
 * `catalogue/wire-operations.json`, which Rust writes from the contract: a new kind or member fails there until it has its words.
 *
 * What somebody else wrote, a title, a text, a name of a property, is a {@link Quoted} piece, never part of keeper's own words.
 */

import { formatFileSize } from "@/lib/file-size";
import type { WireEdgeVm } from "@/lib/ipc/gen/WireEdgeVm";
import type { WireNameVm } from "@/lib/ipc/gen/WireNameVm";
import type { WireOperationVm } from "@/lib/ipc/gen/WireOperationVm";
import type { WireProposalVm } from "@/lib/ipc/gen/WireProposalVm";
import type { WireValueVm } from "@/lib/ipc/gen/WireValueVm";

/** Not keeper's words: drawn as a quotation, with its own direction of writing. */
export interface Quoted {
  readonly quote: string;
}
export type Piece = string | Quoted;
export type Words = readonly Piece[];

/** What is there now, or would be. */
export type Side =
  | { readonly is: "text"; readonly text: string }
  /** Nothing is there. */
  | { readonly is: "nothing" }
  /** This device cannot say what is there. */
  | { readonly is: "unknown" };

export interface Line {
  readonly says: Words;
  /** What it changes, whole; none where the sentence has said it all. */
  readonly now?: Side;
  readonly next?: Side;
  /** A model wrote the text. */
  readonly generated?: boolean;
}

export interface ChangeSaid {
  /** What a person has to know before anything else. */
  readonly first: readonly string[];
  /** The first line, for a row and the head of the card. */
  readonly head: Words;
  /** How many more lines there are than the first. */
  readonly more: number;
  /** Every operation, in the order they land. */
  readonly operations: readonly (readonly Line[])[];
}

export const TOUCHES_RULES = "This changes the rules that agents follow.";
export const TOUCHES_VOCABULARY =
  "This changes the vocabulary: what the words of the drive's graph mean.";
export const ENDS_VERIFIED =
  "A person verified this claim. After this change it is no longer verified.";
export const VERIFIES = "This marks a claim as verified, in your name.";
/** As keeper says it before a person's own delete (`DELETE_KEPT` in `organise.rs`): what the history keeps, no setting removes. */
export const DELETES =
  "This deletes from the drive, on every device that holds it. The drive's history keeps the delete, so it can be reversed; this window has no undo for it.";
export const MERGES =
  "This window has no undo for a merge. The drive's history keeps it, so it can be reversed.";
export const KIND_NOT_KNOWN =
  "keeper cannot tell here whether this changes rules for agents, the vocabulary or a verified claim. Read the whole record before you decide.";
export const KIND_OF_CHANGE_NOT_KNOWN =
  "keeper has no words for a part of this change. It stands below as the program sent it.";
/** A change sent under `Apply as mine` that waits all the same, and nothing on it says why. */
export const KEPT_FOR_YOU =
  "It was not applied by itself: it touches something marked private, or something this device did not hold when it came.";

const q = (quote: string): Quoted => ({ quote });

/** Whether `table` has `key` itself: a program may well call a property `constructor`. */
export const owns = (table: object, key: string): boolean => Object.keys(table).includes(key);

/** The JSON a caller wrote, or its very text where it is none. */
export function read(json: string): unknown {
  try {
    return JSON.parse(json);
  } catch {
    return json;
  }
}

/** A value as a person reads it: a text without its marks, anything else as it was written. */
export const plain = (value: unknown): string =>
  typeof value === "string" ? value : JSON.stringify(value);

const side = (value: unknown): Side =>
  value === null || value === undefined || value === ""
    ? { is: "nothing" }
    : { is: "text", text: plain(value) };
const oldSide = (json: string | null): Side =>
  json === null ? { is: "unknown" } : side(read(json));

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** One operation with what its words need. */
class Op {
  constructor(readonly vm: WireOperationVm) {}

  value(field: string): WireValueVm | undefined {
    return this.vm.values.find((one) => one.field === field);
  }
  /** The value a member would have; `undefined`: it is not among them. */
  will(field: string): unknown {
    const value = this.value(field);
    return value === undefined ? undefined : read(value.new);
  }
  text(field: string): string | undefined {
    const value = this.will(field);
    return typeof value === "string" ? value : undefined;
  }
  name(at = 0): WireNameVm | undefined {
    return this.vm.names[at];
  }
}

/** A thing by its title; one this device cannot name by its id, and that it cannot. */
export function named(name: WireNameVm | undefined): Words {
  if (name === undefined) return ["something keeper cannot name here"];
  return name.title === null
    ? ["something keeper cannot name here (", q(name.id), ")"]
    : [q(name.title)];
}

const NOUNS: Readonly<Record<string, string>> = {
  Collection: "folder",
  Resource: "file",
  Concept: "concept",
  Guidance: "rule for agents",
  Vocabulary: "word of the vocabulary",
  dir: "folder",
  file: "file",
};
/** What a thing of `kind` is called; its own word for one keeper has none for. */
const noun = (kind: string | undefined): Words =>
  kind === undefined ? ["thing"] : [NOUNS[kind] ?? q(kind)];

/** `the folder “Trips”`: what it is, where that is known, and its title. */
const thing = (name: WireNameVm | undefined): Words =>
  name?.kind === undefined || name.title === null
    ? named(name)
    : ["the ", ...noun(name.kind), " ", ...named(name)];

/** What joining two things says, by the edge's type: made, ended, brought back. */
const TIES: Readonly<
  Record<string, (from: Words, to: Words) => { on: Words; off: Words; again: Words }>
> = {
  contains: (from, to) => ({
    on: ["Put ", ...to, " in ", ...from],
    off: ["Take ", ...to, " out of ", ...from],
    again: ["Put ", ...to, " back in ", ...from],
  }),
  guidance_scope: (from, to) => ({
    on: ["Make ", ...from, " count in ", ...to],
    off: ["Stop ", ...from, " counting in ", ...to],
    again: ["Make ", ...from, " count in ", ...to, " again"],
  }),
  "keeper:target": (from, to) => ({
    on: ["Mean ", ...from, " for ", ...to],
    off: ["No longer mean ", ...from, " for ", ...to],
    again: ["Mean ", ...from, " for ", ...to, " again"],
  }),
  "okf:links_to": (from, to) => ({
    on: ["Link ", ...from, " to ", ...to],
    off: ["Remove the link from ", ...from, " to ", ...to],
    again: ["Bring back the link from ", ...from, " to ", ...to],
  }),
};
/** A tie of a type keeper has no words for, by that type. */
const otherTie = (type: string) => (from: Words, to: Words) => ({
  on: ["Tie ", ...from, " to ", ...to, " as ", q(type)] as Words,
  off: ["End the tie ", q(type), " from ", ...from, " to ", ...to] as Words,
  again: ["Bring back the tie ", q(type), " from ", ...from, " to ", ...to] as Words,
});

const tie = ({ type, from, to }: WireEdgeVm) =>
  (owns(TIES, type) ? TIES[type] : otherTie(type))(thing(from), thing(to));

const TIE_NOT_KNOWN: Words = ["a tie between two things that keeper cannot name here"];
/** The one edge of the operation; an older `keeperd` does not say which two things it joins. */
const edgeOf = (op: Op): WireEdgeVm | undefined => op.vm.edges?.[0];

/** `Folder “Tides”: ` before what is said of a property. */
const of = (name: Words): Words => {
  const [first, ...rest] = name[0] === "the " ? name.slice(1) : name;
  const begins = typeof first === "string" ? first.charAt(0).toUpperCase() + first.slice(1) : first;
  return [begins, ...rest, ": "];
};

/** The names of what differs between two values, however deep it lies: `keeper.view.sort`. */
function differs(one: unknown, other: unknown, at = ""): string[] {
  if (!isRecord(one) || !isRecord(other)) {
    return JSON.stringify(one) === JSON.stringify(other) ? [] : [at];
  }
  return [...new Set([...Object.keys(one), ...Object.keys(other)])].flatMap((key) =>
    differs(
      owns(one, key) ? one[key] : undefined,
      owns(other, key) ? other[key] : undefined,
      at === "" ? key : `${at}.${key}`,
    ),
  );
}

const SORT = "keeper.view.sort";
/** How a stone sorts what it lists, as its own menu calls it. */
const SORTS: Readonly<Record<string, string>> = {
  updated: "last update",
  date: "date",
  title: "title",
  order: "order",
};
const within = (value: unknown, path: string): unknown =>
  path.split(".").reduce<unknown>((at, key) => (isRecord(at) ? at[key] : undefined), value);

interface PropertyWords {
  /** `had`: what is there now; `undefined` where that is not known, and then nothing may be claimed of what stays. */
  says(name: Words, value: unknown, had: unknown): Words | null;
  /** Its sentence holds the whole value, so that is not shown a second time. */
  whole?: true;
  /** Said when it is taken away. */
  gone(name: Words): Words;
}
/** The properties keeper has words for. Each says its whole value, or nothing, and then it stands as it is. */
export const PROPERTIES: Readonly<Record<string, PropertyWords>> = {
  "keeper:priority": {
    whole: true,
    says: (name, value) =>
      typeof value === "number"
        ? [...of(name), `priority ${String(value).padStart(2, "0")}`]
        : null,
    gone: (name) => [...of(name), "no priority"],
  },
  "keeper:status": {
    whole: true,
    says: (name, value) => (typeof value === "string" ? [...of(name), "status ", q(value)] : null),
    gone: (name) => [...of(name), "no status"],
  },
  "keeper:tag": {
    whole: true,
    says: (name, value) =>
      typeof value === "string" ? [...of(name), "list what is tagged ", q(value)] : null,
    gone: (name) => [...of(name), "no longer list what carries its tag"],
  },
  // It holds whatever a file's head says and keeper has no name for. It is replaced whole, so it is said in words only where the
  // one thing that differs is known.
  "okf:extra": {
    says: (name, value, had) => {
      // Where nothing is known to be there all of it differs, and so it stands as it is.
      const [only, ...others] = differs(had, value);
      const sort = within(value, SORT);
      if (only !== SORT || others.length > 0 || typeof sort !== "string") return null;
      return [...of(name), "sort by ", owns(SORTS, sort) ? SORTS[sort] : q(sort)];
    },
    gone: (name) => ["Remove ", q("okf:extra"), " from ", ...name],
  },
  "keeper:module": {
    whole: true,
    says: (name, value) =>
      typeof value === "string" ? [...of(name), "be the place of the module ", q(value)] : null,
    gone: (name) => [...of(name), "no longer be the place of a module"],
  },
};

/** Properties that are set, each with its line; `null` where they are none keeper can read. */
function propertyLines(op: Op, field: "set_properties" | "properties", name: Words): Line[] {
  const value = op.value(field);
  const will = op.will(field);
  if (value === undefined) return [];
  if (!isRecord(will)) return [asItIs(value, name)];
  const had = value.old === null ? null : read(value.old);
  return Object.entries(will).map(([key, next]): Line => {
    // Of what is made nothing is there now, and that needs no line.
    const now: Side | undefined =
      field === "properties" ? undefined : isRecord(had) ? side(had[key]) : { is: "unknown" };
    // `null` where it is known that nothing is there.
    const has = field === "properties" ? null : isRecord(had) ? (had[key] ?? null) : undefined;
    const said = owns(PROPERTIES, key) ? PROPERTIES[key].says(name, next, has) : null;
    if (said === null) return { says: ["Set ", q(key), " of ", ...name], now, next: side(next) };
    return PROPERTIES[key].whole ? { says: said, now } : { says: said, now, next: side(next) };
  });
}

function removedLines(op: Op, name: Words): Line[] {
  const value = op.value("remove_properties");
  const keys = op.will("remove_properties");
  if (value === undefined) return [];
  if (!Array.isArray(keys)) return [asItIs(value, name)];
  const had = value.old === null ? null : read(value.old);
  return keys.map((raw): Line => {
    const key = plain(raw);
    const known = owns(PROPERTIES, key) ? PROPERTIES[key].gone(name) : null;
    return {
      says: known ?? ["Remove ", q(key), " from ", ...name],
      now: isRecord(had) ? side(had[key]) : { is: "unknown" },
      next: { is: "nothing" },
    };
  });
}

/** A member the table has no words for, as it was sent. */
const asItIs = (value: WireValueVm, name: Words): Line => ({
  says: ["Set ", q(value.field), " of ", ...name],
  now: oldSide(value.old),
  next: side(read(value.new)),
});

/** A text that would stand on a node: whole, or which page it would be read from. */
function bodyLine(op: Op, name: Words): Line {
  const value = op.value("body");
  const body = op.will("body");
  const words = (raw: unknown): Side => {
    if (!isRecord(raw)) return side(raw);
    if (typeof raw.inline_text === "string") return side(raw.inline_text);
    return side(raw);
  };
  const isNew = op.vm.kind === "create_content";
  return {
    says: isNew ? ["New text on ", ...name] : ["Change the text of ", ...name],
    now: isNew
      ? undefined
      : value === undefined || value.old === null
        ? { is: "unknown" }
        : words(read(value.old)),
    next: words(body),
    generated: value?.generated === true,
  };
}

/** What a member is to the sentence: said by it, or a version the change relies on, which the whole record has. */
type Member = "said" | "relies";
interface KindWords {
  members: Readonly<Record<string, Member>>;
  says(op: Op): Line[];
}

const RELIES = { expected_revision: "relies" } as const;
const RELIES_ON_ENDS = {
  from_lifecycle_revision: "relies",
  to_lifecycle_revision: "relies",
} as const;

const line = (...says: Words): Line => ({ says });

/** A change of an edge's end: kept, ended or brought back. */
const tied = (which: "off" | "again", unknown: string): KindWords => ({
  members: { ...RELIES, ...RELIES_ON_ENDS },
  says: (op) => {
    const edge = edgeOf(op);
    return [edge === undefined ? line(unknown, ...TIE_NOT_KNOWN) : { says: tie(edge)[which] }];
  },
});

/** The operations of a drive's graph. */
export const GRAPH_WORDS: Readonly<Record<string, KindWords>> = {
  create_node: {
    members: { kind: "said", title: "said", description: "said", properties: "said" },
    says: (op) => {
      const name: Words = [q(op.text("title") ?? "")];
      const description = op.will("description");
      return [
        line("New ", ...noun(op.text("kind")), " ", ...name),
        ...(description === null || description === undefined
          ? []
          : [
              {
                says: ["Describe ", ...name],
                next: side(description),
              } satisfies Line,
            ]),
        ...propertyLines(op, "properties", name),
      ];
    },
  },
  update_node: {
    members: {
      ...RELIES,
      title: "said",
      description: "said",
      description_source: "said",
      set_properties: "said",
      remove_properties: "said",
    },
    says: (op) => {
      const name = thing(op.name());
      const title = op.value("title");
      const description = op.value("description");
      const source = op.value("description_source");
      const lines: Line[] = [];
      if (title !== undefined) {
        lines.push({
          says: ["Rename ", ...name, " to ", q(plain(read(title.new)))],
          generated: title.generated,
        });
      }
      if (description !== undefined) {
        const next = side(read(description.new));
        lines.push({
          says:
            next.is === "nothing"
              ? ["Remove the description of ", ...name]
              : ["Describe ", ...name],
          now: oldSide(description.old),
          next: next,
          generated: description.generated,
        });
      }
      // Of a description a model wrote it only says from which text, which its mark says too.
      if (source !== undefined && !source.generated) {
        lines.push({
          says: ["Change what the description of ", ...name, " was made from"],
          now: oldSide(source.old),
          next: side(read(source.new)),
        });
      }
      return [...lines, ...propertyLines(op, "set_properties", name), ...removedLines(op, name)];
    },
  },
  archive_node: { members: RELIES, says: (op) => [line("Archive ", ...thing(op.name()))] },
  unarchive_node: {
    members: RELIES,
    says: (op) => [line("Bring ", ...thing(op.name()), " back from the archive")],
  },
  create_edge: {
    members: { type: "said", properties: "said", ...RELIES_ON_ENDS },
    says: (op) => {
      const [from, to] = [op.name(0), op.name(1)];
      const type = op.text("type") ?? "";
      const edge = edgeOf(op) ?? (from && to ? { id: "", type, from, to } : undefined);
      const says: Words =
        edge === undefined ? ["Make ", ...TIE_NOT_KNOWN, " as ", q(type)] : tie(edge).on;
      return [{ says }, ...propertyLines(op, "properties", ["that tie"])];
    },
  },
  update_edge: {
    members: { ...RELIES, ...RELIES_ON_ENDS, set_properties: "said", remove_properties: "said" },
    says: (op) => {
      const edge = edgeOf(op);
      const name: Words =
        edge === undefined
          ? TIE_NOT_KNOWN
          : ["the tie ", q(edge.type), " from ", ...thing(edge.from), " to ", ...thing(edge.to)];
      return [...propertyLines(op, "set_properties", name), ...removedLines(op, name)];
    },
  },
  archive_edge: tied("off", "End "),
  unarchive_edge: tied("again", "Bring back "),
  add_tag: {
    members: { ...RELIES, tag: "said" },
    says: (op) => [line("Tag ", ...thing(op.name()), " with ", q(op.text("tag") ?? ""))],
  },
  remove_tag: {
    members: { ...RELIES, tag: "said" },
    says: (op) => [line("Take the tag ", q(op.text("tag") ?? ""), " off ", ...thing(op.name()))],
  },
  merge_nodes: {
    members: { target_revision: "relies", absorbed: "said", edges: "said" },
    says: (op) => {
      const target = thing(op.name());
      const ids = (field: string) => {
        const list = op.will(field);
        return (Array.isArray(list) ? list : []).map((one) => (isRecord(one) ? plain(one.id) : ""));
      };
      const absorbed = ids("absorbed");
      const held = new Map(op.vm.edges?.map((edge) => [edge.id, edge]));
      const nameOf = (id: string): WireNameVm =>
        op.vm.names.find((name) => name.id === id) ?? { id, title: null };
      return [
        ...absorbed.map((id) =>
          line(
            "Merge ",
            ...thing(nameOf(id)),
            " into ",
            ...target,
            ". After that ",
            ...named(nameOf(id)),
            " is archived",
          ),
        ),
        ...ids("edges").map((id): Line => {
          const edge = held.get(id);
          if (edge === undefined) return line("Lead ", ...TIE_NOT_KNOWN, " to ", ...target);
          // Every end that goes with the merge is the one that stays from then on.
          const [begins, leads] = [absorbed.includes(edge.from.id), absorbed.includes(edge.to.id)];
          const does =
            begins && leads ? "begins at and leads to " : begins ? "begins at " : "leads to ";
          return line(
            "The tie ",
            q(edge.type),
            " from ",
            ...thing(edge.from),
            " to ",
            ...thing(edge.to),
            ` ${does}`,
            ...target,
            " after that",
          );
        }),
      ];
    },
  },
  create_content: { members: { body: "said" }, says: (op) => [bodyLine(op, thing(op.name()))] },
  update_content: {
    members: { ...RELIES, body: "said" },
    says: (op) => [bodyLine(op, thing(op.name(1) ?? op.name(0)))],
  },
  verify_assertion: {
    members: { ...RELIES, sources: "said", contents: "said" },
    says: (op) => {
      const name = thing(op.name());
      const checked = (field: string, what: string): Line => ({
        says: [`${what} that were checked for `, ...name],
        next: side(op.will(field)),
      });
      return [
        line("Mark ", ...name, " as verified"),
        checked("sources", "The sources"),
        checked("contents", "The texts"),
      ];
    },
  },
};

/** A day and a time of it, as the person writes them. */
export const moment = (ms: number): string =>
  new Date(ms).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });

const momentOf = (ms: unknown): string | null => (typeof ms === "number" ? moment(ms) : null);
const size = (bytes: unknown): string | null =>
  typeof bytes === "number" ? formatFileSize(bytes) : null;

/** Whom the bytes of a file are from, how it may be run: only an import or keeper itself says it. */
function rareLines(op: Op, name: Words): Line[] {
  return ["mode", "git_mode", "provenance"].flatMap((field) => {
    const value = op.value(field);
    if (value === undefined) return [];
    // Of a file that is made nothing is there now, and that needs no line.
    const now = op.vm.kind === "create" ? undefined : oldSide(value.old);
    if (field === "mode" && op.will(field) === "executable") {
      return [{ says: ["Let ", ...name, " run as a program"], now }];
    }
    return [{ ...asItIs(value, name), now }];
  });
}

const RARE = { mode: "said", git_mode: "said", provenance: "said" } as const;
const PLACE = { path: "said" } as const;

/** The operations of a drive's files. */
export const FILE_WORDS: Readonly<Record<string, KindWords>> = {
  create: {
    members: {
      ...RARE,
      ...PLACE,
      kind: "said",
      name: "said",
      content_id: "relies",
      size: "said",
      mtime_ms: "said",
    },
    says: (op) => {
      const [name, folder] = [named(op.name()), thing(op.name(1))];
      const [bytes, written] = [size(op.will("size")), momentOf(op.will("mtime_ms"))];
      const about = [bytes, written && `written ${written}`].filter((one) => one !== null);
      const path = op.text("path");
      return [
        {
          says: [
            "New ",
            ...noun(op.name()?.kind ?? op.text("kind") ?? "file"),
            " ",
            ...name,
            " in ",
            ...folder,
            ...(about.length === 0 ? [] : [` (${about.join(", ")})`]),
          ],
          ...(path === undefined ? {} : { next: side(path) }),
        },
        ...rareLines(op, name),
      ];
    },
  },
  replace: {
    members: { ...RELIES, ...RARE, ...PLACE, content_id: "relies", size: "said", mtime_ms: "said" },
    says: (op) => {
      const name = named(op.name());
      const about = (which: "old" | "new"): Side => {
        const part = (field: string) => {
          const value = op.value(field);
          const json = value?.[which];
          return json === undefined || json === null ? null : read(json);
        };
        const said = [size(part("size")), momentOf(part("mtime_ms"))].filter((one) => one !== null);
        return said.length === 0
          ? { is: "unknown" }
          : { is: "text", text: said.join(", written ") };
      };
      const path = op.text("path");
      return [
        {
          says: ["Replace the file ", ...(path === undefined ? name : [q(path)])],
          now: about("old"),
          next: about("new"),
        },
        ...rareLines(op, name),
      ];
    },
  },
  move: {
    members: { ...RELIES, ...PLACE, name: "said", provenance: "said" },
    says: (op) => {
      const path = op.value("path");
      const [name, folder] = [thing(op.name()), thing(op.name(1))];
      const next = op.text("name");
      const renamed = next !== undefined && next !== op.name()?.title;
      const as: Words = renamed ? [" as ", q(next)] : [];
      return [
        {
          says: ["Move ", ...name, " to ", ...folder, ...as],
          ...(path === undefined ? {} : { now: oldSide(path.old), next: side(read(path.new)) }),
        },
        ...rareLines(op, name),
      ];
    },
  },
  delete: {
    members: { ...PLACE, revision: "relies", content_id: "relies", provenance: "said" },
    says: (op) => {
      const path = op.text("path");
      // A program asks for one entry, and the server refuses a folder that holds something (`not_empty`).
      const isFolder = op.name()?.kind === "dir";
      return [
        {
          says: ["Delete ", ...thing(op.name()), ...(isFolder ? [", if it is empty"] : [])],
          ...(path === undefined ? {} : { now: side(path), next: { is: "nothing" } as const }),
        },
        ...rareLines(op, named(op.name())),
      ];
    },
  },
  restore: {
    members: { ...RELIES, ...PLACE, provenance: "said" },
    says: (op) => {
      const path = op.text("path");
      return [
        {
          says: ["Bring back ", ...thing(op.name()), ", which was deleted"],
          ...(path === undefined ? {} : { next: side(path) }),
        },
        ...rareLines(op, named(op.name())),
      ];
    },
  },
};

const isFiles = ({ module }: Pick<WireProposalVm, "module">): boolean => module === "files";
const tableOf = (proposal: Pick<WireProposalVm, "module">) =>
  isFiles(proposal) ? FILE_WORDS : GRAPH_WORDS;
const wordsOf = (proposal: Pick<WireProposalVm, "module">, kind: string): KindWords | undefined => {
  const table = tableOf(proposal);
  return owns(table, kind) ? table[kind] : undefined;
};

/** The members of `op` that the table has no words for: a kind it does not know has none. */
export function unsaid(
  proposal: Pick<WireProposalVm, "module">,
  op: WireOperationVm,
): readonly WireValueVm[] {
  const members = wordsOf(proposal, op.kind)?.members;
  return members === undefined ? op.values : op.values.filter(({ field }) => !owns(members, field));
}

/** Everything one operation does, in the order it says it. */
export function operationLines(
  proposal: Pick<WireProposalVm, "module">,
  vm: WireOperationVm,
): Line[] {
  const op = new Op(vm);
  const words = wordsOf(proposal, vm.kind);
  const names: Words = vm.names.flatMap((name, at) => [
    ...(at === 0 ? [] : [", "]),
    ...named(name),
  ]);
  const said =
    words === undefined
      ? [line("Do ", q(vm.kind), ...(names.length === 0 ? [] : [" to ", ...names]))]
      : words.says(op);
  const about: Words = names.length === 0 ? ["this"] : named(vm.names[0]);
  const lines = [...said, ...unsaid(proposal, vm).map((value) => asItIs(value, about))];
  // An update that sets nothing keeper can see is still one.
  return lines.length === 0 ? [line("Change ", ...about)] : lines;
}

/** Everything an operation names, the ends of its edges too. */
const everyName = ({ names, edges }: WireOperationVm): WireNameVm[] => [
  ...names,
  ...(edges ?? []).flatMap(({ from, to }) => [from, to]),
];

const kindMade = (op: WireOperationVm): unknown => {
  const kind = op.kind === "create_node" ? op.values.find(({ field }) => field === "kind") : null;
  return kind ? read(kind.new) : null;
};

/** What nobody can take back in this window. */
function lasts({ operations, ...proposal }: WireProposalVm): string[] {
  const kind = isFiles(proposal) ? "delete" : "merge_nodes";
  if (!operations.some((op) => op.kind === kind)) return [];
  return [isFiles(proposal) ? DELETES : MERGES];
}

/** What the operations of the graph touch that is no ordinary thing. */
function weight(operations: readonly WireOperationVm[]): string[] {
  const kinds = new Set<unknown>();
  let [ends, verifies, unknown] = [false, false, false];
  for (const op of operations) {
    kinds.add(kindMade(op));
    for (const { kind } of everyName(op)) kinds.add(kind);
    if (op.edges?.some(({ type }) => type === "guidance_scope")) kinds.add("Guidance");
    if (
      op.values.some(({ field, new: type }) => field === "type" && read(type) === "guidance_scope")
    )
      kinds.add("Guidance");
    if (op.kind === "verify_assertion") verifies = true;
    else if (op.names.some(({ verified }) => verified === true)) ends = true;
    // An edge and a content have no kind of their own: what they are on has.
    const holders = op.edges?.flatMap(({ from, to }) => [from, to]) ?? [];
    const isEdge = op.kind.endsWith("_edge");
    const asked = isEdge
      ? holders
      : op.kind === "update_content"
        ? op.names.slice(1)
        : op.kind === "merge_nodes"
          ? op.names.filter(({ id }) => !op.edges?.some((edge) => edge.id === id))
          : op.names;
    const makesNode = op.kind === "create_node";
    if (!makesNode && (asked.length === 0 || asked.some(({ kind }) => kind === undefined))) {
      unknown = true;
    }
  }
  return [
    ...(kinds.has("Guidance") ? [TOUCHES_RULES] : []),
    ...(kinds.has("Vocabulary") ? [TOUCHES_VOCABULARY] : []),
    ...(ends ? [ENDS_VERIFIED] : []),
    ...(verifies ? [VERIFIES] : []),
    ...(unknown ? [KIND_NOT_KNOWN] : []),
  ];
}

/** Why a change sent under `Apply as mine` waits, where its own words do not say it: Settings and the stone say the same. */
export function whyKept(proposal: WireProposalVm): string | null {
  if (!proposal.gated) return null;
  if (isFiles(proposal)) {
    const replaces = proposal.operations.some(({ kind }) => kind === "replace");
    return replaces
      ? "It was not applied by itself: it replaces a file that waits in the inbox."
      : KEPT_FOR_YOU;
  }
  const said = weight(proposal.operations);
  const rules = said.includes(TOUCHES_RULES) || said.includes(TOUCHES_VOCABULARY);
  return rules
    ? "It was not applied by itself: rules for agents and the vocabulary change only when you approve it."
    : KEPT_FOR_YOU;
}

/**
 * A node that is made and put in a folder by the same change is one sentence, `New folder “Tides” in “Notes”`: tied by its id, for
 * two things may have one name. Only a bare `contains` says no more than that; any other tie has its own line.
 */
function madeIn(operations: readonly WireOperationVm[]): Map<WireOperationVm, WireEdgeVm> {
  const found = new Map<WireOperationVm, WireEdgeVm>();
  for (const made of operations) {
    if (made.kind !== "create_node" || made.creates === undefined) continue;
    const into = operations.find((op) => {
      const edge = op.kind === "create_edge" ? op.edges?.[0] : undefined;
      if (edge?.type !== "contains" || edge.to.id !== made.creates || found.has(op)) return false;
      const properties = read(op.values.find(({ field }) => field === "properties")?.new ?? "null");
      return isRecord(properties) && Object.keys(properties).length === 0;
    });
    const edge = into?.edges?.[0];
    if (into === undefined || edge === undefined) continue;
    found.set(made, edge);
    found.set(into, edge);
  }
  return found;
}

/** The lines of every operation, those that are one sentence together said by the first. */
function linesOf(proposal: WireProposalVm): Line[][] {
  const { operations } = proposal;
  const joined = isFiles(proposal) ? new Map<WireOperationVm, WireEdgeVm>() : madeIn(operations);
  return operations.map((op) => {
    const lines = operationLines(proposal, op);
    const edge = joined.get(op);
    if (edge === undefined) return lines;
    // The tie itself was said with what is made; what else stands on it still has its line.
    if (op.kind === "create_edge") return lines.slice(1);
    const [first, ...others] = lines;
    return [{ ...first, says: [...first.says, " in ", ...thing(edge.from)] }, ...others];
  });
}

/** What `proposal` says: first what weighs, then every operation. */
export function changeSaid(proposal: WireProposalVm): ChangeSaid {
  const operations = linesOf(proposal);
  const lines = operations.flat();
  const isUnsaid = proposal.operations.some((op) => wordsOf(proposal, op.kind) === undefined);
  const kept = whyKept(proposal);
  return {
    first: [
      ...(isFiles(proposal) ? [] : weight(proposal.operations)),
      ...lasts(proposal),
      ...(isUnsaid ? [KIND_OF_CHANGE_NOT_KNOWN] : []),
      ...(kept === null ? [] : [kept]),
    ],
    head: lines[0]?.says ?? ["A change that keeper cannot read now"],
    more: Math.max(0, lines.length - 1),
    operations,
  };
}

/** `words` as one text, for a name that is spoken and for a row of the map: what somebody else wrote stands in quotation marks. */
export const spoken = (words: Words): string =>
  words.map((piece) => (typeof piece === "string" ? piece : `“${isolated(piece.quote)}”`)).join("");

/** A text whose marks of direction end with it, as `<bdi>` does where there are elements. */
const isolated = (text: string): string => `\u2068${text}\u2069`;
