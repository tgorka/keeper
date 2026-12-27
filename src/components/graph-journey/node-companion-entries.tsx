/**
 * Context-menu and inspector doors for saved conversations and session promotion (story 2.6,
 * C2-REQ-17, CV/AD-2, CV/AD-3, CV/AD-5):
 *
 * - On a saved conversation's node (identified strictly by `t3_environment`, `t3_project`,
 *   `t3_thread` in `okf:extra`, never by title): leads back to the conversation — opening keeper's
 *   own chat view when reachable on this device, else T3's window via `companion_open`. A
 *   conversation of another machine's T3 is labelled as such and opened as a linked conversation.
 * - On any node, while the companion answers: a new conversation with one line in its draft that names the
 *   node (A3-REQ-05). It is not sent, and holds nothing of what is in the node.
 * - On a session folder's node, and on a saved conversation's node when it lies in a session
 *   folder: offers "Promote…" to open `PromotePanel` lazily for that session.
 */
import { ArrowUpRight, ExternalLink, MessageCirclePlus, MessageSquare } from "lucide-react";
import { type CoreClient, isCoreError } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm, GraphViewNodeOutput } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { nodeLink } from "@/lib/links/keeper-link";
import {
  conversationOriginNote,
  conversationRefOf,
  isOtherMachineConversation,
  type SavedConversationRef,
} from "@/lib/places/conversation-ref";
import type { Place } from "./atlas";
import type { RiverMenuEntry } from "./context-menu";
import { sentenceOf } from "./core-sentence";
import type {
  JourneyConversationShell,
  JourneyPromoteShell,
  PromoteTarget,
  TalkSubject,
} from "./shell-port";

const logCompanionNode = logFailure("journey.nodeCompanion");

export interface NodeCompanionActs {
  openChat(request: {
    node: GraphRiverNodeVm;
    threadId: string;
    environmentId: string;
    title: string;
  }): void;
  openPromote(request: {
    node: GraphRiverNodeVm;
    rootId: string;
    sessionId: string;
    sessionTitle: string;
  }): void;
  refuse(sentence: string): void;
}

export interface ResolvedNodeCompanion {
  conversation: SavedConversationRef | null;
  otherMachine: boolean;
  originNote: string | null;
  promote: PromoteTarget | null;
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null;

function directoryEntryOf(domain: string, value: unknown): string | null {
  const prefix = `files:${domain}/`;
  return typeof value === "string" && value.startsWith(prefix) ? value.slice(prefix.length) : null;
}

async function folderLocationOf(
  client: Pick<CoreClient, "call">,
  drive: DomainVm,
  entry: string,
): Promise<{ drive: string; path: string } | null> {
  try {
    const answer: unknown = await client.call("files.ls", {
      target: { server: drive.server, domain: drive.domain },
      entry,
    });
    if (!isRecord(answer) || !isRecord(answer.folder)) return null;
    const driveName = typeof answer.folder.drive === "string" ? answer.folder.drive : "";
    const path = typeof answer.folder.path === "string" ? answer.folder.path : "";
    return path === "" ? null : { drive: driveName, path };
  } catch (raw) {
    if (isCoreError(raw) && (raw.code === "NOT_FOUND" || raw.reason === "not_a_folder")) {
      return null;
    }
    logCompanionNode(raw);
    return null;
  }
}

/** Drive-relative path of the folder `node` IS (collection) or LIVES IN (saved conversation file). */
export async function driveFolderPathOf(
  client: Pick<CoreClient, "call">,
  drive: DomainVm,
  view: Pick<GraphViewNodeOutput, "node" | "properties">,
): Promise<{ drive: string; path: string } | null> {
  if (view.node.kind === "Collection") {
    const dir = view.properties.find((prop) => prop.key === "okf:directory")?.value;
    const entry = directoryEntryOf(drive.domain, dir);
    return entry === null ? null : folderLocationOf(client, drive, entry);
  }
  try {
    const { rows } = await client.call("graph.cypher", {
      target: { server: drive.server, domain: drive.domain },
      query:
        "MATCH (folder:Folder)-[:contains]->(file:File) WHERE file.id = $id RETURN folder.`okf:directory`",
      params: JSON.stringify({ id: view.node.id }),
    });
    for (const [cell] of rows) {
      const entry = directoryEntryOf(drive.domain, cell?.value);
      if (entry === null) continue;
      const loc = await folderLocationOf(client, drive, entry);
      if (loc !== null) return loc;
    }
  } catch (raw) {
    logCompanionNode(raw);
  }
  return null;
}

/** Resolve promotion target for a node (only for collections or saved conversation files). */
export async function resolveNodePromote(
  client: Pick<CoreClient, "call">,
  drive: DomainVm,
  view: Pick<GraphViewNodeOutput, "node" | "properties">,
  promote: JourneyPromoteShell | undefined,
  isSavedConversation: boolean,
): Promise<PromoteTarget | null> {
  if (promote === undefined) return null;
  if (view.node.kind !== "Collection" && !isSavedConversation) return null;
  const loc = await driveFolderPathOf(client, drive, view);
  if (loc === null) return null;
  try {
    return await promote.target(drive.domain, loc.drive, loc.path, isSavedConversation);
  } catch (raw) {
    logCompanionNode(raw);
    return null;
  }
}

function openRefusal(raw: unknown, fallback: string): string {
  if (
    typeof raw === "object" &&
    raw !== null &&
    "message" in raw &&
    typeof (raw as { message: unknown }).message === "string" &&
    (raw as { message: string }).message.trim() !== ""
  ) {
    return (raw as { message: string }).message.trim();
  }
  return sentenceOf(raw, fallback);
}

/**
 * Open the conversation `ref` from a map node: keeper's own chat view when reachable on this
 * device for a local conversation, else T3's window via `companion_open` (passing `environmentId`
 * so another machine's T3 opens as a linked conversation, the way 2.3 opens one).
 */
export function openSavedConversation(
  node: GraphRiverNodeVm,
  ref: SavedConversationRef,
  conversation: JourneyConversationShell | undefined,
  acts: Pick<NodeCompanionActs, "openChat" | "refuse">,
): void {
  if (conversation === undefined) {
    acts.refuse("Open this conversation in keeper on your computer.");
    return;
  }
  const localEnv = conversation.localEnvironment();
  const otherMachine = isOtherMachineConversation(ref, localEnv);
  if (!otherMachine && conversation.canChat() && conversation.chat !== undefined) {
    acts.openChat({
      node,
      threadId: ref.threadId,
      environmentId: ref.environmentId,
      title: node.title,
    });
    return;
  }
  void conversation.openInT3({ threadId: ref.threadId, environmentId: ref.environmentId }).then(
    (opened) => {
      if (!opened) acts.refuse("The companion window did not open.");
    },
    (raw: unknown) => {
      logCompanionNode(raw);
      acts.refuse(openRefusal(raw, "The companion window did not open."));
    },
  );
}

/** What it is called wherever it stands: no conversation is begun before the person sends it. */
export const ASK_ABOUT = "Ask about this…";

/** Whether a conversation about a node can be begun from here now. */
export const canAskAbout = (conversation: JourneyConversationShell | undefined): boolean =>
  conversation?.ask !== undefined && conversation.canChat();

/** Longer than keeper waits for T3 Code in all that begins one: what has not answered then may never. */
export const ASKS_WITHIN_MS = 60_000;

/** The press that is on its way: a second one would begin a second conversation. */
let asking: object | null = null;

export function askAbout(
  { title, link }: TalkSubject,
  conversation: JourneyConversationShell | undefined,
  refuse: (sentence: string) => void,
): void {
  if (asking !== null || conversation?.ask === undefined) return;
  const mine = {};
  asking = mine;
  const over = () => {
    clearTimeout(late);
    if (asking === mine) asking = null;
  };
  const why = "The conversation did not open.";
  const late = setTimeout(() => {
    over();
    refuse("The conversation has not opened yet. Look at Companion before you ask again.");
  }, ASKS_WITHIN_MS);
  conversation
    .ask({ title, link })
    .then(
      (opened) => {
        if (!opened) refuse(why);
      },
      (raw: unknown) => {
        logCompanionNode(raw);
        refuse(openRefusal(raw, why));
      },
    )
    .finally(over);
}

/** Context-menu entries for a stone or row: saved conversation opener and session promotion door. */
export async function nodeCompanionEntries(
  client: Pick<CoreClient, "call">,
  places: readonly Place[],
  node: GraphRiverNodeVm,
  conversation: JourneyConversationShell | undefined,
  promote: JourneyPromoteShell | undefined,
  acts: NodeCompanionActs,
): Promise<RiverMenuEntry[]> {
  if (places.length === 0 || (conversation === undefined && promote === undefined)) return [];
  const place = places[0];
  // In the first of the drives that have it, as the menu's other acts are.
  const link = nodeLink(place.drive.domain, place.id);
  const about: RiverMenuEntry[] = canAskAbout(conversation)
    ? [
        {
          kind: "item",
          id: "ask-about",
          label: ASK_ABOUT,
          icon: <MessageCirclePlus className="size-3.5" />,
          onSelect: () => askAbout({ title: node.title, link }, conversation, acts.refuse),
        },
      ]
    : [];
  let view: GraphViewNodeOutput;
  try {
    view = await client.call("graph.view_node", {
      target: { server: place.drive.server, domain: place.drive.domain },
      node: place.id,
    });
  } catch (raw) {
    logCompanionNode(raw);
    return about;
  }

  const ref = node.kind === "Collection" ? null : conversationRefOf(view);
  const items: RiverMenuEntry[] = [...about];

  if (ref !== null) {
    const localEnv = conversation?.localEnvironment() ?? null;
    const otherMachine = isOtherMachineConversation(ref, localEnv);
    const opensChat =
      !otherMachine && conversation?.canChat() === true && conversation.chat !== undefined;
    if (conversation === undefined) {
      items.push({
        kind: "item",
        id: "open-conversation",
        label: "Open conversation",
        icon: <MessageSquare className="size-3.5" />,
        why: "Open this conversation in keeper on your computer.",
        onSelect() {},
      });
    } else {
      items.push({
        kind: "item",
        id: "open-conversation",
        label: otherMachine
          ? "Open conversation (another machine)"
          : opensChat
            ? "Open conversation"
            : "Open conversation in T3 Code",
        icon: otherMachine ? (
          <ExternalLink className="size-3.5" />
        ) : (
          <MessageSquare className="size-3.5" />
        ),
        onSelect: () => openSavedConversation(node, ref, conversation, acts),
      });
      items.push(...(conversation.elsewhere?.(ref, opensChat) ?? []));
    }
  }

  const target = await resolveNodePromote(client, place.drive, view, promote, ref !== null);
  if (target !== null) {
    if (target.rootId !== null && target.sessionId !== null && target.unavailable === null) {
      const { rootId, sessionId, title } = target;
      items.push({
        kind: "item",
        id: "promote-session",
        label: "Promote…",
        icon: <ArrowUpRight className="size-3.5" />,
        onSelect: () => acts.openPromote({ node, rootId, sessionId, sessionTitle: title }),
      });
    } else {
      items.push({
        kind: "item",
        id: "promote-session",
        label: "Promote…",
        icon: <ArrowUpRight className="size-3.5" />,
        why: target.unavailable ?? "Promotion is not available for this session on this device.",
        onSelect() {},
      });
    }
  }

  return items.length === 0 ? [] : [{ kind: "separator", id: "sep-companion-node" }, ...items];
}

export { conversationOriginNote, conversationRefOf, isOtherMachineConversation };
