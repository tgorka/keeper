/**
 * Activity on the river map (epic-journey-places, E06-REQ-18; graph-modules E05 S1): the agents at work,
 * and in one line each what the modules below it say, on the drives' nodes of the module `activity`.
 *
 * It reads nothing of theirs: a line is what the module itself published, so the sum and its part never
 * say two things. A module is listed once it has a place here, by its id alone ({@link PARTS}).
 */
import { useEffect, useMemo } from "react";
import { useStore } from "zustand";
import { useShallow } from "zustand/react/shallow";
import type {
  PlaceReading,
  PlaceRow,
  PlaceSaid,
  PlaceTarget,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { countLabel } from "@/lib/count-label";
import type { AgentSessionRowVm } from "@/lib/ipc/client";
import { nodeLink } from "@/lib/links/keeper-link";
import { ACTIVITY_SIGN } from "./later";
import { leadTo } from "./leads";
import { type NodeAt, stonesOf } from "./module-nodes";
import { publishedStore, publishPlace } from "./published";
import { type Heard, useAgentsRead } from "./signals";
import { heardIn } from "./within";
import { sessionName } from "./work";

const ID = "activity";

/** The modules that lie below `activity`, in the order of a drive's shape. */
export const PARTS: readonly string[] = [
  "sync",
  "devices",
  "tokens",
  "jobs",
  "notifications",
  "logs",
];
/** The two whose reading is Activity's own too: what one of them needs, the sum does not call quiet. */
const SUMMED: readonly string[] = ["jobs", "sync"];

/** A module below, as it says itself, and where that stands. */
type Part = Pick<PlaceVm, "id" | "title" | "icon" | "reading"> & { target: PlaceTarget };

export interface ActivityRead {
  agents: Heard<readonly AgentSessionRowVm[]>;
  parts: readonly PlaceVm[];
  at?: readonly NodeAt[];
}

function reading(
  { agents }: Pick<ActivityRead, "agents">,
  parts: readonly Part[],
  working: number,
): PlaceReading {
  const summed = SUMMED.flatMap((id) => parts.filter((part) => part.id === id));
  const says = (tone: PlaceReading["tone"]) => summed.find((part) => part.reading.tone === tone);
  const { tone, text, icon } = says("warn")?.reading ?? {};
  if (tone !== undefined && text !== undefined) return { tone, text, icon };
  if (working > 0) {
    const many = countLabel(working, { one: "agent", many: "agents" });
    return { tone: "live", text: `${many} working`, icon: "agent" };
  }
  const live = says("live")?.reading;
  if (live !== undefined) return { tone: "live", text: live.text, icon: live.icon };
  if (agents.failed !== null) return { tone: "warn", text: "Not checked", icon: "warning" };
  // While one of them has not answered nobody knows that it is quiet.
  if (agents.value === null || summed.some((part) => NOT_YET.includes(part.reading.text))) {
    return { tone: "quiet", text: "Checking", icon: "pulse" };
  }
  return { tone: "quiet", text: "Quiet", icon: "pulse" };
}

/** What a place says before it knows (`later.tsx`, `jobs.tsx`). */
const NOT_YET: readonly string[] = ["Loading", "Checking"];

const partRow = ({ id, title, icon, reading: { text, tone }, target }: Part): PlaceRow => ({
  id: `part:${id}`,
  title,
  detail: text,
  icon,
  tone,
  part: id,
  target,
});

/** What `place` says of all, on its own stone or where its flag leads. */
const whole = (place: PlaceVm): Part => ({ ...place, target: { to: "place", id: place.id } });

/** What it says of `domains`, on its node in one of them: there the same is said. */
function partIn(place: PlaceVm, domains: readonly string[]): Part[] {
  const said = place.within === undefined ? place : place.within(domains);
  if (said === null) return [];
  const node = place.folders.find((link) =>
    domains.some((domain) => link.startsWith(nodeLink(domain, ""))),
  );
  return [
    {
      ...whole(place),
      reading: said.reading,
      ...(node !== undefined && { target: { to: "node", link: node } }),
    },
  ];
}

const agentRow = (session: AgentSessionRowVm): PlaceRow => ({
  id: `agent:${session.database}:${session.sessionId}`,
  title: session.agentName,
  detail: `Working on ${sessionName(session)}`,
  icon: "agent",
  tone: "live",
  drive: { domain: session.database },
  atMs: session.lastActivityMs,
  target: leadTo({ to: "session", database: session.database, sessionId: session.sessionId }),
});

function said(agents: ActivityRead["agents"], parts: readonly Part[]): PlaceSaid {
  const working = (agents.value ?? [])
    .filter(({ attention }) => attention === "working")
    .sort((a, b) => b.lastActivityMs - a.lastActivityMs);
  return {
    reading: reading({ agents }, parts, working.length),
    face: {
      // What could not be read is said; the rest is listed all the same.
      lead: agents.failed,
      acts: [],
      rows: [...parts.map(partRow), ...working.map(agentRow)],
      empty: "Nothing runs now.",
      links:
        working.length === 0
          ? []
          : [
              {
                id: "messages",
                verb: "Answers in",
                title: "Messages",
                icon: "mail",
                target: { to: "place", id: "messages" },
              },
            ],
    },
  };
}

export function activityVm({ agents, parts, at = [] }: ActivityRead): PlaceVm {
  return {
    ...ACTIVITY_SIGN,
    folders: stonesOf(at, []),
    ...said(agents, parts.map(whole)),
    ties: [],
    within: (domains) =>
      said(
        heardIn(agents, ({ database }) => database, domains),
        parts.flatMap((part) => partIn(part, domains)),
      ),
  };
}

export function ActivityPlace({ at }: Pick<NodeSlotProps, "at">) {
  const agents = useAgentsRead();
  // The same places are the same value: what another feature says moves nothing here.
  const parts = useStore(
    publishedStore,
    useShallow(({ places }) =>
      PARTS.flatMap((id) => places.find((place) => place.id === id) ?? []),
    ),
  );
  const vm = useMemo(() => activityVm({ agents, parts, at }), [agents, parts, at]);
  useEffect(() => publishPlace(ID, vm), [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
