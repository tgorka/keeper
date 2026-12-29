/**
 * The versions of the fixture's files (graph-modules E09 S1) for the browser rig: `files.versions`,
 * `files.compare` and `files.restore`, and the bodies `files_readonly_text` and `keeper-hq-file://`
 * serve of an older one. A file gets its history when it is first asked about; a restore adds to it, and
 * `graph.edit_version` gives a version a name (S3), by the rules of `version_edits.rs`.
 *
 * `?versions=away` has no server to ask, `?versions=forbidden` a person who may not read the history,
 * `?versions=changed` another device that saves right before the first restore, `?versions=unsent` a
 * change of this device that was not sent. Each of these, and `?versions=1`, makes a picture of one
 * file of the year 2026 and gives another sixty versions.
 */
import type {
  CompareAnswer,
  FileVersion,
  GraphVersionEditVm,
  GraphViewNodeOutput,
  RestoreAnswer,
  TextEnds,
  VersionsAnswer,
  ViewNode,
} from "@/lib/core/gen/operations";
import { oldVersionsRig } from "./old-versions-fixture";
import { leafEntryId, RIVER_DOMAIN, riverLeafText, riverViewNode } from "./river-fixture";
import { twiceAt, twiceText } from "./two-versions-fixture";

/** What `?versions=` asks for; `null` without it. */
export const versionsParam: string | null =
  typeof window === "undefined"
    ? null
    : new URLSearchParams(window.location.search).get("versions");

/** The node that is a picture here, and the one with a long history. */
const PICTURE = "f-2026-2";
const LONG = "f-2026-0";

interface Held extends FileVersion {
  body: string;
}

const HELD = new Map<string, Held[]>();
const HOUR = 3_600_000;
const NOW = Date.UTC(2026, 11, 23, 14, 5);
let otherSaved = false;

/** A picture that says which version it is. */
const picture = (n: number): string =>
  `data:image/svg+xml,${encodeURIComponent(
    `<svg xmlns="http://www.w3.org/2000/svg" width="640" height="400"><rect width="640" height="400" fill="hsl(${n * 70} 40% 45%)"/><text x="320" y="230" font-size="96" text-anchor="middle" fill="white">${n}</text></svg>`,
  )}`;

function version(revision: number, body: string, more: Partial<FileVersion> = {}): Held {
  return {
    revision: String(revision),
    event_id: `ev-${revision}`,
    at_ms: NOW - 60 * HOUR + revision * HOUR,
    by: "ana",
    origin: "human",
    change: revision === 1 ? "created" : "changed",
    size: new TextEncoder().encode(body).length,
    content_id: `sha256:${[...body]
      .reduce((sum, char) => (sum * 31 + char.charCodeAt(0)) >>> 0, 7)
      .toString(16)
      .padStart(64, "0")}`,
    body,
    ...more,
  };
}

function past(entry: string): Held[] {
  const had = HELD.get(entry);
  if (had !== undefined) return had;
  let made: Held[];
  const twice = twiceText(entry);
  if (twice !== null) {
    made = [
      version(1, twice, { at_ms: twiceAt(entry), ...(/copy/.test(entry) ? { by: "bea" } : {}) }),
    ];
  } else if (entry === leafEntryId(PICTURE)) {
    made = [1, 2, 3].map((n) => version(n, picture(n), { size: 184_320 + n * 1_024 }));
  } else {
    const text = riverLeafText(entry) ?? "# A file\n\nOne line.\n";
    const older = entry === leafEntryId(LONG) ? 56 : 1;
    const drafts = Array.from({ length: older }, (_, n) =>
      version(n + 1, `# Harbor\n\nDraft ${n + 1}.\n`),
    );
    const at = drafts.length;
    made = [
      ...drafts,
      version(at + 1, text.replace(/\n/g, "\r\n").replace("first light", "dawn"), {
        by: "harbor-bot",
        origin: "agent",
        approved_by: "ana",
      }),
      version(at + 2, drafts[at - 1].body, { change: "reversed" }),
      version(at + 3, text),
    ];
  }
  HELD.set(entry, made);
  return made;
}

const shown = ({ body: _, ...rest }: Held): FileVersion => rest;

const refuse = (code: string, reason: string) => {
  throw { code, reason, message: reason, retryable: code === "UNAVAILABLE" };
};

function endsOf(text: string): TextEnds {
  const crlf = /\r\n/.test(text);
  return { lines: crlf ? "crlf" : /\n/.test(text) ? "lf" : "none", last: /\n$/.test(text) };
}

/** Enough of a comparison for the rig: what both texts begin and end with alike stays, the rest changed. */
function compared(from: Held, to: Held): CompareAnswer["text"] {
  const lines = ({ body }: Held) => body.replace(/\r?\n$/, "").split(/\r?\n/);
  const [a, b] = [lines(from), lines(to)];
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) head += 1;
  let tail = 0;
  while (
    tail < a.length - head &&
    tail < b.length - head &&
    a[a.length - 1 - tail] === b[b.length - 1 - tail]
  ) {
    tail += 1;
  }
  const gone = a.slice(head, a.length - tail);
  const came = b.slice(head, b.length - tail);
  const first = Math.max(0, head - 3);
  const same = (text: string) => ({ change: "same" as const, text });
  return {
    added: came.length,
    removed: gone.length,
    cut: false,
    from_ends: endsOf(from.body),
    to_ends: endsOf(to.body),
    parts:
      gone.length + came.length === 0
        ? []
        : [
            {
              from_line: first + 1,
              to_line: first + 1,
              lines: [
                ...a.slice(first, head).map(same),
                ...gone.map((text) => ({ change: "removed" as const, text })),
                ...came.map((text) => ({ change: "added" as const, text })),
                ...a
                  .slice(a.length - tail)
                  .slice(0, 3)
                  .map(same),
              ],
            },
          ],
  };
}

const answered = { at: RIVER_DOMAIN, flushed: [] };

interface Asked {
  entry?: string;
  path?: string;
  before?: string;
  limit?: number;
  named?: boolean;
  from?: string;
  to?: string;
  to_entry?: string;
  revision?: string;
  over?: string;
}

/** A name given to a version, changed or taken away; a variant's tie is another's to answer. */
function named(input: unknown): unknown {
  const { edit } = input as { edit: GraphVersionEditVm };
  if (edit.kind !== "name") return undefined;
  const all = past(edit.entry_id);
  const answer = (ok: boolean, sentence: string, note: string | null = null) => ({
    ok,
    kept: ok,
    sentence,
    note,
  });
  const name = edit.name?.trim();
  const used = all.find((one) =>
    one.names?.some((n) => n.name.toLowerCase() === name?.toLowerCase()),
  );
  if (name === "") return answer(false, "A version's name cannot be empty.");
  if (name !== undefined && name.length > 60) {
    return answer(
      false,
      `A version's name has at most 60 characters, and this one has ${name.length}.`,
    );
  }
  if (name !== undefined && used !== undefined && used.revision !== edit.revision) {
    return answer(
      false,
      `Another version of this file has the name “${used.names?.[0].name}” already.`,
    );
  }
  const version = all.find((one) => one.revision === edit.revision);
  if (version === undefined) return answer(false, "This version has no name.");
  version.names = name === undefined ? undefined : [{ revision: edit.revision, name }];
  return answer(
    true,
    "Saved.",
    name === undefined
      ? "Without its name this version may be removed, as any other old version may."
      : null,
  );
}

/** The texts from outside beside the rig's files (D-95), by the file's entry: whether one stands there now. */
const BESIDE = new Map<string, boolean>();
const outsideOf = (entry: string) => `${entry}-outside`;

/** Puts a text beside the file `entry`, as a connection's runner does: its entry and its revision. */
export function putOutside(
  entry: string,
  change: (text: string) => string,
): { entryId: string; revision: string } {
  const all = past(entry);
  const { body } = all[all.length - 1];
  const other = version(1, change(body), {
    at_ms: NOW + 30 * 60_000,
    by: "connection-tgdrive",
    origin: "tool",
  });
  HELD.set(outsideOf(entry), [other]);
  BESIDE.set(entry, true);
  return { entryId: outsideOf(entry), revision: other.revision };
}

/** The run a person's choice went to is done: the outside text is the file's now, or only stood there. */
export function settleOutside(entry: string, keep: "here" | "outside"): void {
  const [text] = HELD.get(outsideOf(entry)) ?? [];
  if (text === undefined) return;
  BESIDE.set(entry, false);
  if (keep === "here") return;
  const all = past(entry);
  const revision = String(Number(all[all.length - 1].revision) + 1);
  all.push({ ...text, revision, event_id: `ev-${revision}`, at_ms: Date.now() });
}

/** The revision a file of the rig has now. */
export const revisionNow = (entry: string): string => {
  const all = past(entry);
  return all[all.length - 1].revision;
};

/** The answer to one of the three operations; `undefined` for any other. */
export function versionsCall(operation: string, input: unknown): unknown {
  if (operation === "graph.view_node" && versionsParam !== null) {
    const answer: GraphViewNodeOutput = riverViewNode(input as ViewNode);
    if ((input as ViewNode).node !== PICTURE || answer.locator == null) return undefined;
    return { ...answer, locator: { ...answer.locator, format: "image/png" } };
  }
  if (operation === "graph.edit_version") return named(input);
  if (!["files.versions", "files.compare", "files.restore"].includes(operation)) return undefined;
  if (versionsParam === "away") return refuse("UNAVAILABLE", "offline");
  if (versionsParam === "forbidden") return refuse("REFUSED", "forbidden");
  const asked = input as Asked;
  const entry = asked.entry ?? asked.path ?? "";
  const all = past(entry);
  const at = (revision: string | undefined): Held =>
    all.find((one) => one.revision === revision) ?? refuse("NOT_FOUND", "not_found");
  const newest = all[all.length - 1];
  // What the sweep removed after a start (`dev/old-versions-fixture.ts`), and nothing brings back.
  for (const one of all) one.removed_at_ms = oldVersionsRig.removedAt(entry, one.revision);
  if (operation === "files.versions") {
    const end = asked.before === undefined ? all.length : all.indexOf(at(asked.before));
    const some = all.slice(0, end).filter((one) => !asked.named || (one.names?.length ?? 0) > 0);
    const page = some.slice(-(asked.limit ?? 50));
    const answer: VersionsAnswer = {
      ...answered,
      entry: { id: entry },
      next: page.length < some.length ? page[0].revision : null,
      versions: page.reverse().map(shown),
      newest: newest.revision,
      can_name: true,
    };
    const now = BESIDE.get(entry);
    const [text] = HELD.get(outsideOf(entry)) ?? [];
    if (asked.before === undefined && now !== undefined && text !== undefined) {
      const held = all.some((one) => one.content_id === text.content_id);
      if (!held) answer.outside = [{ entry_id: outsideOf(entry), now, version: shown(text) }];
    }
    return answer;
  }
  if (operation === "files.compare") {
    const from = at(asked.from);
    const other = asked.to_entry === undefined ? undefined : HELD.get(asked.to_entry);
    const to = other?.find((one) => one.revision === asked.to) ?? at(asked.to);
    const text = !from.body.startsWith("data:");
    const answer: CompareAnswer = {
      ...answered,
      from: shown(from),
      to: shown(to),
      ...(text ? { text: compared(from, to) } : { not_compared: "not_text" }),
    };
    return answer;
  }
  const add = (body: string, more: Partial<FileVersion>) => {
    const revision = Number(all[all.length - 1].revision) + 1;
    all.push(version(revision, body, { at_ms: NOW + all.length * 60_000, ...more }));
  };
  const done = (outcome: string): RestoreAnswer => ({ ...answered, outcome });
  if (versionsParam === "unsent") return done("unsent");
  if (versionsParam === "changed" && !otherSaved) {
    otherSaved = true;
    add("# Harbor\n\nSaved on another device.\n", { by: "bea" });
  }
  if (asked.over !== all[all.length - 1].revision) return done("changed");
  const wanted = at(asked.revision);
  if (wanted.content_id === newest.content_id) return done("unchanged");
  if (wanted.removed_at_ms != null) {
    return { ...done("removed"), removed_at_ms: wanted.removed_at_ms };
  }
  add(wanted.body, { change: "restored", size: wanted.size });
  return done("restored");
}

/** What a file of the rig holds, or held as `contentId`; `null` for one with no history yet. */
export function versionBody(entry: string, contentId?: string): string | null {
  const all = HELD.get(entry);
  if (all === undefined) return null;
  const found =
    contentId === undefined ? all[all.length - 1] : all.find((v) => v.content_id === contentId);
  return found?.body ?? null;
}

/**
 * The browser has no `keeper-hq-file://`: a picture asked for there is drawn from here. Rust's scheme
 * serves it in the app.
 */
export function servePictures(): void {
  const url = /keeper-hq-file(?::\/\/|\.localhost\/)file\/[^/]+\/([^/?]+)(?:\/([0-9a-f]{64}))?/;
  const draw = (image: HTMLImageElement) => {
    const [, entry, hex] = url.exec(image.getAttribute("src") ?? "") ?? [];
    if (entry === undefined || entry !== leafEntryId(PICTURE)) return;
    past(entry);
    const body = versionBody(entry, hex === undefined ? undefined : `sha256:${hex}`);
    if (body !== null) image.src = body;
  };
  new MutationObserver((changes) => {
    for (const { target, addedNodes } of changes) {
      if (target instanceof HTMLImageElement) draw(target);
      for (const node of addedNodes) {
        if (node instanceof HTMLImageElement) draw(node);
        else if (node instanceof Element)
          for (const image of node.querySelectorAll("img")) draw(image);
      }
    }
  }).observe(document, {
    subtree: true,
    childList: true,
    attributes: true,
    attributeFilter: ["src"],
  });
}
