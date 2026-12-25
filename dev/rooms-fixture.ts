/**
 * Mock shell fixture for rooms (epic-rooms stories 6.3 & 6.7, CV/AD-10):
 * - Rooms attached to the openable Harbor guide (`e-f-harbor-guide`) and to
 *   `Alpha planning` so both standalone rooms and rooms beside a file can be
 *   inspected in `bun run dev` without Rust.
 * - Supports `?roomActor=ana|ben|clara|david` (default: `ana`) so two people
 *   can be inspected side by side:
 *   - `ana` / `ben`: may read `harbor-guide.html` and are members of its rooms;
 *   - `clara`: may read `harbor-guide.html` and is NOT in any room of it;
 *   - `david`: is a member of "Harbor guide review" but may NOT read the file
 *     (`fileLink` carries no name/path/link beyond what the server gives).
 *
 * Mirrors the `rooms.*` contract shapes from `src/lib/core/gen/operations.ts`.
 * Where the fixture disagrees with `keeper-rooms`, `keeper-rooms` is right.
 */
import type { CoreInput, CoreOutput } from "@/lib/core";
import { RIVER_DOMAIN, TEAM_DOMAIN } from "./river-fixture";

type RoomView = CoreOutput<"rooms.read">;
type RoomActor = CoreOutput<"rooms.list">["actors"][number];
type RoomMember = RoomView["members"][number];
type RoomMessage = RoomView["messages"][number];
type RoomTarget = CoreInput<"rooms.read">["target"];

const NOT_E2EE =
  "This room is not end-to-end encrypted. Messages are stored in plaintext in this domain's database.";
const AGENT_SILENCE =
  "Agents in this room do not reply automatically yet. Addressing an agent records it for when the room bridge is enabled.";

const NOW = Date.now();
const HOUR = 60 * 60_000;

export const HARBOR_GUIDE_ENTRY_ID = "e-f-harbor-guide";

interface MockFileMeta {
  entryId: string;
  name: string;
  path: string;
  link: string;
  readableBy: Set<string>;
}

const FILE_ENTRIES = new Map<string, MockFileMeta>([
  [
    "01J0000000000000000000F001",
    {
      entryId: "01J0000000000000000000F001",
      name: "plan.md",
      path: "notes/plan.md",
      link: `keeper://d/${RIVER_DOMAIN.domain}/path/notes/plan.md`,
      readableBy: new Set(["ana", "ben", "clara"]),
    },
  ],
  [
    HARBOR_GUIDE_ENTRY_ID,
    {
      entryId: HARBOR_GUIDE_ENTRY_ID,
      name: "harbor-guide.html",
      path: "notes/harbor-guide.html",
      link: `keeper://d/${RIVER_DOMAIN.domain}/n/f-harbor-guide`,
      // Ana, Ben, and Clara may read Harbor guide; David may NOT.
      readableBy: new Set(["ana", "ben", "clara"]),
    },
  ],
]);

interface MockRoom {
  id: string;
  domain: string;
  title: string;
  entryId: string | null;
  archived: boolean;
  createdByActor: string;
  createdAtMs: number;
  lastActivityMs: number;
  members: Array<{
    actorId: string;
    role: "owner" | "person" | "agent";
    addedByActor: string;
    addedAtMs: number;
    readUntil: number | null;
    present: boolean;
  }>;
  messages: Array<{
    id: string;
    roomId: string;
    pageKey: string;
    authorActor: string;
    toActors: string[];
    replyToId: string | null;
    body: string;
    metadata: unknown;
    createdAtMs: number;
  }>;
  olderMessages: Array<{
    id: string;
    roomId: string;
    pageKey: string;
    authorActor: string;
    toActors: string[];
    replyToId: string | null;
    body: string;
    metadata: unknown;
    createdAtMs: number;
  }>;
}

const DIRECTORY: Record<string, RoomActor[]> = {
  [RIVER_DOMAIN.domain]: [
    { actorId: "ana", displayName: "Ana", kind: "person" },
    { actorId: "ben", displayName: "Ben", kind: "person" },
    { actorId: "clara", displayName: "Clara", kind: "person" },
    { actorId: "david", displayName: "David", kind: "person" },
    { actorId: "helper", displayName: "Helper", kind: "agent" },
    { actorId: "planner", displayName: "Planner", kind: "agent" },
  ],
  [TEAM_DOMAIN.domain]: [
    { actorId: "ana", displayName: "Ana", kind: "person" },
    { actorId: "ben", displayName: "Ben", kind: "person" },
    { actorId: "helper", displayName: "Helper", kind: "agent" },
  ],
};

function readInitialActor(): string {
  if (typeof window === "undefined") return "ana";
  const raw = new URLSearchParams(window.location.search).get("roomActor")?.trim().toLowerCase();
  if (
    raw &&
    DIRECTORY[RIVER_DOMAIN.domain]?.some((a) => a.actorId === raw && a.kind === "person")
  ) {
    return raw;
  }
  return "ana";
}

const selfActor = readInitialActor();

export function mockRoomsActor(): string {
  return selfActor;
}

export function mockRoomsCanReadFile(entryId: string): boolean {
  const entry = FILE_ENTRIES.get(entryId);
  if (!entry) return true;
  return entry.readableBy.has(selfActor);
}

const ROOMS: MockRoom[] = [
  {
    id: "dev-ana.10",
    domain: RIVER_DOMAIN.domain,
    title: "Harbor guide review",
    entryId: HARBOR_GUIDE_ENTRY_ID,
    archived: false,
    createdByActor: "ana",
    createdAtMs: NOW - 24 * HOUR,
    lastActivityMs: NOW - 10 * 60_000,
    members: [
      {
        actorId: "ana",
        role: "owner",
        addedByActor: "ana",
        addedAtMs: NOW - 24 * HOUR,
        readUntil: NOW - 15 * 60_000,
        present: true,
      },
      {
        actorId: "ben",
        role: "person",
        addedByActor: "ana",
        addedAtMs: NOW - 23 * HOUR,
        readUntil: NOW - 12 * 60_000,
        present: true,
      },
      {
        actorId: "david",
        role: "person",
        addedByActor: "ana",
        addedAtMs: NOW - 22 * HOUR,
        readUntil: NOW - 30 * 60_000,
        present: false,
      },
      {
        actorId: "helper",
        role: "agent",
        addedByActor: "ana",
        addedAtMs: NOW - 21 * HOUR,
        readUntil: null,
        present: false,
      },
    ],
    olderMessages: [],
    messages: [
      {
        id: "01J00000000000000000000101",
        roomId: "dev-ana.10",
        pageKey: "dev-ana.10/2026-12",
        authorActor: "ana",
        toActors: ["ben", "david"],
        replyToId: null,
        body: "Let us double-check berth 4 clearance and the winter mooring schedule before publishing.",
        metadata: null,
        createdAtMs: NOW - 40 * 60_000,
      },
      {
        id: "01J00000000000000000000102",
        roomId: "dev-ana.10",
        pageKey: "dev-ana.10/2026-12",
        authorActor: "ben",
        toActors: ["ana"],
        replyToId: "01J00000000000000000000101",
        body: "Checked section 4 — the eastern walkway note looks accurate.",
        metadata: null,
        createdAtMs: NOW - 10 * 60_000,
      },
    ],
  },
  {
    id: "dev-ana.11",
    domain: RIVER_DOMAIN.domain,
    title: "Winter mooring check",
    entryId: HARBOR_GUIDE_ENTRY_ID,
    archived: false,
    createdByActor: "ana",
    createdAtMs: NOW - 72 * HOUR,
    lastActivityMs: NOW - 90 * 60_000,
    members: [
      {
        actorId: "ana",
        role: "owner",
        addedByActor: "ana",
        addedAtMs: NOW - 72 * HOUR,
        readUntil: NOW - 60 * 60_000,
        present: true,
      },
      {
        actorId: "ben",
        role: "person",
        addedByActor: "ana",
        addedAtMs: NOW - 71 * HOUR,
        readUntil: NOW - 60 * 60_000,
        present: false,
      },
    ],
    olderMessages: [],
    messages: [
      {
        id: "01J00000000000000000000111",
        roomId: "dev-ana.11",
        pageKey: "dev-ana.11/2026-12",
        authorActor: "ben",
        toActors: ["ana"],
        replyToId: null,
        body: "Storm lines for berths 1 to 6 are stowed in the north shed.",
        metadata: null,
        createdAtMs: NOW - 90 * 60_000,
      },
    ],
  },
  {
    id: "dev-ana.1",
    domain: RIVER_DOMAIN.domain,
    title: "Alpha planning",
    entryId: "01J0000000000000000000F001",
    archived: false,
    createdByActor: "ana",
    createdAtMs: NOW - 48 * HOUR,
    lastActivityMs: NOW - 15 * 60_000,
    members: [
      {
        actorId: "ana",
        role: "owner",
        addedByActor: "ana",
        addedAtMs: NOW - 48 * HOUR,
        readUntil: NOW - 30 * 60_000,
        present: true,
      },
      {
        actorId: "ben",
        role: "person",
        addedByActor: "ana",
        addedAtMs: NOW - 47 * HOUR,
        readUntil: NOW - 20 * 60_000,
        present: true,
      },
      {
        actorId: "clara",
        role: "person",
        addedByActor: "ana",
        addedAtMs: NOW - 46 * HOUR,
        readUntil: NOW - 2 * HOUR,
        present: false,
      },
      {
        actorId: "helper",
        role: "agent",
        addedByActor: "ana",
        addedAtMs: NOW - 45 * HOUR,
        readUntil: null,
        present: false,
      },
    ],
    olderMessages: [
      {
        id: "01J00000000000000000000000",
        roomId: "dev-ana.1",
        pageKey: "dev-ana.1/2026-11",
        authorActor: "clara",
        toActors: ["ana", "ben"],
        replyToId: null,
        body: "Earlier notes from last month's page.",
        metadata: null,
        createdAtMs: NOW - 47 * HOUR,
      },
    ],
    messages: [
      {
        id: "01J00000000000000000000001",
        roomId: "dev-ana.1",
        pageKey: "dev-ana.1/2026-12",
        authorActor: "ana",
        toActors: ["ben", "clara"],
        replyToId: null,
        body: "Let's review the outline in [plan.md](https://example.test/plan) before Thursday.",
        metadata: null,
        createdAtMs: NOW - 2 * HOUR,
      },
      {
        id: "01J00000000000000000000002",
        roomId: "dev-ana.1",
        pageKey: "dev-ana.1/2026-12",
        authorActor: "ben",
        toActors: ["ana"],
        replyToId: "01J00000000000000000000001",
        body: "Looks solid. I added two open questions under section 2.",
        metadata: null,
        createdAtMs: NOW - 45 * 60_000,
      },
      {
        id: "01J00000000000000000000003",
        roomId: "dev-ana.1",
        pageKey: "dev-ana.1/2026-12",
        authorActor: "clara",
        toActors: ["helper"],
        replyToId: null,
        body: "@Helper please keep track of the open questions once the bridge is online.",
        metadata: null,
        createdAtMs: NOW - 15 * 60_000,
      },
    ],
  },
];

let nextRoomSeq = 20;
let nextMsgSeq = 200;
let rowsRev = 1;

interface RoomWatcher {
  domain: string;
  roomId: string | null;
  emit: (event: Record<string, unknown>) => void;
}
const roomWatchers = new Set<RoomWatcher>();

function notifyWatchers(domain: string, roomId: string, removed = false) {
  rowsRev += 1;
  for (const w of [...roomWatchers]) {
    if (w.domain !== domain) continue;
    if (removed && w.roomId === roomId) {
      w.emit({
        kind: "removed",
        domain,
        roomId,
        removed: true,
        linkState: "connected",
        outbox: 0,
        rowsRev,
        presenceRev: 1,
      });
    } else if (w.roomId === null || w.roomId === roomId) {
      w.emit({
        kind: "changed",
        domain,
        roomId: w.roomId,
        removed: false,
        linkState: "connected",
        outbox: 0,
        rowsRev,
        presenceRev: 1,
      });
    }
  }
}

export function roomsFollow(
  rawInput: unknown,
  emit: (event: Record<string, unknown>) => void,
): () => void {
  const input = (rawInput ?? {}) as { target?: RoomTarget; room_id?: string | null };
  const watcher: RoomWatcher = {
    domain: input.target?.domain ?? RIVER_DOMAIN.domain,
    roomId: typeof input.room_id === "string" ? input.room_id : null,
    emit,
  };
  roomWatchers.add(watcher);
  return () => {
    roomWatchers.delete(watcher);
  };
}

export function mockRevokeFileAccessForSelf(entryId = HARBOR_GUIDE_ENTRY_ID): void {
  FILE_ENTRIES.get(entryId)?.readableBy.delete(selfActor);
}

export function mockRemoveSelfFromRoom(roomId: string): void {
  const room = ROOMS.find((r) => r.id === roomId);
  if (!room) return;
  room.members = room.members.filter((m) => m.actorId !== selfActor);
  notifyWatchers(room.domain, room.id, true);
}

function nameOf(domain: string, actorId: string): string {
  return DIRECTORY[domain]?.find((a) => a.actorId === actorId)?.displayName ?? actorId;
}

function kindOf(domain: string, actorId: string): "person" | "agent" {
  return DIRECTORY[domain]?.find((a) => a.actorId === actorId)?.kind ?? "person";
}

function resolveFileLink(entryId: string | null): RoomView["fileLink"] {
  if (!entryId) return null;
  const meta = FILE_ENTRIES.get(entryId);
  if (!meta?.readableBy.has(selfActor)) {
    return {
      entryId,
      name: null,
      path: null,
      link: null,
    };
  }
  return {
    entryId: meta.entryId,
    name: meta.name,
    path: meta.path,
    link: meta.link,
  };
}

function toMemberVms(room: MockRoom, canManage: boolean): RoomMember[] {
  return room.members.map((m) => ({
    actorId: m.actorId,
    displayName: nameOf(room.domain, m.actorId),
    role: m.role,
    addedByActor: m.addedByActor,
    addedAtMs: m.addedAtMs,
    readUntil: m.readUntil,
    me: m.actorId === selfActor,
    joining: false,
    present: m.present,
    canRemove: canManage && m.actorId !== selfActor && m.role !== "owner",
  }));
}

function toMessageVms(room: MockRoom, list: MockRoom["messages"]): RoomMessage[] {
  return list.map((m) => ({
    id: m.id,
    roomId: m.roomId,
    pageKey: m.pageKey,
    authorActor: m.authorActor,
    authorName: nameOf(room.domain, m.authorActor),
    authorKind: kindOf(room.domain, m.authorActor),
    mine: m.authorActor === selfActor,
    toActors: m.toActors,
    toNames: m.toActors.map((id) => nameOf(room.domain, id)),
    replyToId: m.replyToId,
    body: m.body,
    metadata: m.metadata,
    createdAtMs: m.createdAtMs,
    delivery: "confirmed",
  }));
}

function resolveFixtureAddressees(
  room: MockRoom,
  mentions: readonly string[],
  replyToId: string | null,
): string[] {
  const others = new Map(
    room.members
      .filter((m) => m.actorId !== selfActor)
      .map((m) => [m.actorId, m.role === "agent" ? "agent" : "person"]),
  );
  const validMentions = [...new Set(mentions.filter((id) => others.has(id)))].sort();
  if (validMentions.length > 0) return validMentions;
  if (replyToId) {
    const target = [...room.olderMessages, ...room.messages].find((m) => m.id === replyToId);
    if (target && others.has(target.authorActor)) return [target.authorActor];
  }
  const agents = room.members.filter((m) => m.role === "agent");
  const people = room.members.filter((m) => m.role !== "agent");
  if (people.length === 1 && agents.length === 1 && agents[0]) {
    return [agents[0].actorId];
  }
  return [...others.entries()]
    .filter(([, kind]) => kind === "person")
    .map(([id]) => id)
    .sort();
}

function summaryFor(names: string[], hasOthers: boolean): string {
  if (names.length === 0) {
    return hasOthers
      ? "No one addressed (mention someone or an agent with @)"
      : "Note to self (no other members)";
  }
  if (names.length === 1) return `To ${names[0]}`;
  if (names.length === 2) return `To ${names[0]} and ${names[1]}`;
  return `To ${names.slice(0, -1).join(", ")}, and ${names[names.length - 1]}`;
}

function readersSummary(room: MockRoom): string {
  const people = room.members
    .filter((m) => m.role !== "agent")
    .map((m) => nameOf(room.domain, m.actorId));
  const agents = room.members
    .filter((m) => m.role === "agent")
    .map((m) => nameOf(room.domain, m.actorId));
  const parts = [
    ...(people.length > 0 ? [people.join(", ")] : []),
    ...(agents.length > 0 ? [`agents: ${agents.join(", ")}`] : []),
  ];
  return `Readable by ${parts.join("; ")} in ${room.domain}.`;
}

function findRoom(target: RoomTarget, roomId: string): MockRoom {
  const found = ROOMS.find(
    (r) =>
      r.domain === target.domain &&
      r.id === roomId &&
      r.members.some((m) => m.actorId === selfActor),
  );
  if (!found) {
    throw {
      code: "NOT_FOUND",
      reason: "not_found",
      message: "No such room in this domain.",
      retryable: false,
    };
  }
  return found;
}

export function roomsCall(operation: string, rawInput: unknown): Promise<unknown> | undefined {
  if (!operation.startsWith("rooms.")) return undefined;
  const input = rawInput as Record<string, unknown>;
  const target = input.target as RoomTarget;

  switch (operation) {
    case "rooms.list": {
      const includeArchived = input.include_archived !== false;
      const entryFilter = typeof input.entry_id === "string" ? input.entry_id : null;
      const rooms = ROOMS.filter(
        (r) =>
          r.domain === target.domain &&
          r.members.some((m) => m.actorId === selfActor) &&
          (includeArchived || !r.archived) &&
          (entryFilter === null || r.entryId === entryFilter),
      )
        .map((r) => {
          const me = r.members.find((m) => m.actorId === selfActor);
          return {
            id: r.id,
            domain: r.domain,
            title: r.title,
            entryId: r.entryId,
            fileLink: resolveFileLink(r.entryId),
            archived: r.archived,
            createdByActor: r.createdByActor,
            createdAtMs: r.createdAtMs,
            lastActivityMs: r.lastActivityMs,
            myRole: me?.role ?? "person",
            readUntil: me?.readUntil ?? null,
            unread: me?.readUntil == null || r.lastActivityMs > me.readUntil,
            memberCount: r.members.length,
            agentCount: r.members.filter((m) => m.role === "agent").length,
            presentCount: r.members.filter((m) => m.present).length,
            waiting: false,
          };
        })
        .sort((a, b) => b.lastActivityMs - a.lastActivityMs || b.id.localeCompare(a.id));
      return Promise.resolve({
        domain: target.domain,
        selfActorId: selfActor,
        linkState: "connected",
        rooms,
        actors: DIRECTORY[target.domain] ?? [],
        refusals: [],
      } satisfies CoreOutput<"rooms.list">);
    }

    case "rooms.read": {
      const room = findRoom(target, String(input.room_id));
      const me = room.members.find((m) => m.actorId === selfActor);
      const canManage = me?.role === "owner";
      const memberIds = new Set(room.members.map((m) => m.actorId));
      const defaultTo = resolveFixtureAddressees(room, [], null);
      const defaultRecipients = defaultTo.map((id) => ({
        actorId: id,
        displayName: nameOf(room.domain, id),
        kind: kindOf(room.domain, id),
      }));
      const messages = toMessageVms(room, room.messages);
      const oldest = messages[0];
      const view: RoomView = {
        id: room.id,
        domain: room.domain,
        title: room.title,
        entryId: room.entryId,
        fileLink: resolveFileLink(room.entryId),
        archived: room.archived,
        createdByActor: room.createdByActor,
        createdAtMs: room.createdAtMs,
        lastActivityMs: room.lastActivityMs,
        myRole: me?.role ?? "person",
        canManage,
        canLeave: !canManage,
        canPost: !room.archived,
        members: toMemberVms(room, canManage),
        inviteable: canManage
          ? (DIRECTORY[room.domain] ?? []).filter((a) => !memberIds.has(a.actorId))
          : [],
        presenceLive: true,
        messages,
        defaultToActors: defaultTo,
        defaultRecipients,
        defaultAddressingSummary: summaryFor(
          defaultRecipients.map((r) => r.displayName),
          room.members.length > 1,
        ),
        hasMore: room.olderMessages.length > 0,
        oldestMs: oldest?.createdAtMs ?? null,
        oldestId: oldest?.id ?? null,
        oldestPageKey: oldest?.pageKey ?? null,
        pendingRoomWrite: false,
        refusals: [],
        encryptionNotice: NOT_E2EE,
        readersSummary: readersSummary(room),
        agentSilenceNotice: room.members.some((m) => m.role === "agent") ? AGENT_SILENCE : null,
      };
      return Promise.resolve(view);
    }

    case "rooms.page": {
      const room = findRoom(target, String(input.room_id));
      const older = toMessageVms(room, room.olderMessages);
      return Promise.resolve({
        roomId: room.id,
        messages: older,
        hasMore: false,
        nextBeforeMs: older[0]?.createdAtMs ?? null,
        nextBeforeId: older[0]?.id ?? null,
        nextPageKey: older[0]?.pageKey ?? null,
      } satisfies CoreOutput<"rooms.page">);
    }

    case "rooms.preview_addressees": {
      const room = findRoom(target, String(input.room_id));
      const mentions = Array.isArray(input.mentions) ? (input.mentions as string[]) : [];
      const replyToId = typeof input.reply_to_id === "string" ? input.reply_to_id : null;
      const toActors = resolveFixtureAddressees(room, mentions, replyToId);
      const recipients = toActors.map((id) => ({
        actorId: id,
        displayName: nameOf(room.domain, id),
        kind: kindOf(room.domain, id),
      }));
      return Promise.resolve({
        toActors,
        recipients,
        summary: summaryFor(
          recipients.map((r) => r.displayName),
          room.members.length > 1,
        ),
      } satisfies CoreOutput<"rooms.preview_addressees">);
    }

    case "rooms.create": {
      const title = String(input.title ?? "").trim();
      const invite = Array.isArray(input.invite) ? (input.invite as string[]) : [];
      const opening = typeof input.opening_message === "string" ? input.opening_message : null;
      const roomId = `dev-${selfActor}.${nextRoomSeq++}`;
      const now = Date.now();
      const members: MockRoom["members"] = [
        {
          actorId: selfActor,
          role: "owner",
          addedByActor: selfActor,
          addedAtMs: now,
          readUntil: now,
          present: true,
        },
        ...invite
          .filter((id) => id !== selfActor)
          .map((actorId) => ({
            actorId,
            role: (kindOf(target.domain, actorId) === "agent" ? "agent" : "person") as
              | "person"
              | "agent",
            addedByActor: selfActor,
            addedAtMs: now,
            readUntil: null,
            present: false,
          })),
      ];
      const room: MockRoom = {
        id: roomId,
        domain: target.domain,
        title,
        entryId: typeof input.entry_id === "string" ? input.entry_id : null,
        archived: false,
        createdByActor: selfActor,
        createdAtMs: now,
        lastActivityMs: now,
        members,
        messages: [],
        olderMessages: [],
      };
      let messageId: string | undefined;
      let toActors: string[] = [];
      if (opening && opening.trim() !== "") {
        toActors = resolveFixtureAddressees(room, [], null);
        messageId = `01J00000000000000000000${String(nextMsgSeq++).padStart(3, "0")}`;
        room.messages.push({
          id: messageId,
          roomId,
          pageKey: `${roomId}/2026-12`,
          authorActor: selfActor,
          toActors,
          replyToId: null,
          body: opening,
          metadata: null,
          createdAtMs: now,
        });
      }
      ROOMS.unshift(room);
      notifyWatchers(room.domain, room.id);
      return Promise.resolve({
        roomId,
        commitId: `mock-${roomId}`,
        messageId,
        toActors,
        delivery: "confirmed",
      });
    }

    case "rooms.send": {
      const room = findRoom(target, String(input.room_id));
      const body = String(input.body ?? "");
      const mentions = Array.isArray(input.mentions) ? (input.mentions as string[]) : [];
      const replyToId = typeof input.reply_to_id === "string" ? input.reply_to_id : null;
      const toActors = resolveFixtureAddressees(room, mentions, replyToId);
      if (Array.isArray(input.expected_to_actors)) {
        const expected = [...new Set(input.expected_to_actors.map(String))].sort();
        if (
          expected.length !== toActors.length ||
          expected.some((actor, idx) => actor !== toActors[idx])
        ) {
          throw {
            code: "REFUSED",
            reason: "rooms.addressees_changed",
            message:
              "Who this message will address changed while you were writing. Review the updated recipients and send again — your text was kept.",
            retryable: false,
          };
        }
      }
      const now = Date.now();
      const id = `01J00000000000000000000${String(nextMsgSeq++).padStart(3, "0")}`;
      room.messages.push({
        id,
        roomId: room.id,
        pageKey: `${room.id}/2026-12`,
        authorActor: selfActor,
        toActors,
        replyToId,
        body,
        metadata: null,
        createdAtMs: now,
      });
      room.lastActivityMs = now;
      notifyWatchers(room.domain, room.id);
      return Promise.resolve({
        roomId: room.id,
        messageId: id,
        commitId: `mock-${id}`,
        toActors,
        delivery: "confirmed",
      });
    }

    case "rooms.rename": {
      const room = findRoom(target, String(input.room_id));
      room.title = String(input.title);
      notifyWatchers(room.domain, room.id);
      return Promise.resolve({ roomId: room.id, delivery: "confirmed" });
    }

    case "rooms.archive": {
      const room = findRoom(target, String(input.room_id));
      room.archived = Boolean(input.archived);
      notifyWatchers(room.domain, room.id);
      return Promise.resolve({ roomId: room.id, delivery: "confirmed" });
    }

    case "rooms.invite": {
      const room = findRoom(target, String(input.room_id));
      const actors = Array.isArray(input.actors) ? (input.actors as string[]) : [];
      for (const actorId of actors) {
        if (room.members.some((m) => m.actorId === actorId)) continue;
        const actor = DIRECTORY[room.domain]?.find((a) => a.actorId === actorId);
        if (!actor) continue;
        room.members.push({
          actorId: actor.actorId,
          role: actor.kind === "agent" ? "agent" : "person",
          addedByActor: selfActor,
          addedAtMs: Date.now(),
          readUntil: null,
          present: false,
        });
      }
      notifyWatchers(room.domain, room.id);
      return Promise.resolve({ roomId: room.id, delivery: "confirmed" });
    }

    case "rooms.remove_member": {
      const room = findRoom(target, String(input.room_id));
      const actorId = String(input.actor_id);
      room.members = room.members.filter((m) => m.actorId !== actorId);
      notifyWatchers(room.domain, room.id);
      return Promise.resolve({ roomId: room.id, delivery: "confirmed" });
    }

    case "rooms.leave": {
      const room = findRoom(target, String(input.room_id));
      room.members = room.members.filter((m) => m.actorId !== selfActor);
      notifyWatchers(room.domain, room.id, true);
      return Promise.resolve({ roomId: room.id, delivery: "confirmed" });
    }

    case "rooms.mark_read": {
      const room = findRoom(target, String(input.room_id));
      const me = room.members.find((m) => m.actorId === selfActor);
      if (me && typeof input.read_until_ms === "number") {
        me.readUntil = Math.max(me.readUntil ?? 0, input.read_until_ms);
      }
      return Promise.resolve({ roomId: room.id, delivery: "confirmed" });
    }

    case "rooms.set_presence": {
      return Promise.resolve({ roomId: String(input.room_id), delivery: "confirmed" });
    }

    default:
      return undefined;
  }
}
