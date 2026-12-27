/**
 * `graph.search` over the fixture drives (epic-journey-search), as `keeper-search` ranks and
 * `keeper-graph` draws: by words in names, descriptions, properties and the text inside the files,
 * by meaning, or both; each hit cut where it matched, with its passage and why. Files with no node on
 * the map are found too.
 *
 * It is a stand-in, not a search: the texts are the handful below and "meaning" is a list of words a
 * text is about. {@link SearchFixture} is what the device's index is like: ready, still being built
 * (each answer finds it further on), or with no meaning model. {@link growSearch} puts in the drives
 * what the epic's pictures show.
 */
import type {
  GraphFindInput,
  GraphPlacedNodeVm,
  GraphSearchHitVm,
  GraphSearchIndexVm,
  GraphSearchInput,
  GraphSearchOutput,
  GraphSearchPartVm,
  GraphSearchReason,
} from "@/lib/core/gen/operations";
import { pathLink } from "@/lib/links/keeper-link";
import {
  findNodes,
  growRiver,
  HOME_DOMAIN,
  RIVER_DOMAIN,
  RIVER_IDS,
  riverRevision,
  TEAM_DOMAIN,
  TEAM_IDS,
} from "./river-fixture";

/** What the device's index is like. */
export type SearchFixture = "ready" | "building" | "words";

/** What is written in a file, and what it is about in words it does not use. */
interface Written {
  text: string;
  about?: string;
}

const TEXTS: Record<string, Written> = {
  "f-harbor-review": {
    text: "… so we agreed to keep the berth until March and to split the winter fee between both boats …",
  },
  "f-dawn": { text: "The pilot boat left at dawn; the harbor was still under fog." },
  "f-harbor-meeting": { text: "Present: both owners. Agreed: the berth is ours until spring." },
  "f-pier": { text: "Pier closed on Tuesdays. Berth 14 moves to the inner harbor in January." },
  "f-harbor-log": { text: "14 May: berth 14, wind W 5, harbor dues paid." },
  "f-2026-3": { text: "The jetty is repaired; the harbor office moved our berth by one place." },
  "f-search-bosman": {
    text: "… miejsce przy kei zostaje nasze do wiosny, opłatę dzielimy po połowie …",
    about: "agree agreed harbor berth mooring pricing fee split winter",
  },
  "f-search-costs": { text: "… harbor 1 200, berth 640, crane 300 …" },
  "f-search-crane": { text: "Crane booked for 4 March, before the berth is given back." },
  "f-search-paint": { text: "Two coats before she goes back to her berth." },
  "f-search-insurance": { text: "The policy covers the boat in any harbor of the Baltic." },
  "f-search-crew": { text: "Berth duty: Anna in January, Piotr in February." },
  "f-search-vote": { text: "Vote on the harbor fees: agreed, one against." },
  "f-search-plan": { text: "Next year's berth, and what the harbor asks for it." },
  "f-search-office": { text: "Letter to the harbor office about berth 14." },
  "f-search-fees": { text: "Harbor fees rise by four in the hundred." },
  "f-search-keys": { text: "The gate key opens the harbor side too." },
  "tf-search-offer": { text: "Offer: a berth for twelve metres, harbor dues included." },
  "tf-search-renewal": {
    text: "The mooring place is renewed each October.",
    about: "berth harbor agree contract",
  },
  "tf-search-invoice": { text: "Invoice 11/2026, berth, quarter four." },
  "tf-standup": { text: "Marina client asks about pricing again." },
};

interface OffMap extends Written {
  entry: string;
  name: string;
  folder: string;
}

/** Files of each drive that no node stands for. */
const FILES: Record<string, OffMap[]> = {
  [TEAM_DOMAIN.domain]: [
    {
      entry: "e-marina-contract",
      name: "marina-contract.md",
      folder: "clients/marina/contracts",
      text: "§ 4. The mooring place is let for the season; the parties share the cost …",
      about: "agree agreed berth harbor fee split",
    },
  ],
  [HOME_DOMAIN.domain]: [
    {
      entry: "e-harbor-toml",
      name: "harbor.toml",
      folder: "",
      text: 'berth = 14\noffice = "+48 58 000 00 00"',
    },
  ],
};

/** Put in the drives what the epic's pictures show; the next reset of the fixture forgets it. */
export function growSearch(): void {
  const { folder, file } = growRiver;
  folder("n-search-harbor", "Harbor", RIVER_IDS.notes);
  file("n-search-harbor", "f-search-office", "Letter to the office", "2026-11-20", {
    extension: "md",
  });
  file("n-search-harbor", "f-search-keys", "Gate keys", "2026-10-02", { extension: "md" });
  folder("n-search-boat", "Boat", RIVER_IDS.notes);
  file("n-search-boat", "f-search-costs", "Winter costs", "2026-12-12", { extension: "md" });
  file("n-search-boat", "f-search-crane", "Crane booking", "2026-12-08", { extension: "md" });
  file("n-search-boat", "f-search-paint", "Antifouling", "2026-03-30", { extension: "md" });
  file("n-search-boat", "f-search-insurance", "Insurance", "2026-01-15", { extension: "pdf" });
  file(RIVER_IDS.y2026, "f-search-bosman", "Notatka z rozmowy z bosmanem", "2026-12-15", {
    extension: "md",
  });
  for (const [id, title, date] of [
    ["f-search-crew", "Crew rota", "2026-12-01"],
    ["f-search-vote", "Club assembly", "2026-11-17"],
    ["f-search-plan", "Season plan", "2026-11-03"],
    ["f-search-fees", "Fee table", "2026-09-28"],
  ]) {
    file(RIVER_IDS.sessions, id, title, date, { extension: "md" });
  }
  folder("t-search-clients", "clients", TEAM_IDS.folder);
  file("t-search-clients", "tf-search-offer", "Marina offer", "2026-12-02", { extension: "md" });
  file("t-search-clients", "tf-search-renewal", "Renewal", "2026-10-11", { extension: "md" });
  file("t-search-clients", "tf-search-invoice", "Invoice 11-2026", "2026-11-30", {
    extension: "pdf",
  });
}

/** Letters as they are matched: no case, no diacritics, `ł` as `l`. One for one, so places hold. */
const folded = (text: string): string =>
  [...text].map((char) => char.normalize("NFD")[0].toLowerCase().replace("ł", "l")).join("");

const SMALL = new Set("a about an and did do for in is it of on or the to we what with".split(" "));

/** The words asked, those that say something when any does. */
function wordsOf(text: string): string[] {
  const all = folded(text).match(/[\p{L}\p{N}]+/gu) ?? [];
  const telling = all.filter((word) => !SMALL.has(word));
  return [...new Set(telling.length > 0 ? telling : all)];
}

/** `text` cut where one of `words` begins a word of it, and which of them do. */
function cut(
  text: string,
  words: readonly string[],
): { parts: GraphSearchPartVm[]; found: string[] } {
  const parts: GraphSearchPartVm[] = [];
  const found = new Set<string>();
  let at = 0;
  const flat = folded(text);
  for (const match of flat.matchAll(/[\p{L}\p{N}]+/gu)) {
    const word = words.find((one) => match[0].startsWith(one));
    if (word === undefined) continue;
    found.add(word);
    if (match.index > at) parts.push({ text: text.slice(at, match.index), hit: false });
    at = match.index + match[0].length;
    parts.push({ text: text.slice(match.index, at), hit: true });
  }
  if (at < text.length) parts.push({ text: text.slice(at), hit: false });
  return { parts, found: [...found] };
}

/** One thing ranked by `words`, or `null` when `mode` finds nothing in it. */
function rank(
  thing: { title: string; more: readonly string[]; written?: Written },
  words: readonly string[],
  mode: NonNullable<GraphSearchInput["mode"]>,
): Pick<GraphSearchHitVm, "score" | "reasons" | "title" | "passage"> | null {
  const title = cut(thing.title, words);
  const said = [thing.written?.text ?? "", ...thing.more].map((text) => cut(text, words));
  const passage = said.find(({ found }) => found.length > 0);
  const about = wordsOf(thing.written?.about ?? "");
  const meant = words.filter((word) => about.some((one) => one.startsWith(word)));
  const share = (found: readonly string[]) => found.length / words.length;
  // A thing called exactly what was asked is what was asked for.
  const called = wordsOf(thing.title).join(" ") === words.join(" ");
  const byName = mode === "meaning" ? 0 : called ? 1 : share(title.found) * 0.63;
  const byWords = mode === "meaning" ? 0 : share(passage?.found ?? []) * 0.94;
  const byMeaning = mode === "words" ? 0 : share(meant) * 0.66;
  const score = Math.round(1000 * (1 - (1 - byName) * (1 - byWords) * (1 - byMeaning)));
  if (score === 0) return null;
  const reasons = (
    [
      ["name", byName],
      ["words", byWords],
      ["meaning", byMeaning],
    ] satisfies [GraphSearchReason, number][]
  )
    .filter(([, strength]) => strength > 0)
    .sort((a, b) => b[1] - a[1])
    .map(([reason]) => reason);
  return {
    score,
    reasons,
    title: mode === "meaning" ? [{ text: thing.title, hit: false }] : title.parts,
    passage:
      passage !== undefined && byWords > 0
        ? passage.parts
        : byMeaning > 0
          ? [{ text: thing.written?.text ?? "", hit: false }]
          : [],
  };
}

/** Files the building index has read so far: each answer finds it further on. */
let read = 1240;
const TO_READ = 4914;

function indexOf(domain: string, fixture: SearchFixture): GraphSearchIndexVm {
  const meaning = fixture === "words" ? "absent" : "ready";
  if (fixture !== "building" || domain !== RIVER_DOMAIN.domain) {
    return { words: "ready", meaning, indexed: 0, total: 0 };
  }
  const indexed = Math.min(read, TO_READ);
  read += 310;
  const words = indexed === TO_READ ? "ready" : "building";
  return { words, meaning: words, indexed, total: TO_READ };
}

/** Every node of the drive that passes the filters of `input`, placed. */
function placedOf(input: GraphSearchInput): GraphPlacedNodeVm[] {
  const { target, collection, kind, tags, excluded_tags, properties } = input;
  const priorities: GraphFindInput["priorities"] =
    (input.priorities?.length ?? 0) > 0 ? input.priorities : ["high", "normal", "low"];
  const out: GraphPlacedNodeVm[] = [];
  let after: string | null = null;
  do {
    const page = findNodes({
      target,
      collection,
      kind,
      tags,
      excluded_tags,
      properties,
      priorities,
      direct: false,
      ...(after === null ? {} : { after }),
    });
    for (const group of page.groups) {
      for (const hit of group.hits) {
        out.push({
          node: hit.node,
          incoming: hit.incoming,
          file_extension: hit.file_extension ?? (TEXTS[hit.node.id] === undefined ? null : "md"),
          collection: group.collection ?? null,
          path: group.path,
        });
      }
    }
    after = page.next ?? null;
  } while (after !== null);
  return out;
}

export function searchNodes(
  input: GraphSearchInput,
  fixture: SearchFixture = "ready",
): GraphSearchOutput {
  const text = input.text.trim();
  if (text === "" || [...text].length > 512) {
    throw {
      code: "INVALID_ARGUMENT",
      reason: "/text",
      message: "1 to 512 characters",
      retryable: false,
    };
  }
  const mode = fixture === "words" ? "words" : (input.mode ?? "best");
  const words = wordsOf(text);
  const { domain } = input.target;
  const hits: GraphSearchHitVm[] = placedOf(input).flatMap((placed) => {
    const written = TEXTS[placed.node.id];
    // What `graph.find` finds in a description or a property, this finds too.
    const ranked = rank(
      { title: placed.node.title, more: moreOf(placed.node.id), written },
      words,
      mode,
    );
    return ranked === null ? [] : [{ placed, file: null, ...ranked }];
  });
  // What only a node can satisfy leaves files with none out (JS/AD-1).
  const nodesOnly =
    input.collection != null ||
    input.kind != null ||
    [input.tags, input.priorities, input.properties].some((list) => (list?.length ?? 0) > 0);
  if (!nodesOnly) {
    for (const { entry, name, folder, ...written } of FILES[domain] ?? []) {
      const ranked = rank({ title: name, more: [], written }, words, mode);
      if (ranked === null) continue;
      const link = pathLink(domain, [folder, name].filter((part) => part).join("/"));
      hits.push({ placed: null, file: { entry, name, folder, link }, ...ranked });
    }
  }
  hits.sort((a, b) => b.score - a.score);
  const at = input.after == null ? 0 : Number(input.after);
  const limit = input.limit ?? 30;
  return {
    ok: true,
    domain,
    revision: riverRevision(),
    count: hits.length,
    next: at + limit < hits.length ? String(at + limit) : null,
    hits: hits.slice(at, at + limit),
    index: indexOf(domain, fixture),
  };
}

/** Descriptions the search reads beside the titles. */
const moreOf = (id: string): string[] =>
  id === RIVER_IDS.harborWalk ? ["Fog over the pier; the pilot boat out at dawn."] : [];
