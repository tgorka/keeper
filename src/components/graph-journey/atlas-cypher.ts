/**
 * What only a query asks of the map ({@link Atlas}), and how its answer stands on the search stone
 * (`use-search.ts`): a chunk of its own, for the map is drawn without one. The bar loads it as it
 * unfolds, for the names and the questions it offers; a query that is kept, when it is asked again.
 */
import type {
  DomainVm,
  GraphCypherCellVm,
  GraphCypherOutput,
  GraphCypherProblemVm,
  GraphPlacedNodeVm,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import {
  type AskedWhere,
  type Atlas,
  type CypherAnswer,
  type CypherApart,
  type CypherAsk,
  type CypherMistake,
  type CypherPart,
  domainOf,
  driveKey,
  each,
  logPart,
  notHere,
  type SoFar,
} from "./atlas";
import { scope as findScope, topFor, unsaid, whole } from "./atlas-search";
import { type CypherTitle, type CypherVocabulary, NOT_ASKED_HERE } from "./cypher/contract";
import type { SearchQuestion } from "./search-question";
import type { AnswerCell, AnswerPage, AnswerPart, Asked, Question } from "./use-search";

const logTable = logFailure("journey.answerTable");

/** Rows a query answers with, of each drive. */
const CYPHER_ROWS = 200;
/** The same while it is narrowed to a collection: its rows are picked from these. */
const CYPHER_ROWS_UNDER = 1000;

/** The most rows `graph.cypher` answers. */
const MOST_NAMES = 1000;

/**
 * The name in `query` that a drive says it has not. Read from its sentence: any other sentence, and
 * these ones in other words, is told as the drive says it.
 */
function lacked(query: string, { message, start, end }: GraphCypherProblemVm): string | null {
  if (!/^(No .+ is called|There is no (kind|relation|property)) /.test(message)) return null;
  return query.slice(start, end).replace(/^`|`$/g, "") || null;
}

/** Why `drive` did not run a query. */
function apart(query: string, drive: DomainVm, problem: GraphCypherProblemVm): CypherApart {
  return {
    domain: drive.domain,
    lacks: lacked(query, problem),
    why: problem.message,
    again: /\bwas stopped\b|\btry again\b/i.test(problem.message),
  };
}

/**
 * What is wrong with `query` as several drives answered it: nothing when one can run it, for a name
 * another has not is no mistake; nor while a drive that may have the name was not heard (`all`).
 * Else what a drive that has every name says, or the one that read furthest, and of those one that
 * knows what was meant.
 */
function oneProblem(
  query: string,
  answers: readonly Pick<GraphCypherOutput, "problem">[],
  all: boolean,
): GraphCypherProblemVm | null {
  const problems = answers.map(({ problem }) => problem ?? null);
  if (problems.includes(null)) return null;
  const rank = (one: GraphCypherProblemVm) => [
    lacked(query, one) === null ? 1 : 0,
    one.start,
    one.replacement == null ? 0 : 1,
  ];
  const told = problems.reduce((best, one) => {
    if (best === null || one === null) return best ?? one;
    const [a, b] = [rank(best), rank(one)];
    const at = a.findIndex((value, i) => value !== b[i]);
    return at >= 0 && b[at] > a[at] ? one : best;
  }, null);
  return told !== null && !all && lacked(query, told) !== null ? null : told;
}

// ── The query, in each drive ──

const run = (
  atlas: Atlas,
  drive: DomainVm,
  input: { query: string; check?: boolean; limit?: number },
): Promise<GraphCypherOutput> =>
  atlas.client.call("graph.cypher", {
    ...input,
    target: { server: drive.server, domain: drive.domain },
  });

/** {@link Atlas.cypherAll}. */
export async function cypherAll(
  atlas: Atlas,
  ask: CypherAsk,
  soFar?: SoFar<CypherAnswer>,
): Promise<CypherAnswer> {
  const tops = await topFor(atlas, ask, soFar);
  const under = await findScope(atlas, ask, true);
  const scope = under ?? whole(atlas, ask);
  const failed = new Set(unsaid(scope));
  const away = new Set(scope.away);
  const narrowed = scope.places.some(({ collection }) => collection !== null);
  const drives = atlas.drives.filter((drive) => scope.places.some((one) => one.drive === drive));
  type Said = { drive: DomainVm; output: GraphCypherOutput };
  /** What the drives that ran the query say. */
  const told = (ran: readonly Said[]) => ({
    parts: ran.map(({ drive, output }) => ({
      drive,
      columns: output.columns,
      rows: output.rows,
      truncated: output.truncated,
      elapsedMs: output.elapsed_ms,
    })),
    isUnder: (drive: DomainVm, node: GraphPlacedNodeVm) =>
      !narrowed ||
      scope.places.some(
        (one) => one.drive === drive && node.path.some(({ id }) => id === one.collection),
      ),
    notes: [...new Set(ran.flatMap(({ output }) => output.note ?? []))],
    away: [...away],
    underGone: under === null,
  });
  const itRan = (one: Said | null): one is Said => one !== null && one.output.problem == null;
  const answers = await each(
    drives.map((drive) => ({ drive })),
    failed,
    async ({ drive }): Promise<Said | null> => {
      try {
        const limit = narrowed ? ask.limitUnder : ask.limit;
        const ran = run(atlas, drive, { query: ask.query, limit });
        return { drive, output: await tops.beside(drive, ran) };
      } catch (error: unknown) {
        if (!notHere(error)) throw error;
        away.add(drive.domain);
        return null;
      }
    },
    // What is wrong where, if anything, is said once every drive was heard.
    soFar && {
      moment: tops.moment,
      tell: (answers, slow) =>
        soFar({
          ...told(answers.filter(itRan)),
          apart: [],
          problem: null,
          failed: [...failed],
          slow,
        }),
    },
  );
  await tops.laid(drives);
  const said = answers.filter((one) => one !== null);
  const problem = await mistake(
    atlas,
    ask.query,
    ask,
    oneProblem(
      ask.query,
      said.map(({ output }) => output),
      failed.size + away.size === 0,
    ),
  );
  return {
    ...told(said.filter(itRan)),
    apart:
      problem !== null
        ? []
        : said.flatMap(({ drive, output }) =>
            output.problem == null ? [] : [apart(ask.query, drive, output.problem)],
          ),
    problem,
    failed: [...failed],
  };
}

/** {@link Atlas.checkCypher}. */
export async function checkCypher(
  atlas: Atlas,
  query: string,
  where: AskedWhere,
): Promise<CypherMistake | null> {
  const { here, failed, all } = await asked(atlas, where);
  const answers = await each(
    here.map((drive) => ({ drive })),
    failed,
    ({ drive }) => run(atlas, drive, { query, check: true }),
  );
  return mistake(atlas, query, where, oneProblem(query, answers, all && failed.size === 0));
}

/**
 * `problem`, or that it is none on the whole map: a name `query` uses is in a drive that is not
 * asked, for the query is narrowed.
 */
async function mistake(
  atlas: Atlas,
  query: string,
  { drives, hidden, under }: AskedWhere,
  problem: GraphCypherProblemVm | null,
): Promise<CypherMistake | null> {
  if (problem === null || (drives === null && under === null)) return problem;
  if (lacked(query, problem) === null) return problem;
  const everywhere = { drives: null, hidden, under: null };
  if ((await checkCypher(atlas, query, everywhere)) !== null) return problem;
  const place =
    under === null
      ? `in ${(drives ?? []).map(domainOf).join(" and ")}`
      : `under ${under.title ?? "this folder"}`;
  return { ...problem, message: `Not ${place}.`, replacement: null, narrowed: true };
}

/** The drives on this device that a query asked `where` goes to; `all` when no other would. */
async function asked(
  atlas: Atlas,
  where: AskedWhere,
): Promise<{ here: DomainVm[]; failed: Set<string>; all: boolean }> {
  const scope = (await findScope(atlas, where, false)) ?? whole(atlas, where);
  const drives = atlas.drives.filter((drive) => scope.places.some((one) => one.drive === drive));
  const here = drives.filter((drive) => !atlas.absent.has(driveKey(drive)));
  return {
    here,
    failed: new Set(scope.failed.keys()),
    all: scope.away.length === 0 && here.length === drives.length,
  };
}

/** Merged Cypher vocabularies cached per `Atlas` instance and `forgotEpoch`. */
const cypherVocabCache = new WeakMap<
  Atlas,
  { epoch: number; map: Map<string, Promise<CypherVocabulary>> }
>();

function cachedCypherVocabulary(
  atlas: Atlas,
  drivesKey: string,
  full: boolean,
  make: () => Promise<{ value: CypherVocabulary; partial: boolean }>,
): Promise<CypherVocabulary> {
  const epoch = atlas.forgotEpoch;
  let slot = cypherVocabCache.get(atlas);
  if (slot === undefined || slot.epoch !== epoch) {
    slot = { epoch, map: new Map() };
    cypherVocabCache.set(atlas, slot);
  }
  const fullKey = `${drivesKey}:full`;
  const cachedFull = slot.map.get(fullKey);
  if (cachedFull !== undefined) return cachedFull;
  const key = full ? fullKey : `${drivesKey}:lite`;
  const cached = slot.map.get(key);
  if (cached !== undefined) return cached;
  const map = slot.map;
  const made = make().then(({ value, partial }) => {
    if (partial && map.get(key) === made) map.delete(key);
    return value;
  });
  map.set(key, made);
  made.catch(() => {
    if (map.get(key) === made) map.delete(key);
  });
  return made;
}

/** {@link Atlas.vocabulary}. */
export async function vocabulary(
  atlas: Atlas,
  where: AskedWhere,
  options?: { readonly resolveProperties?: boolean },
): Promise<CypherVocabulary> {
  const resolveProperties = options?.resolveProperties ?? true;
  const [{ oneVocabulary }, { here }] = await Promise.all([
    import("./cypher/vocabulary"),
    asked(atlas, where),
  ]);
  const drivesKey = here.map(driveKey).sort().join("|");
  return cachedCypherVocabulary(atlas, drivesKey, resolveProperties, async () => {
    const failed = new Set<string>();
    const drives = await each(
      here.map((drive) => ({ drive })),
      failed,
      async ({ drive }) => ({
        names: await atlas.readVocabulary(drive),
        read: (query: string) => names(atlas, drive, query),
      }),
    );
    return {
      value: await oneVocabulary(drives, { resolveProperties }),
      partial: failed.size > 0,
    };
  });
}

/** {@link Atlas.propertiesCalled}, of `drives`. */
export async function propertiesCalled(
  atlas: Atlas,
  written: string,
  drives: readonly DomainVm[],
): Promise<string[]> {
  const { KEYS_OF_NODES, called } = await import("./cypher/vocabulary");
  const keys = await Promise.all(drives.map((drive) => names(atlas, drive, KEYS_OF_NODES)));
  return called(written, [...new Set(keys.flat())]);
}

/** The names that `query` answers in `drive`; none when it cannot. */
async function names(atlas: Atlas, drive: DomainVm, query: string): Promise<string[]> {
  try {
    const { rows } = await run(atlas, drive, { query, limit: MOST_NAMES });
    return rows.flatMap(([cell]) => (cell?.kind === "text" ? cell.text : []));
  } catch (error: unknown) {
    logPart(error);
    return [];
  }
}

// ── Its answer, on the stone ──

/** A tag is a node to a query, and stands nowhere on the map: it is a word there, never a row. */
const isPlace = ({ node }: GraphPlacedNodeVm): boolean => node.kind !== "Tag";

/** Whether the rows are one column of what stands on the map, and nothing where there is none. */
function isList(parts: readonly CypherPart[]): boolean {
  const rows = parts.flatMap((part) => part.rows);
  const isOne = ([cell]: readonly GraphCypherCellVm[]) =>
    cell.kind === "node" && cell.nodes.every(isPlace);
  return (
    rows.some((row) => row.length === 1 && isOne(row)) &&
    rows.every((row) => row.length === 1 && (row[0].kind === "null" || isOne(row)))
  );
}

/**
 * A query's answer: a list when it is one column of nodes, else a table. Narrowed to a collection,
 * it is the rows that hold something under it: a query says for itself where it looks.
 */
export async function askCypher(
  atlas: Atlas,
  { question, hidden }: Asked,
  soFar?: SoFar<AnswerPage>,
): Promise<AnswerPage> {
  if (!atlas.queries) {
    // Said as what is wrong with the query: the answer then stands, and nothing asks it again.
    return pageOf(atlas, question, {
      parts: [],
      apart: [],
      isUnder: () => false,
      problem: { message: NOT_ASKED_HERE, start: 0, end: 0, unfinished: false },
      notes: [],
      failed: [],
      away: [],
      underGone: false,
      slow: [],
    });
  }
  // Read beside the query, so a table is drawn as soon as there is one.
  void import("./answer-table").catch(logTable);
  const answer = await atlas.cypherAll(
    {
      query: question.text,
      drives: question.drives,
      hidden,
      under: question.under,
      limit: CYPHER_ROWS,
      limitUnder: CYPHER_ROWS_UNDER,
    },
    soFar &&
      ((found) => {
        const page = pageOf(atlas, question, found);
        // No rows yet is no answer: the ones on their way may have them.
        if (page.rows !== 0) soFar(page);
      }),
  );
  return pageOf(atlas, question, answer);
}

function pageOf(
  atlas: Atlas,
  question: SearchQuestion,
  { parts, apart, isUnder, problem, notes, failed, away, underGone, slow }: CypherAnswer,
): AnswerPage {
  const all = question.under === null || underGone;
  const kept = parts
    .map((part) => ({
      ...part,
      rows: part.rows.filter(
        (row) => all || row.some(({ nodes }) => nodes.some((node) => isUnder(part.drive, node))),
      ),
    }))
    .filter(({ rows }) => rows.length > 0);
  const list = isList(kept);
  const cut = parts.filter(({ truncated }) => truncated);
  const table = kept.map(
    ({ drive, columns, rows, elapsedMs }): AnswerPart => ({
      drive,
      columns,
      elapsedMs,
      rows: rows.map((row) =>
        row.map((cell) => ({
          ...cell,
          hits: cell.nodes.map((node) => (isPlace(node) ? atlas.hitOf(drive, node) : null)),
        })),
      ),
    }),
  );
  const rows = table.flatMap(({ rows }) => rows);
  const found = ({ hits }: AnswerCell) => hits.filter((hit) => hit !== null);
  const hits = rows.flatMap((row) => row.flatMap(found));
  const first = rows.flatMap((row) => row.map(found).find((one) => one.length > 0) ?? []);
  return {
    hits,
    about: list ? null : [...new Map(first.map((hit) => [hit.id, hit])).values()],
    count: hits.length,
    next: null,
    failed,
    drives: kept.map(({ drive }) => drive.domain),
    away,
    nowhere: parts.length === 0 && problem === null,
    index: null,
    underGone,
    rows: rows.length,
    table: list ? null : table,
    cut:
      cut.length === 0
        ? null
        : {
            rows: cut.map(({ drive, rows }) => ({ domain: drive.domain, rows: rows.length })),
            all: cut.length === parts.length,
          },
    apart,
    problem,
    notes,
    slow,
  };
}

// ── What the bar offers to ask ──

/** The four the bar offers first (EXPERIENCE.md › States of the bar), of those the drives have. */
const FIRST_ASKED = ["linked-from", "fullest-folders", "tagged", "connected"];
const MOST_ASKED = 4;

/** Names that say `text`; with `collection`, of folders alone or of files alone. */
const MOST_TITLES = 10;
const TITLES_PAGE = 100;
const MAX_TITLE_ASKED = 512;

export async function cypherTitles(
  atlas: Atlas,
  where: AskedWhere,
  text: string,
  collection?: boolean,
): Promise<CypherTitle[]> {
  const kind = collection === undefined ? null : collection ? "Collection" : "Resource";
  const { hidden, drives, under } = where;
  const placed =
    text.trim() === ""
      ? // Nothing said yet: what changed last.
        (
          await atlas.search({
            priorities: ["high", "normal", "low"],
            ...(kind === null ? {} : { kind }),
            sort: "date",
            limit: MOST_TITLES,
            hidden:
              drives === null
                ? hidden
                : atlas.drives.map(driveKey).filter((one) => !drives.includes(one)),
            ...(under === null ? {} : { collection: under.id, direct: false }),
          })
        ).hits
      : (
          await atlas.searchAll({
            text: text.trim().slice(0, MAX_TITLE_ASKED),
            mode: "words",
            drives,
            hidden,
            under,
            kind,
            priorities: [],
            tags: [],
            properties: [],
            limit: TITLES_PAGE,
          })
        ).hits.flatMap((hit) =>
          hit.placed !== null && hit.reasons.includes("name") ? [hit.placed] : [],
        );
  return placed.slice(0, MOST_TITLES).map(({ node, path }) => ({
    title: node.title,
    where:
      path
        .slice(1)
        .map((one) => one.title)
        .join(" › ") ||
      (path[0]?.title ?? ""),
    collection: node.kind === "Collection",
  }));
}

const logHelp = logFailure("journey.cypherHelp");
const NO_WORDS: CypherVocabulary = {
  kinds: [],
  relations: [],
  joins: [],
  properties: [],
  tags: [],
  functions: [],
};

/** Load Cypher vocabulary and starter questions for `where`. */
export async function loadCypherHelp(
  atlas: Atlas,
  where: AskedWhere,
  onVocabulary: (vocabulary: CypherVocabulary) => void,
  onQuestions: (questions: readonly Question[]) => void,
  options?: { readonly full?: boolean },
): Promise<void> {
  let names = NO_WORDS;
  if (atlas.queries) {
    try {
      names = await vocabulary(atlas, where, { resolveProperties: options?.full ?? true });
    } catch (error: unknown) {
      logHelp(error);
    }
  }
  onVocabulary(names);
  try {
    onQuestions(await questionsOf(names));
  } catch (error: unknown) {
    logHelp(error);
    onQuestions([]);
  }
}

const questionsCache = new WeakMap<CypherVocabulary, Promise<readonly Question[]>>();

/** The panel's questions that these names can ask. */
export function questionsOf(vocabulary: CypherVocabulary): Promise<readonly Question[]> {
  const cached = questionsCache.get(vocabulary);
  if (cached !== undefined) return cached;
  const made = import("./cypher/templates").then(
    ({ offeredTemplates, sentenceParts, writeTemplate }) => {
      const offered = offeredTemplates(vocabulary);
      const first = FIRST_ASKED.flatMap((id) => offered.find((one) => one.id === id) ?? []);
      return [...new Set([...first, ...offered])].slice(0, MOST_ASKED).flatMap((template) => {
        const query = writeTemplate(template, vocabulary);
        return query === null ? [] : [{ id: template.id, parts: sentenceParts(template), query }];
      });
    },
  );
  questionsCache.set(vocabulary, made);
  made.catch(() => {
    if (questionsCache.get(vocabulary) === made) questionsCache.delete(vocabulary);
  });
  return made;
}
