/**
 * T3 Code's client as a place on the river map (D-122): there while the view lives inside keeper's window,
 * or is asked for, and gone with it. Its face is drawn by `components/agents-inside/stone-face.tsx`, which
 * the map loads as the person comes to stand there; what this says is its title and its neighbours.
 *
 * The neighbours are recorded facts of the conversation's row in keeper's own list: the file it is saved
 * in, the sessions its project is worked on in, and the people those list. Their rooms are left out: a room
 * opens outside the river, and nothing here leads out of it. Nothing is taken from what an agent wrote, and
 * nothing of it enters a graph or is kept. A conversation keeper has no row for, as another machine's that
 * is not listed, has none.
 */
import { useEffect, useMemo, useState } from "react";
import type { PlaceLink, PlaceVm } from "@/components/graph-journey/places/contract";
import { titleOf } from "@/lib/companion-rows";
import { logFailure } from "@/lib/failure";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { plain } from "@/lib/people/people";
import { type ProjectLinks, projectLinks } from "@/lib/people/sessions";
import { useSessionsRead } from "@/lib/people/use-sessions";
import { useCompanion } from "@/lib/stores/companion";
import {
  type CompanionInsideStore,
  riverMeasured,
  useCompanionInside,
} from "@/lib/stores/companion-inside";
import {
  readSavedConversationNodes,
  resolveSavedNode,
  type SavedNodeResolution,
} from "./companion-saved";
import { environmentOfProject } from "./conversation-ref";
import { publishPlace } from "./published";
import { CONVERSATION_PLACE_ID } from "./requested-place";
import { sessionLink } from "./session-link";
import { useSeen } from "./views-here";

const drawFace = () =>
  import("@/components/agents-inside/stone-face").then((module) => module.StoneFace);

/** What the conversation of `row` leads to, the nearest first: the bank has room for the first ones. */
export function neighboursOf(
  row: ThreadRowVm,
  saved: SavedNodeResolution | null,
  session: ProjectLinks | undefined,
): PlaceLink[] {
  const links: PlaceLink[] = [];
  if (saved?.kind === "node") {
    links.push({
      id: "saved",
      verb: "Saved in",
      title: plain(saved.title.trim() || titleOf(row)),
      icon: "file",
      drive: { domain: saved.domain },
      target: { to: "node", link: saved.link },
    });
  }
  for (const one of session?.sessions ?? []) {
    const link = sessionLink(one);
    links.push({ ...link, title: plain(link.title), detail: link.detail && plain(link.detail) });
  }
  for (const person of session?.people ?? []) {
    if (person.state !== "here" || person.link === null) continue;
    links.push({
      id: `person:${person.link}`,
      verb: "Person",
      title: plain(person.name),
      icon: "person",
      drive: { domain: person.session.domain },
      target: { to: "node", link: person.link },
    });
  }
  return [...new Map(links.map((link) => [link.id, link])).values()];
}

type Inside = Pick<CompanionInsideStore, "vm" | "opening" | "refusal">;

/** The conversation's name, as plain text; without a row only that it is one. */
function nameOf({ vm, opening }: Inside, row: ThreadRowVm | null): string {
  if (row !== null) return plain(titleOf(row));
  const fresh = vm.threadId === null || opening?.prompt !== undefined;
  return fresh && opening?.threadId === undefined && opening?.prompt !== undefined
    ? "New conversation"
    : "Conversation";
}

/** The place now; `null` while nothing of the conversation is inside keeper's window. */
export function conversationVm(
  inside: Inside & { access: boolean },
  row: ThreadRowVm | null,
  links: readonly PlaceLink[],
): PlaceVm | null {
  const { vm, opening, refusal, access } = inside;
  const lives = vm.place === "inside" && vm.state !== "none";
  // In its own window it is not on the map, whatever was refused here before.
  const away = vm.place === "window" && vm.state !== "none" && opening === null;
  if (!access || away || (!lives && opening === null && refusal === null)) return null;
  return {
    id: CONVERSATION_PLACE_ID,
    title: nameOf(inside, row),
    icon: "agent",
    cloth: "jade",
    folders: [],
    reading: { tone: "quiet", text: "Open", icon: "agent" },
    face: { draw: drawFace, acts: [], rows: [], empty: "", links: [...links] },
    ties: [],
  };
}

/** The river's own box, which its layout is made of. */
const RIVER = ".journey-plane";

/** Says how large the map is, for as long as it is drawn: whether its stone has room for a conversation. */
function useRiverMeasured(): void {
  useEffect(() => {
    let river: Element | null = null;
    let around: Node | null = null;
    const measure = () => {
      const { clientWidth: width = 0, clientHeight: height = 0 } = river ?? {};
      if (width > 0 && height > 0) riverMeasured({ width, height });
    };
    const size = new ResizeObserver(measure);
    // The map may be drawn after this, whose code is there already when it is opened again. Once it is there
    // what holds it says whether it is made anew: the whole page changes with every word that is written.
    const look = () => {
      const now = document.querySelector(RIVER);
      if (now !== river) {
        size.disconnect();
        river = now;
        if (now !== null) size.observe(now);
        measure();
      }
      const holds = now?.parentNode ?? document.body;
      if (holds === around) return;
      around = holds;
      page.disconnect();
      page.observe(holds, { childList: true, subtree: now === null });
    };
    const page = new MutationObserver(look);
    look();
    return () => {
      page.disconnect();
      size.disconnect();
    };
  }, []);
}

/** The file `row` is saved in, read when it is another one or was saved since. */
function useSaved(row: ThreadRowVm | null, seen: boolean): SavedNodeResolution | null {
  const [found, setFound] = useState<{ of: string; is: SavedNodeResolution } | null>(null);
  const of = row?.saved == null ? null : `${row.id}\0${row.saved}`;
  // biome-ignore lint/correctness/useExhaustiveDependencies: a row that only works on is the same file.
  useEffect(() => {
    if (row === null || of === null || !seen) return;
    let live = true;
    readSavedConversationNodes([row]).then((index) => {
      if (live) setFound({ of, is: resolveSavedNode(row, index) });
    }, logFailure("places.conversation.saved"));
    return () => {
      live = false;
    };
  }, [of, seen]);
  return of !== null && found?.of === of ? found.is : null;
}

export function ConversationPlace() {
  useRiverMeasured();
  const vm = useCompanionInside((s) => s.vm);
  const opening = useCompanionInside((s) => s.opening);
  const refusal = useCompanionInside((s) => s.refusal);
  const on = useCompanion((s) => s.on);
  const reason = useCompanion((s) => s.status?.reason ?? null);
  const active = useCompanion((s) => s.active);
  const other = useCompanion((s) => s.other?.page ?? null);
  // Signed out nothing of it stands on the map. T3 Code that only stopped says so itself, on its stone.
  const access =
    on !== false && reason !== "off" && reason !== "not_connected" && reason !== "revoked";
  const seen = useSeen(CONVERSATION_PLACE_ID);

  const { threadId, environmentId } = vm;
  const row = useMemo(() => {
    if (threadId === null) return null;
    // Another machine's conversation may have the id of one here.
    const its = (one: ThreadRowVm) =>
      one.id === threadId &&
      (environmentId === null ||
        (environmentOfProject(one.project) ?? environmentId) === environmentId);
    return active?.rows.find(its) ?? other?.rows.find(its) ?? null;
  }, [threadId, environmentId, active, other]);

  const saved = useSaved(row, seen);
  const project = row?.project.key ?? null;
  const read = useMemo(
    () => (seen && project !== null ? () => projectLinks([project]) : null),
    [seen, project],
  );
  const { found } = useSessionsRead(read, access);
  const session = project === null ? undefined : found?.of[project];

  const links = useMemo(
    () => (row === null ? [] : neighboursOf(row, saved, session)),
    [row, saved, session],
  );
  const place = useMemo(
    () => conversationVm({ vm, opening, refusal, access }, row, links),
    [vm, opening, refusal, access, row, links],
  );
  useEffect(() => publishPlace(CONVERSATION_PLACE_ID, place), [place]);
  useEffect(() => () => publishPlace(CONVERSATION_PLACE_ID, null), []);
  return null;
}
