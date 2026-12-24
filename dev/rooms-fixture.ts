/**
 * Mock shell fixture for rooms (epic-rooms story 6.3, CV/AD-10): a room of
 * three people (Ana, Ben, Clara) and one agent (Helper) so the real UI can be
 * inspected in `bun run dev` without Rust. Neutral names only.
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

interface MockRoom {
  id: string;
  domain: string;
  title: string;
  entryId: string | null;
  fileLink: RoomView["fileLink"];
  archived: boolean;
  createdByActor: string;
  createdAtMs: number;
  lastActivityMs: number;
  members: RoomMember[];
  messages: RoomMessage[];
  olderMessages: RoomMessage[];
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

const SELF_ACTOR = "ana";

const ROOMS: MockRoom[] = [
  {
    id: "dev-ana.1",
    domain: RIVER_DOMAIN.domain,
    title: "Alpha planning",
    entryId: "01J0000000000000000000F001",
    fileLink: {
      entryId: "01J0000000000000000000F001",
      name: "plan.md",
      path: "notes/plan.md",
      link: `keeper://d/${RIVER_DOMAIN.domain}/path/notes/plan.md`,
    },
    archived: false,
    createdByActor: "ana",
    createdAtMs: NOW - 48 * HOUR,
    lastActivityMs: NOW - 15 * 60_000,
    members: [
      {
        actorId: "ana",
        displayName: "Ana",
        role: "owner",
        addedByActor: "ana",
        addedAtMs: NOW - 48 * HOUR,
        readUntil: NOW - 30 * 60_000,
        me: true,
        joining: false,
        present: true,
        canRemove: false,
      },
      {
        actorId: "ben",
        displayName: "Ben",
        role: "person",
        addedByActor: "ana",
        addedAtMs: NOW - 47 * HOUR,
        readUntil: NOW - 20 * 60_000,
        me: false,
        joining: false,
        present: true,
        canRemove: true,
      },
      {
        actorId: "clara",
        displayName: "Clara",
        role: "person",
        addedByActor: "ana",
        addedAtMs: NOW - 46 * HOUR,
        readUntil: NOW - 2 * HOUR,
        me: false,
        joining: false,
        present: false,
        canRemove: true,
      },
      {
        actorId: "helper",
        displayName: "Helper",
        role: "agent",
        addedByActor: "ana",
        addedAtMs: NOW - 45 * HOUR,
        readUntil: null,
        me: false,
        joining: false,
        present: false,
        canRemove: true,
      },
    ],
    olderMessages: [
      {
        id: "01J00000000000000000000000",
        roomId: "dev-ana.1",
        pageKey: "dev-ana.1/2026-11",
        authorActor: "clara",
        authorName: "Clara",
        authorKind: "person",
        mine: false,
        toActors: ["ana", "ben"],
        toNames: ["Ana", "Ben"],
        replyToId: null,
        body: "Earlier notes from last month's page.",
        metadata: null,
        createdAtMs: NOW - 47 * HOUR,
        delivery: "confirmed",
      },
    ],
    messages: [
      {
        id: "01J00000000000000000000001",
        roomId: "dev-ana.1",
        pageKey: "dev-ana.1/2026-12",
        authorActor: "ana",
        authorName: "Ana",
        authorKind: "person",
        mine: true,
        toActors: ["ben", "clara"],
        toNames: ["Ben", "Clara"],
        replyToId: null,
        body: "Let's review the outline in [plan.md](https://example.test/plan) before Thursday.",
        metadata: null,
        createdAtMs: NOW - 2 * HOUR,
        delivery: "confirmed",
      },
      {
        id: "01J00000000000000000000002",
        roomId: "dev-ana.1",
        pageKey: "dev-ana.1/2026-12",
        authorActor: "ben",
        authorName: "Ben",
        authorKind: "person",
        mine: false,
        toActors: ["ana"],
        toNames: ["Ana"],
        replyToId: "01J00000000000000000000001",
        body: "Looks solid. I added two open questions under section 2.",
        metadata: null,
        createdAtMs: NOW - 45 * 60_000,
        delivery: "confirmed",
      },
      {
        id: "01J00000000000000000000003",
        roomId: "dev-ana.1",
        pageKey: "dev-ana.1/2026-12",
        authorActor: "clara",
        authorName: "Clara",
        authorKind: "person",
        mine: false,
        toActors: ["helper"],
        toNames: ["Helper"],
        replyToId: null,
        body: "@Helper please keep track of the open questions once the bridge is online.",
        metadata: null,
        createdAtMs: NOW - 15 * 60_000,
        delivery: "confirmed",
      },
    ],
  },
];

let nextRoomSeq = 2;
let nextMsgSeq = 10;

function nameOf(domain: string, actorId: string): string {
  return DIRECTORY[domain]?.find((a) => a.actorId === actorId)?.displayName ?? actorId;
}

function resolveFixtureAddressees(
  room: MockRoom,
  mentions: readonly string[],
  replyToId: string | null,
): string[] {
  const others = new Map(
    room.members
      .filter((m) => m.actorId !== SELF_ACTOR)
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
  const people = room.members.filter((m) => m.role !== "agent").map((m) => m.displayName);
  const agents = room.members.filter((m) => m.role === "agent").map((m) => m.displayName);
  const parts = [
    ...(people.length > 0 ? [people.join(", ")] : []),
    ...(agents.length > 0 ? [`agents: ${agents.join(", ")}`] : []),
  ];
  return `Readable by ${parts.join("; ")} in ${room.domain}.`;
}

function findRoom(target: RoomTarget, roomId: string): MockRoom {
  const found = ROOMS.find((r) => r.domain === target.domain && r.id === roomId);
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
          (includeArchived || !r.archived) &&
          (entryFilter === null || r.entryId === entryFilter),
      ).map((r) => {
        const me = r.members.find((m) => m.actorId === SELF_ACTOR);
        return {
          id: r.id,
          domain: r.domain,
          title: r.title,
          entryId: r.entryId,
          fileLink: r.fileLink,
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
      });
      return Promise.resolve({
        domain: target.domain,
        selfActorId: SELF_ACTOR,
        linkState: "connected",
        rooms,
        actors: DIRECTORY[target.domain] ?? [],
        refusals: [],
      } satisfies CoreOutput<"rooms.list">);
    }

    case "rooms.read": {
      const room = findRoom(target, String(input.room_id));
      const me = room.members.find((m) => m.actorId === SELF_ACTOR);
      const canManage = me?.role === "owner";
      const memberIds = new Set(room.members.map((m) => m.actorId));
      const defaultTo = resolveFixtureAddressees(room, [], null);
      const defaultRecipients = defaultTo.map((id) => {
        const m = room.members.find((x) => x.actorId === id);
        return {
          actorId: id,
          displayName: nameOf(room.domain, id),
          kind: (m?.role === "agent" ? "agent" : "person") as "person" | "agent",
        };
      });
      const oldest = room.messages[0];
      const view: RoomView = {
        id: room.id,
        domain: room.domain,
        title: room.title,
        entryId: room.entryId,
        fileLink: room.fileLink,
        archived: room.archived,
        createdByActor: room.createdByActor,
        createdAtMs: room.createdAtMs,
        lastActivityMs: room.lastActivityMs,
        myRole: me?.role ?? "person",
        canManage,
        canLeave: !canManage,
        canPost: !room.archived,
        members: room.members,
        inviteable: canManage
          ? (DIRECTORY[room.domain] ?? []).filter((a) => !memberIds.has(a.actorId))
          : [],
        presenceLive: true,
        messages: room.messages,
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
      const older = room.olderMessages;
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
      const recipients = toActors.map((id) => {
        const m = room.members.find((x) => x.actorId === id);
        return {
          actorId: id,
          displayName: nameOf(room.domain, id),
          kind: (m?.role === "agent" ? "agent" : "person") as "person" | "agent",
        };
      });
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
      const roomId = `dev-ana.${nextRoomSeq++}`;
      const now = Date.now();
      const members: RoomMember[] = [
        {
          actorId: SELF_ACTOR,
          displayName: nameOf(target.domain, SELF_ACTOR),
          role: "owner",
          addedByActor: SELF_ACTOR,
          addedAtMs: now,
          readUntil: now,
          me: true,
          joining: false,
          present: true,
          canRemove: false,
        },
        ...invite.map((actorId) => {
          const actor = DIRECTORY[target.domain]?.find((a) => a.actorId === actorId);
          return {
            actorId,
            displayName: actor?.displayName ?? actorId,
            role: (actor?.kind === "agent" ? "agent" : "person") as "person" | "agent",
            addedByActor: SELF_ACTOR,
            addedAtMs: now,
            readUntil: null,
            me: false,
            joining: false,
            present: false,
            canRemove: true,
          };
        }),
      ];
      const room: MockRoom = {
        id: roomId,
        domain: target.domain,
        title,
        entryId: typeof input.entry_id === "string" ? input.entry_id : null,
        fileLink: null,
        archived: false,
        createdByActor: SELF_ACTOR,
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
          authorActor: SELF_ACTOR,
          authorName: nameOf(target.domain, SELF_ACTOR),
          authorKind: "person",
          mine: true,
          toActors,
          toNames: toActors.map((id) => nameOf(target.domain, id)),
          replyToId: null,
          body: opening,
          metadata: null,
          createdAtMs: now,
          delivery: "confirmed",
        });
      }
      ROOMS.unshift(room);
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
        authorActor: SELF_ACTOR,
        authorName: nameOf(room.domain, SELF_ACTOR),
        authorKind: "person",
        mine: true,
        toActors,
        toNames: toActors.map((a) => nameOf(room.domain, a)),
        replyToId,
        body,
        metadata: null,
        createdAtMs: now,
        delivery: "confirmed",
      });
      room.lastActivityMs = now;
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
      return Promise.resolve({ roomId: room.id, delivery: "confirmed" });
    }

    case "rooms.archive": {
      const room = findRoom(target, String(input.room_id));
      room.archived = Boolean(input.archived);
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
          displayName: actor.displayName,
          role: actor.kind === "agent" ? "agent" : "person",
          addedByActor: SELF_ACTOR,
          addedAtMs: Date.now(),
          readUntil: null,
          me: false,
          joining: false,
          present: false,
          canRemove: true,
        });
      }
      return Promise.resolve({ roomId: room.id, delivery: "confirmed" });
    }

    case "rooms.remove_member": {
      const room = findRoom(target, String(input.room_id));
      const actorId = String(input.actor_id);
      room.members = room.members.filter((m) => m.actorId !== actorId);
      return Promise.resolve({ roomId: room.id, delivery: "confirmed" });
    }

    case "rooms.leave": {
      const idx = ROOMS.findIndex(
        (r) => r.domain === target.domain && r.id === String(input.room_id),
      );
      if (idx >= 0) ROOMS.splice(idx, 1);
      return Promise.resolve({ roomId: String(input.room_id), delivery: "confirmed" });
    }

    case "rooms.mark_read": {
      const room = findRoom(target, String(input.room_id));
      const me = room.members.find((m) => m.actorId === SELF_ACTOR);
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
