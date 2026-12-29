/**
 * What only a sky-bar search, a revisit check, or tag autocomplete asks of {@link Atlas} and
 * `use-search.ts`: a chunk of its own, matching `atlas-cypher.ts`, so opening the map never loads
 * search-only logic ahead of use.
 */
import type {
  DomainVm,
  GraphSearchHitVm,
  GraphSearchIndexVm,
  GraphSearchInput,
} from "@/lib/core/gen/operations";
import {
  type AskedWhere,
  type Atlas,
  type AtlasFound,
  type AtlasSearch,
  byText,
  domainOf,
  driveKey,
  isGone,
  JOIN,
  logPart,
  type NamedUnder,
  notHere,
  PAGE,
  type Part,
  type Place,
  type Refusal,
  type Scope,
  type SearchHit,
  type SoFar,
  type TagOption,
  TOGETHER_MS,
  type Tops,
} from "./atlas";
import type { AnswerPage, Asked } from "./use-search";

/** Hits a page holds: `graphFindPage`. */
const SEARCH_PAGE = 100;
/** The most things `graph.search` counts in one drive (its `MOST`): one more says there are more. */
const MOST_COUNTED = 1_000;
const NONE: readonly never[] = [];
const later = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/** The drives on the map that are on this device. */
export function readable(atlas: Atlas, hidden: readonly string[]): DomainVm[] {
  return atlas.drives.filter(
    (drive) => !hidden.includes(driveKey(drive)) && !atlas.absent.has(driveKey(drive)),
  );
}

/**
 * What `drive` refused with `error`. The graph module says the same of a node it does not know
 * and of a drive it does not: a drive knows its own nodes when its top can be read now, which
 * what was kept of it does not say.
 */
async function refusal(atlas: Atlas, drive: DomainVm, error: unknown): Promise<Refusal> {
  if (!isGone(error)) return notHere(error) ? "away" : "failed";
  try {
    await atlas.readDriveRoot(drive);
    return "gone";
  } catch (why: unknown) {
    return notHere(why) ? "away" : "failed";
  }
}

/**
 * Where the parts of `under` are, each asked of the drive it is said to be in, or of every drive
 * when nothing says. With `check`, one this atlas knows is asked for again: it may be gone.
 */
async function recall(
  atlas: Atlas,
  under: NamedUnder,
  check: boolean,
): Promise<{ places: Place[]; away: Set<string>; failed: Map<string, unknown> }> {
  const parts = under.id.split(JOIN);
  const out = { places: [] as Place[], away: new Set<string>(), failed: new Map() };
  const suffix = (drive: DomainVm) => `@${drive.domain}@${drive.server}`;
  const found = await Promise.all(
    parts.map(async (part, index) => {
      const held = atlas.placeKnown(part);
      const by = atlas.drives.find((drive) => part.endsWith(suffix(drive)));
      const said = under.drives?.length === parts.length ? under.drives[index] : undefined;
      const known = said === undefined || (held && driveKey(held.drive) === said) ? held : null;
      if (known && !check) return { place: known, refused: [] };
      const own = known?.id ?? (by === undefined ? part : part.slice(0, -suffix(by).length));
      const key = known ? driveKey(known.drive) : (said ?? (by && driveKey(by)));
      const asked =
        key === undefined ? atlas.drives : atlas.drives.filter((drive) => driveKey(drive) === key);
      if (key !== undefined && asked.length === 0) {
        return { place: null, refused: [{ key, why: "away" as Refusal, error: null }] };
      }
      const answers = await Promise.allSettled(
        asked.map((drive) =>
          atlas.client.call("graph.view_node", {
            target: { server: drive.server, domain: drive.domain },
            node: own,
          }),
        ),
      );
      const at = answers.findIndex(({ status }) => status === "fulfilled");
      if (at >= 0) {
        atlas.idOf(asked[at], own);
        return { place: { drive: asked[at], id: own }, refused: [] };
      }
      const refused = await Promise.all(
        answers.flatMap((one, at) =>
          one.status === "fulfilled"
            ? []
            : [
                refusal(atlas, asked[at], one.reason).then((why) => ({
                  key: driveKey(asked[at]),
                  why,
                  error: one.reason as unknown,
                })),
              ],
        ),
      );
      return { place: null, refused };
    }),
  );
  for (const { place, refused } of found) {
    if (place !== null) out.places.push(place);
    for (const { key, why, error } of refused) {
      if (why === "away") out.away.add(key);
      else if (why === "failed") out.failed.set(key, error);
    }
  }
  return out;
}

/** {@link Atlas.hasLost}. */
export async function hasLost(atlas: Atlas, id: string): Promise<boolean> {
  const { places, away, failed } = await recall(atlas, { id }, false);
  return places.length + away.size + failed.size === 0;
}

/** A question asked of whole drives: those it names, or every one on the map. */
export function whole(atlas: Atlas, { drives, hidden }: AskedWhere): Scope {
  const listed = new Set(atlas.drives.map(driveKey));
  const asked = atlas.drives.filter((drive) =>
    drives === null ? !hidden.includes(driveKey(drive)) : drives.includes(driveKey(drive)),
  );
  return {
    places: asked.map((drive) => ({ drive, collection: null })),
    away: (drives ?? []).filter((key) => !listed.has(key)).map(domainOf),
    failed: new Map(),
  };
}

/** Where a question goes; `null` when the collection it is narrowed to is gone. */
export async function scope(
  atlas: Atlas,
  where: AskedWhere,
  check: boolean,
): Promise<Scope | null> {
  const { drives, under } = where;
  if (under === null || atlas.isRoot(under.id)) return whole(atlas, where);
  const asked = (key: string) => drives === null || drives.includes(key);
  const { places, away, failed } = await recall(atlas, under, check);
  if (places.length + away.size + failed.size === 0) return null;
  return {
    places: places
      .filter(({ drive }) => asked(driveKey(drive)))
      .map(({ drive, id }) => ({ drive, collection: id })),
    away: [...away].filter(asked).map(domainOf),
    failed: new Map([...failed].filter(([key]) => asked(key))),
  };
}

/** `scope`'s drives that could not say, named beside the others; alone, they are the answer. */
export function unsaid({ places, failed }: Scope): string[] {
  const reasons = [...failed.values()];
  if (places.length === 0 && reasons.length > 0) throw reasons[0];
  for (const reason of reasons) logPart(reason);
  return [...failed.keys()].map(domainOf);
}

/**
 * {@link Atlas.readTop}, for a question asked `where`, whose answers are laid with it. While there
 * is somebody to tell what some drives found (`soFar`), a drive that is slow to say its top is slow
 * to answer, and one that is not asked is waited for a moment alone. But where only the top can
 * say what `under` is, it is waited for.
 */
export async function topFor(
  atlas: Atlas,
  { under }: AskedWhere,
  soFar: SoFar<never> | undefined,
): Promise<Tops> {
  const moment = later(TOGETHER_MS);
  const all = atlas.readTop();
  if (soFar === undefined || (under !== null && !atlas.hasRootGroup())) {
    await all;
    return { beside: (_, answer) => answer, laid: () => all, moment };
  }
  await Promise.race([all, moment]);
  return {
    moment,
    beside: async (drive, answer) => {
      const top = atlas.readOwnTop(drive);
      try {
        return await answer;
      } finally {
        await top;
      }
    },
    laid: async (asked) => {
      if (atlas.drives.every((drive) => asked.includes(drive))) await all;
    },
  };
}

/** Several drives' indexes as one: building while any is, there when any is. */
function oneIndex(all: readonly GraphSearchIndexVm[]): GraphSearchIndexVm | null {
  if (all.length === 0) return null;
  const state = (side: "words" | "meaning") =>
    all.some((one) => one[side] === "building")
      ? "building"
      : all.some((one) => one[side] === "ready")
        ? "ready"
        : "absent";
  const problems = all.flatMap(({ problem }) => problem ?? []);
  return {
    words: state("words"),
    meaning: state("meaning"),
    indexed: all.reduce((sum, one) => sum + one.indexed, 0),
    total: all.reduce((sum, one) => sum + one.total, 0),
    ...(problems.length === 0 ? {} : { problem: problems.join(" ") }),
  };
}

/** `question` asked where `target` says, which may turn out to be gone. */
async function searchIn(
  atlas: Atlas,
  question: AtlasSearch,
  target: Scope,
  tops: Tops,
  soFar?: SoFar<AtlasFound>,
): Promise<AtlasFound> {
  const missed = unsaid(target);
  const { limit, after } = question;
  const input: Omit<GraphSearchInput, "target"> = {
    text: question.text,
    mode: question.mode,
    ...(question.kind === null ? {} : { kind: question.kind }),
    ...(question.priorities.length === 0 ? {} : { priorities: question.priorities }),
    ...(question.tags.length === 0 ? {} : { tags: question.tags }),
    ...((question.excludedTags?.length ?? 0) === 0 ? {} : { excluded_tags: question.excludedTags }),
    ...(question.properties.length === 0 ? {} : { properties: question.properties }),
  };
  const asks = target.places.map(
    ({ drive, collection }): Part<Omit<GraphSearchInput, "target">> => ({
      drive,
      input: collection === null ? input : { ...input, collection },
    }),
  );
  const indexes = new Map<DomainVm, GraphSearchIndexVm>();
  // The drives with more than `graph.search` counts: each says one more than its most.
  const beyond = new Set<DomainVm>();
  const rank = new Map(atlas.drives.map((drive, at) => [drive, at]));
  // Of a drive that is still on its way there is nothing to say yet.
  const said = (holding: DomainVm[]) => ({
    drives: holding.map((drive) => drive.domain),
    beyond: beyond.size > 0,
    index: oneIndex([...indexes.values()]),
  });
  const { holding, gone, ...found } = await atlas.merge(
    asks,
    { limit, after },
    {
      read: async (ask, from) => {
        const { drive } = ask;
        const output = await tops.beside(
          drive,
          atlas.client.call("graph.search", {
            ...ask.input,
            target: { server: drive.server, domain: drive.domain },
            limit: PAGE,
            after: from,
          }),
        );
        indexes.set(ask.drive, output.index);
        if (output.count > MOST_COUNTED) beyond.add(ask.drive);
        const laid = (hit: GraphSearchHitVm): { own: string; hit: SearchHit }[] => {
          const { score, reasons, title, passage } = hit;
          const base = { drive, score, reasons, title, passage };
          if (hit.placed != null) {
            const placed = atlas.placed(drive, hit.placed);
            return [
              {
                own: hit.placed.node.id,
                hit: { ...base, id: placed.node.id, placed, file: null },
              },
            ];
          }
          if (hit.file == null) return [];
          const id = `file ${driveKey(drive)} ${hit.file.entry}`;
          return [{ own: id, hit: { ...base, id, placed: null, file: hit.file } }];
        };
        return {
          hits: () => output.hits.flatMap(laid),
          count: Math.min(output.count, MOST_COUNTED),
          next: output.next ?? null,
        };
      },
      compare: (a, b) => b.score - a.score || (rank.get(a.drive) ?? 0) - (rank.get(b.drive) ?? 0),
      idOf: (hit) => hit.id,
      // Only a collection can be gone: of a whole drive, the same words say it is not here.
      refusal: async ({ drive, input: { collection } }, error) =>
        collection == null && isGone(error) ? "away" : refusal(atlas, drive, error),
      whole: true,
      unsaid: missed,
      ready: () => tops.laid(asks.map(({ drive }) => drive)),
      soFar: soFar && {
        moment: tops.moment,
        tell: ({ holding, ...found }) =>
          soFar({
            ...found,
            ...said(holding),
            next: null,
            failed: missed,
            away: target.away,
            underGone: false,
          }),
      },
    },
  );
  return {
    ...found,
    ...said(holding),
    away: [...new Set([...target.away, ...found.away])],
    // What went between two pages is told by the tick that says so.
    underGone: gone && target.away.length + missed.length === 0 && after == null,
  };
}

/** {@link Atlas.searchAll}. */
export async function searchAll(
  atlas: Atlas,
  question: AtlasSearch,
  soFar?: SoFar<AtlasFound>,
): Promise<AtlasFound> {
  // Where a hit stands beside its like in another drive: read again when a drive moved since.
  const tops = await topFor(atlas, question, soFar);
  const foundScope = await scope(atlas, question, false);
  if (foundScope !== null) {
    const found = await searchIn(atlas, question, foundScope, tops, soFar);
    if (!found.underGone) return found;
  }
  // Told so far, it would not say that the collection is gone.
  const everywhere = await searchIn(atlas, question, whole(atlas, question), tops);
  return { ...everywhere, underGone: true };
}

/** {@link Atlas.tags}. */
export async function tags(
  atlas: Atlas,
  hidden: readonly string[] = [],
  drives: readonly string[] | null = null,
): Promise<TagOption[]> {
  if (!atlas.queries) return [];
  const asked =
    drives === null
      ? readable(atlas, hidden)
      : atlas.drives.filter(
          (drive) => drives.includes(driveKey(drive)) && !atlas.absent.has(driveKey(drive)),
        );
  if (asked.length === 0) return [];
  const perDrive = await Promise.allSettled(
    asked.map((drive) =>
      atlas.cachedTags(drive, async () => {
        const output = await atlas.client.call("graph.vocabulary", {
          target: { server: drive.server, domain: drive.domain },
        });
        return {
          revision: output.revision,
          list: output.tags.map(({ text, count }) => ({ text, count })),
        };
      }),
    ),
  );
  const merged = new Map<string, number>();
  for (const result of perDrive) {
    if (result.status !== "fulfilled") continue;
    for (const { text, count } of result.value) {
      merged.set(text, (merged.get(text) ?? 0) + count);
    }
  }
  return [...merged.entries()]
    .map(([text, count]) => ({ text, count }))
    .sort((a, b) => b.count - a.count || byText(a.text, b.text));
}

/** Words/meaning answer page for `use-search.ts`, matching `askCypher` in `atlas-cypher.ts`. */
export async function askWords(
  atlas: Atlas,
  { question, hidden, after }: Asked,
  soFar?: SoFar<AnswerPage>,
): Promise<AnswerPage> {
  const page = (found: AtlasFound): AnswerPage => ({
    ...found,
    nowhere: found.away.length > 0 && found.index === null,
    rows: null,
    about: null,
    table: null,
    cut: null,
    apart: NONE,
    problem: null,
  });
  const found = await searchAll(
    atlas,
    {
      text: question.text,
      mode: question.how === "cypher" ? "best" : question.how,
      drives: question.drives,
      hidden,
      under: question.under,
      kind: question.kind,
      priorities: question.priorities,
      tags: question.tags,
      excludedTags: question.excludedTags ?? [],
      properties: question.properties,
      limit: SEARCH_PAGE,
      after,
    },
    soFar && ((some) => soFar(page(some))),
  );
  return page(found);
}
