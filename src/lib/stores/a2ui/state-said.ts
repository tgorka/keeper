/**
 * What the page of a panel repeats of its saved states (D-125), kept as a file is read for whatever reason: a file never
 * changes, so none is read twice. In this window's memory alone, and without a value of the state or a typed word.
 */

/** How many files are remembered, the last heard last. */
const MOST = 300;
/** The most links of one drawing; its page names fewer. */
const MOST_LINKS = 200;

type Bag = Record<string, unknown>;
const isBag = (value: unknown): value is Bag => typeof value === "object" && value !== null;

const said = new Map<string, unknown>();

/** The links to nodes in a drawing. */
function linksIn(components: unknown): string[] {
  const links: string[] = [];
  for (const one of Array.isArray(components) ? components : []) {
    if (!isBag(one)) continue;
    for (const link of Array.isArray(one.nodes) ? one.nodes : [one.node]) {
      if (typeof link === "string" && links.length < MOST_LINKS) links.push(link);
    }
  }
  return links;
}

/** `file`, whose text was just read, is held under `key`; what is no object says nothing. */
export function heardState(key: string, file: unknown): void {
  const { panel_id, title, tags, origin, components } = isBag(file) ? file : {};
  const { agent, t3_thread, t3_environment } = isBag(origin) ? origin : {};
  const nodes = linksIn(components);
  said.delete(key);
  said.set(key, {
    panel_id,
    title,
    tags,
    origin: { agent, t3_thread, t3_environment },
    components: [{ nodes }],
  });
  const [oldest] = said.keys();
  if (said.size > MOST && oldest !== undefined) said.delete(oldest);
}

/** What the file under `key` says; `undefined` where it was not read yet. */
export const saidOfState = (key: string): unknown => said.get(key);

/** Test-only: forget every one. */
export function forgetSaidForTest(): void {
  said.clear();
}
