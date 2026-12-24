/**
 * The two acts on topics (graph-modules 8.3, D-71), over `CoreClient` alone: which of them a stone or
 * a row can have and why not, a new topic, a page moved from one topic to another, and the way back
 * from each. Every act is one `graph.edit` in the one drive it names (D-47), and none of them asks
 * anything of a file: a page is in a topic by its tag (D-58).
 *
 * What an edit may be is Rust's to say (`topic_edits.rs`). What is said here too is said before
 * anything is typed.
 */
import type { CoreClient } from "@/lib/core";
import type {
  DomainVm,
  GraphEditOutput,
  GraphEditVm,
  GraphFindOutput,
  GraphRiverNodeVm,
  GraphSetRulesInput,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { nameKey, type Place } from "./atlas";
import { PROPOSED_SENTENCE, verdictOf } from "./use-inspector";

const logTopics = logFailure("journey.topics");

/** The profile version that has topics (`SINCE` in `topic_edits.rs`). */
const SINCE = 3;
/** The module whose stone holds the topics. */
const WIKI = "wiki";
const PROFILE_VERSION = "okf:profile_version";
/** Members one page of `graph.find` answers: `graphFindPage`. */
const PAGE = 100;
/** After every topic that has a number. */
const UNNUMBERED = 100;
/** As many topics of one level as a drive is advised to have (AD-9 of graph-modules). */
export const ADVISED = 10;

/** Said where a topic would stand at a third level (`PLAIN_TAG` in `topic_edits.rs`). */
export const PLAIN_TAG =
  "A topic has at most two levels. A third one is a plain tag: write it on the page itself.";

export interface Topic {
  tag: string;
  title: string;
  /** Its `keeper:priority`, lower first. */
  number: number | null;
}

/** A tag that has a page in a topic: that topic's, or one below it. */
export interface Leaving {
  tag: string;
  topic: Topic;
}

export type TopicAct = "new" | "move";

/** One drive's part of what was pressed, and whether the act can be done there. */
export interface Offer extends Place {
  /** Why it cannot; `null` when it can. */
  why: string | null;
  /** As its drive has it. */
  node: GraphRiverNodeVm;
  /** The folder it lies in. */
  parent: GraphRiverNodeVm | null;
  /** Its tags, as this device's waiting edits leave them. */
  tags: readonly string[];
  /** Of a page: how it is in its topics. */
  leaves: readonly Leaving[];
}

/** An act somebody asked for. */
export interface TopicAsk {
  act: TopicAct;
  node: GraphRiverNodeVm;
  offers: readonly Offer[];
  /** What had the focus when it was asked: it has it again when nothing was done. */
  from?: Element | null;
}

/** The rules of a place as somebody leaves them, and what they said before (D-92). */
export type Ruling = Omit<GraphSetRulesInput, "target">;

/** An act that was done, and the way back from it: an edit, or a place's rules as they were. */
export interface TopicDone {
  act: "done";
  title: string;
  lines: readonly string[];
  undo: ({ drive: DomainVm; title: string } & ({ edit: GraphEditVm } | { rules: Ruling })) | null;
}

export type TopicState = TopicAsk | TopicDone;

type Client = Pick<CoreClient, "call">;
const targetOf = ({ server, domain }: DomainVm) => ({ server, domain });
const topicOf = ({ tag, title, priority_number }: GraphRiverNodeVm): Topic => ({
  tag: tag ?? "",
  title,
  number: priority_number ?? null,
});
const levels = (tag: string) => tag.split("/").length;
const upTo = (tag: string, most: number) => tag.split("/").slice(0, most).join("/");
/** Whether `tag` has a page in the topic of `above`. */
const isIn = (tag: string, above: string) => tag === above || tag.startsWith(`${above}/`);

// ── What can be done ─────────────────────────────────────────────────────────────────────────

/** The version of the profile `drive`'s graph has; `null` when it says none. */
async function versionOf(client: Client, drive: DomainVm): Promise<number | null> {
  const target = targetOf(drive);
  const { path, focus } = await client.call("graph.river", {
    target,
    focus: null,
    layout: "journey",
    budget: 1,
  });
  const root = await client.call("graph.view_node", { target, node: path[0]?.id ?? focus });
  const value = root.properties.find(({ key }) => key === PROFILE_VERSION)?.value;
  return typeof value === "number" ? value : null;
}

/** Those of `tags` that have a page in a topic of `drive`, each with the nearest one. */
async function leavesOf(
  client: Client,
  drive: DomainVm,
  tags: readonly string[],
): Promise<Leaving[]> {
  const topics = new Map<string, Topic>();
  await Promise.all(
    [...new Set(tags.flatMap((tag) => [upTo(tag, 1), upTo(tag, 2)]))].map(async (tag) => {
      const { groups } = await client.call("graph.find", {
        target: targetOf(drive),
        kind: "Collection",
        properties: [`keeper:tag=${tag}`],
        limit: 1,
      });
      const node = groups[0]?.hits[0]?.node;
      if (node?.tag === tag) topics.set(tag, topicOf(node));
    }),
  );
  return tags.flatMap((tag) => {
    const topic = topics.get(upTo(tag, 2)) ?? topics.get(upTo(tag, 1));
    return topic === undefined ? [] : [{ tag, topic }];
  });
}

/** The wiki; in a drive with no modules yet, the folder of its name. */
const isWiki = ({ module, title }: GraphRiverNodeVm) =>
  module === WIKI || (module == null && nameKey(title) === WIKI);

/** What one drive says of the thing pressed: what it is there for, and why that cannot be done. */
interface Read extends Offer {
  act: TopicAct | null;
  /** Why nothing can be done there, whatever is asked. */
  off: string | null;
}

async function readIn(client: Client, { drive, id }: Place): Promise<Read> {
  const view = await client.call("graph.view_node", { target: targetOf(drive), node: id });
  const { node, parent = null, tags_removing = [] } = view;
  const tags = view.tags.filter((tag) => !tags_removing.includes(tag));
  const read = { drive, id, node, parent, tags, leaves: [], act: null, why: null, off: null };
  // What has nothing to do with topics is asked nothing more.
  if (!isWiki(node) && node.tag == null && tags.length === 0 && parent?.tag == null) return read;
  const [version, leaves] = await Promise.all([
    versionOf(client, drive),
    isWiki(node) || node.tag != null ? [] : leavesOf(client, drive, tags),
  ]);
  const old = version === null || version < SINCE;
  const act: TopicAct | null =
    node.tag != null || node.module === WIKI || (old && isWiki(node))
      ? "new"
      : leaves.length > 0 || parent?.tag != null
        ? "move"
        : null;
  const off = old
    ? `Topics need version ${SINCE} of the graph's profile, and this drive has ${version === null ? "none" : `version ${version}`}.`
    : view.editable
      ? null
      : (view.read_only_reason ?? "It cannot be changed here.");
  const why =
    act === "new"
      ? node.tag != null && levels(node.tag) > 1
        ? PLAIN_TAG
        : null
      : leaves.length > 0
        ? null
        : `It is in “${parent?.title}” because it lies in that folder. A move changes a page's tag and no folder, and it has no topic's tag.`;
  return { ...read, leaves, act, why, off };
}

/**
 * What can be done with `node`, which stands at `places`, one in each drive that has it: a new topic
 * in the wiki or in a topic, a move for a page of one, and nothing for anything else. A drive where
 * an act cannot be done is among its offers, with the reason; so is one that could not be read.
 */
export async function offersOf(
  client: Client,
  places: readonly Place[],
  node: GraphRiverNodeVm,
): Promise<Omit<TopicAsk, "node">[]> {
  const read = await Promise.all(
    places.map((place) =>
      readIn(client, place).catch((raw: unknown): Read => {
        logTopics(raw);
        const act = isWiki(node) || node.tag != null ? "new" : null;
        const off = "keeper could not read this drive now.";
        return { ...place, node, parent: null, tags: [], leaves: [], act, why: null, off };
      }),
    ),
  );
  const acts = (["new", "move"] as const).filter((act) => read.some((one) => one.act === act));
  return acts.map((act) => ({
    act,
    offers: read.map(({ act: own, why, off, ...offer }) => ({
      ...offer,
      why:
        off ??
        (own === act
          ? why
          : `In this drive “${offer.node.title}” is no ${act === "new" ? "topic" : "page of one"}.`),
    })),
  }));
}

const byText = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0);
const inOrder = (a: Topic, b: Topic): number =>
  (a.number ?? UNNUMBERED) - (b.number ?? UNNUMBERED) || byText(a.title, b.title);

/** The topics of `drive`'s wiki, by their priorities, each followed by those in it. */
export async function topicsOf(client: Client, drive: DomainVm): Promise<Topic[]> {
  const target = targetOf(drive);
  const found = new Map<string, Topic>();
  const wikis = await client.call("graph.find", {
    target,
    kind: "Collection",
    properties: [`keeper:module=${WIKI}`],
    limit: PAGE,
  });
  for (const { node } of wikis.groups.flatMap(({ hits }) => hits)) {
    let after: string | null = null;
    do {
      const page: GraphFindOutput = await client.call("graph.find", {
        target,
        collection: node.id,
        direct: false,
        kind: "Collection",
        limit: PAGE,
        ...(after === null ? {} : { after }),
      });
      for (const hit of page.groups.flatMap(({ hits }) => hits)) {
        if (hit.node.tag != null) found.set(hit.node.tag, topicOf(hit.node));
      }
      after = page.next ?? null;
    } while (after !== null);
  }
  const all = [...found.values()].sort(inOrder);
  const first = all.filter(({ tag }) => levels(tag) === 1 || !found.has(upTo(tag, 1)));
  return first.flatMap((topic) => [
    topic,
    ...all.filter(({ tag }) => levels(topic.tag) === 1 && tag.startsWith(`${topic.tag}/`)),
  ]);
}

/** The number a new topic is offered: the next ten after the last of `beside`, if any has one. */
export function nextNumber(beside: readonly Topic[]): number | null {
  const last = Math.max(...beside.map(({ number }) => number ?? -1), -1);
  return last < 0 ? null : Math.min(Math.floor(last / 10) * 10 + 10, UNNUMBERED - 1);
}

// ── The acts ─────────────────────────────────────────────────────────────────────────────────

/** `asked` in `drive`: what became of it in words. Throws what refused it. */
export async function edited(
  client: Client,
  drive: DomainVm,
  asked: GraphEditVm | Ruling,
): Promise<{ said: string; made: string | null; proposed: boolean }> {
  const target = targetOf(drive);
  const answer: unknown = await ("kind" in asked
    ? client.call("graph.edit", { target, edit: asked })
    : client.call("graph.set_rules", { target, ...asked }));
  const { ok, kept, sentence, created_node } = answer as Partial<GraphEditOutput>;
  const said = { said: sentence ?? "", made: created_node ?? null, proposed: false };
  // It took back one that was never sent, or the graph is as it asks already.
  if (ok === true && kept === false) return said;
  const verdict = verdictOf(answer);
  if (verdict.kind === "refused") throw new Error(verdict.sentence);
  return verdict.kind === "proposed"
    ? { said: `${PROPOSED_SENTENCE}.`, made: null, proposed: true }
    : said;
}

export interface NewTopic {
  title: string;
  description: string;
  /** The tag it defines, whole. */
  tag: string;
  priority: number | null;
}

/** Make a topic in the wiki or the topic of `offer`: one change, which one press takes back. */
export async function makeTopic(
  client: Client,
  { drive, id, node }: Offer,
  { title, description, tag, priority }: NewTopic,
): Promise<TopicDone> {
  const { said, made } = await edited(client, drive, {
    kind: "add_topic",
    parent: id,
    title,
    tag,
    ...(description.trim() === "" ? {} : { description }),
    ...(priority === null ? {} : { priority }),
  });
  const name = `“${title.trim()}”`;
  return {
    act: "done",
    title: `New topic ${name} in ${node.title}`,
    lines: [said],
    undo:
      made === null
        ? null
        : {
            drive,
            edit: { kind: "archive_node", node_id: made },
            title: `${name} is taken back`,
          },
  };
}

/** Move the page of `offer` out of one topic and into another: its tag alone, in one change. */
export async function movePage(
  client: Client,
  { drive, id, node, parent, tags }: Offer,
  { tag, topic }: Leaving,
  to: Topic,
): Promise<TopicDone> {
  const { said, proposed } = await edited(client, drive, {
    kind: "move_topic",
    node_id: id,
    from: tag,
    to: to.tag,
  });
  const name = `“${node.title}”`;
  const other = tags.find((one) => one !== tag && isIn(one, topic.tag));
  return {
    act: "done",
    title: `${name} goes from ${topic.title} to ${to.title}`,
    lines: [
      said,
      ...(isIn(to.tag, topic.tag) ? [`${topic.title} lists it still, as all that is in it.`] : []),
      ...(other === undefined
        ? []
        : [`It is in ${topic.title} by “${other}” too, and stays there.`]),
      ...(parent?.tag != null && isIn(parent.tag, topic.tag)
        ? [`It lies in the folder “${parent.title}”, so that stone lists it as before.`]
        : []),
      node.kind === "Collection"
        ? "The folder stays where it is."
        : `The file stays where it is. If it names its tags itself, it still says “${tag}”.`,
    ],
    undo: proposed
      ? null
      : {
          drive,
          edit: { kind: "move_topic", node_id: id, from: to.tag, to: tag },
          title: `${name} is back in ${topic.title}`,
        },
  };
}

/** Take back what was done, by one edit. */
export async function takeBack(
  client: Client,
  { drive, title, ...undo }: NonNullable<TopicDone["undo"]>,
): Promise<TopicDone> {
  const { said } = await edited(client, drive, "rules" in undo ? undo.rules : undo.edit);
  return { act: "done", title, lines: [said], undo: null };
}
