/**
 * Contract-faithful test stand-in for `keeper-rooms` (`src-tauri/crates/keeper-rooms`)
 * matching `catalogue/modules/rooms.json` and `keeper-rooms-api` (`vm.rs`, `addressing.rs`,
 * `refusal.rs`, `validate.rs`).
 *
 * Models multiple actors in a domain with independent file-read permissions and
 * room memberships so component tests can verify exactly who sees what (story 6.7;
 * C6-REQ-16, C6-REQ-17, INV-1, INV-2).
 */
import type { CoreClient, CoreInput, CoreOutput, CoreWatch, CoreWatchHandlers } from "@/lib/core";

export const NOT_E2EE_NOTICE =
  "This room is not end-to-end encrypted. Messages are stored in plaintext in this domain's database.";
export const AGENT_SILENCE_NOTICE =
  "Agents in this room do not reply automatically yet. Addressing an agent records it for when the room bridge is enabled.";

export type RoomActor = CoreOutput<"rooms.list">["actors"][number];
export type RoomSummary = CoreOutput<"rooms.list">["rooms"][number];
export type RoomView = CoreOutput<"rooms.read">;
export type RoomMember = RoomView["members"][number];
export type RoomMessage = RoomView["messages"][number];
export type RoomFileLink = NonNullable<RoomView["fileLink"]>;
export type RoomFollowEvent = {
  kind: string;
  domain: string;
  roomId: string | null;
  removed: boolean;
  linkState: string;
  outbox: number;
  rowsRev: number;
  presenceRev: number;
};

export interface StandinFileEntry {
  entryId: string;
  name: string;
  path: string;
  link: string;
  /** Actor ids whose replica holds this file entry (i.e. who may read the file). */
  readableBy: Set<string>;
}

export interface StandinRoom {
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
}

interface WatcherEntry {
  actorId: string;
  domain: string;
  roomId: string | null;
  handlers: CoreWatchHandlers<RoomFollowEvent>;
}

const ULID_RE = /^[0-9A-HJKMNP-TV-Z]{26}$/;

function coreErr(code: string, reason: string, message: string) {
  return { code, reason, message, retryable: false };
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

export interface RoomsStandinOptions {
  server?: string;
  domain: string;
  actors: RoomActor[];
  files?: StandinFileEntry[];
  rooms?: StandinRoom[];
  /** When true, every `rooms.*` operation rejects with `NOT_FOUND` (`unknown_operation`), as an older server/build does. */
  olderServer?: boolean;
}

/**
 * Shared domain backend for tests: instantiate once, then obtain per-actor
 * `CoreClient` views via `clientFor(actorId)` so Ana, Ben, Clara and David
 * interact with the exact same rooms while each sees only what their own
 * membership and file permissions allow.
 */
export class RoomsStandin {
  readonly server: string;
  readonly domain: string;
  readonly actors: RoomActor[];
  readonly files: Map<string, StandinFileEntry>;
  readonly rooms: StandinRoom[];
  olderServer: boolean;

  readonly calls: Array<{ actorId: string; operation: string; input: unknown }> = [];
  private watchers = new Set<WatcherEntry>();
  private rowsRev = 1;
  private presenceRev = 1;
  private nextRoomSeq = 100;
  private nextMsgSeq = 100;

  constructor(opts: RoomsStandinOptions) {
    this.server = opts.server ?? "https://hq.example";
    this.domain = opts.domain;
    this.actors = opts.actors.map((a) => ({ ...a }));
    this.files = new Map(
      (opts.files ?? []).map((f) => [f.entryId, { ...f, readableBy: new Set(f.readableBy) }]),
    );
    this.rooms = (opts.rooms ?? []).map((r) => ({
      ...r,
      members: r.members.map((m) => ({ ...m })),
      messages: r.messages.map((m) => ({ ...m, toActors: [...m.toActors] })),
    }));
    this.olderServer = opts.olderServer ?? false;
  }

  actorName(actorId: string): string {
    return this.actors.find((a) => a.actorId === actorId)?.displayName ?? actorId;
  }

  actorKind(actorId: string): "person" | "agent" {
    return this.actors.find((a) => a.actorId === actorId)?.kind ?? "person";
  }

  /** Mirrors `keeper-rooms::Rooms::resolve_file_link`: returns only what the actor's replica holds. */
  resolveFileLinkFor(actorId: string, entryId: string): RoomFileLink {
    const entry = this.files.get(entryId);
    if (!entry?.readableBy.has(actorId)) {
      return {
        entryId,
        name: null,
        path: null,
        link: null,
      };
    }
    return {
      entryId: entry.entryId,
      name: entry.name,
      path: entry.path,
      link: entry.link,
    };
  }

  /** Revoke an actor's read permission on a file (simulates server scope revocation). */
  revokeFileAccess(actorId: string, entryId: string): void {
    this.files.get(entryId)?.readableBy.delete(actorId);
  }

  /** Remove an actor from a room and push `removed: true` to their live `rooms.follow` watchers. */
  removeMemberFromServer(roomId: string, actorId: string): void {
    const room = this.rooms.find((r) => r.id === roomId);
    if (!room) return;
    room.members = room.members.filter((m) => m.actorId !== actorId);
    this.rowsRev += 1;
    for (const w of [...this.watchers]) {
      if (w.domain !== room.domain) continue;
      if (w.actorId === actorId && w.roomId === roomId) {
        w.handlers.onEvent({
          kind: "removed",
          domain: room.domain,
          roomId,
          removed: true,
          linkState: "connected",
          outbox: 0,
          rowsRev: this.rowsRev,
          presenceRev: this.presenceRev,
        });
      } else if (w.roomId === null || w.roomId === roomId) {
        w.handlers.onEvent({
          kind: "changed",
          domain: room.domain,
          roomId: w.roomId,
          removed: false,
          linkState: "connected",
          outbox: 0,
          rowsRev: this.rowsRev,
          presenceRev: this.presenceRev,
        });
      }
    }
  }

  private emitChanged(domain: string, roomId: string) {
    this.rowsRev += 1;
    for (const w of [...this.watchers]) {
      if (w.domain !== domain) continue;
      if (w.roomId === null || w.roomId === roomId) {
        w.handlers.onEvent({
          kind: "changed",
          domain,
          roomId: w.roomId,
          removed: false,
          linkState: "connected",
          outbox: 0,
          rowsRev: this.rowsRev,
          presenceRev: this.presenceRev,
        });
      }
    }
  }

  private resolveAddressees(
    room: StandinRoom,
    senderId: string,
    mentions: readonly string[],
    replyToId: string | null,
  ): string[] {
    const others = new Map(
      room.members
        .filter((m) => m.actorId !== senderId)
        .map((m) => [m.actorId, m.role === "agent" ? "agent" : "person"]),
    );
    const validMentions = [...new Set(mentions.filter((id) => others.has(id)))].sort();
    if (validMentions.length > 0) return validMentions;
    if (replyToId) {
      const target = room.messages.find((m) => m.id === replyToId);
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

  private readersSummary(room: StandinRoom): string {
    const people = room.members
      .filter((m) => m.role !== "agent")
      .map((m) => this.actorName(m.actorId));
    const agents = room.members
      .filter((m) => m.role === "agent")
      .map((m) => this.actorName(m.actorId));
    const parts = [
      ...(people.length > 0 ? [people.join(", ")] : []),
      ...(agents.length > 0 ? [`agents: ${agents.join(", ")}`] : []),
    ];
    return `Readable by ${parts.join("; ")} in ${room.domain}.`;
  }

  private checkTarget(target: { server?: string; domain?: string } | undefined) {
    if (!target || target.server !== this.server || target.domain !== this.domain) {
      throw coreErr("NOT_FOUND", "not_held", "This device holds no such domain.");
    }
  }

  async callAs(actorId: string, operation: string, rawInput: unknown): Promise<unknown> {
    this.calls.push({ actorId, operation, input: rawInput });
    if (this.olderServer && operation.startsWith("rooms.")) {
      throw coreErr("NOT_FOUND", "unknown_operation", `Unknown operation: ${operation}`);
    }
    const input = (rawInput ?? {}) as Record<string, unknown>;

    if (operation === "accounts.domains") {
      const target = input.target as { server?: string; domain?: string } | null | undefined;
      if (target) this.checkTarget(target);
      return {
        domains: [
          {
            name: this.domain,
            displayName: this.domain,
            kind: "group",
            members: this.actors
              .filter((a) => a.kind === "person")
              .map((a) => ({
                actorId: a.actorId,
                name: a.displayName,
                me: a.actorId === actorId,
              })),
          },
        ],
        left: [],
        state: "current",
      };
    }

    if (!operation.startsWith("rooms.")) {
      throw coreErr("NOT_FOUND", "unknown_operation", `Unknown operation: ${operation}`);
    }

    const target = input.target as { server: string; domain: string } | undefined;
    this.checkTarget(target);

    switch (operation) {
      case "rooms.list": {
        const includeArchived = input.include_archived !== false;
        const entryFilter = typeof input.entry_id === "string" ? input.entry_id : null;
        const summaries: RoomSummary[] = this.rooms
          .filter((r) => {
            if (r.domain !== this.domain) return false;
            if (!r.members.some((m) => m.actorId === actorId)) return false;
            if (!includeArchived && r.archived) return false;
            if (entryFilter !== null && r.entryId !== entryFilter) return false;
            return true;
          })
          .map((r) => {
            const me = r.members.find((m) => m.actorId === actorId);
            const myRole = me?.role ?? "person";
            const readUntil = me?.readUntil ?? null;
            const addedAtMs = me?.addedAtMs ?? r.createdAtMs;
            return {
              id: r.id,
              domain: r.domain,
              title: r.title,
              entryId: r.entryId,
              fileLink: r.entryId ? this.resolveFileLinkFor(actorId, r.entryId) : null,
              archived: r.archived,
              createdByActor: r.createdByActor,
              createdAtMs: r.createdAtMs,
              lastActivityMs: r.lastActivityMs,
              myRole,
              readUntil,
              unread:
                readUntil != null ? r.lastActivityMs > readUntil : r.lastActivityMs > addedAtMs,
              memberCount: r.members.length,
              agentCount: r.members.filter((m) => m.role === "agent").length,
              presentCount: r.members.filter((m) => m.present).length,
              waiting: false,
            };
          })
          .sort((a, b) => b.lastActivityMs - a.lastActivityMs || b.id.localeCompare(a.id));

        const sortedActors = [...this.actors].sort(
          (a, b) =>
            a.displayName.toLowerCase().localeCompare(b.displayName.toLowerCase()) ||
            a.actorId.localeCompare(b.actorId),
        );

        return {
          domain: this.domain,
          selfActorId: actorId,
          linkState: "connected",
          rooms: summaries,
          actors: sortedActors,
          refusals: [],
        } satisfies CoreOutput<"rooms.list">;
      }

      case "rooms.read": {
        const roomId = String(input.room_id ?? "");
        const room = this.rooms.find((r) => r.domain === this.domain && r.id === roomId);
        const me = room?.members.find((m) => m.actorId === actorId);
        if (!room || !me) {
          throw coreErr("NOT_FOUND", "not_found", "No such room in this domain.");
        }
        const canManage = me.role === "owner";
        const members: RoomMember[] = room.members.map((m) => ({
          actorId: m.actorId,
          displayName: this.actorName(m.actorId),
          role: m.role,
          addedByActor: m.addedByActor,
          addedAtMs: m.addedAtMs,
          readUntil: m.readUntil,
          me: m.actorId === actorId,
          joining: false,
          present: m.present,
          canRemove: canManage && m.actorId !== actorId && m.role !== "owner",
        }));
        const memberIds = new Set(room.members.map((m) => m.actorId));
        const defaultTo = this.resolveAddressees(room, actorId, [], null);
        const defaultRecipients = defaultTo.map((id) => ({
          actorId: id,
          displayName: this.actorName(id),
          kind: this.actorKind(id),
        }));
        const messages: RoomMessage[] = room.messages.map((m) => ({
          id: m.id,
          roomId: m.roomId,
          pageKey: m.pageKey,
          authorActor: m.authorActor,
          authorName: this.actorName(m.authorActor),
          authorKind: this.actorKind(m.authorActor),
          mine: m.authorActor === actorId,
          toActors: m.toActors,
          toNames: m.toActors.map((id) => this.actorName(id)),
          replyToId: m.replyToId,
          body: m.body,
          metadata: m.metadata,
          createdAtMs: m.createdAtMs,
          delivery: "confirmed",
        }));
        const oldest = messages[0];
        const hasAgent = room.members.some((m) => m.role === "agent");
        return {
          id: room.id,
          domain: room.domain,
          title: room.title,
          entryId: room.entryId,
          fileLink: room.entryId ? this.resolveFileLinkFor(actorId, room.entryId) : null,
          archived: room.archived,
          createdByActor: room.createdByActor,
          createdAtMs: room.createdAtMs,
          lastActivityMs: room.lastActivityMs,
          myRole: me.role,
          canManage,
          canLeave: !canManage,
          canPost: !room.archived,
          members,
          inviteable:
            canManage && !room.archived ? this.actors.filter((a) => !memberIds.has(a.actorId)) : [],
          presenceLive: true,
          messages,
          defaultToActors: defaultTo,
          defaultRecipients,
          defaultAddressingSummary: summaryFor(
            defaultRecipients.map((r) => r.displayName),
            room.members.length > 1,
          ),
          hasMore: false,
          oldestMs: oldest?.createdAtMs ?? null,
          oldestId: oldest?.id ?? null,
          oldestPageKey: oldest?.pageKey ?? null,
          pendingRoomWrite: false,
          refusals: [],
          encryptionNotice: NOT_E2EE_NOTICE,
          readersSummary: this.readersSummary(room),
          agentSilenceNotice: hasAgent ? AGENT_SILENCE_NOTICE : null,
        } satisfies RoomView;
      }

      case "rooms.preview_addressees": {
        const roomId = String(input.room_id ?? "");
        const room = this.rooms.find((r) => r.domain === this.domain && r.id === roomId);
        if (!room?.members.some((m) => m.actorId === actorId)) {
          throw coreErr("NOT_FOUND", "not_found", "No such room in this domain.");
        }
        const mentions = Array.isArray(input.mentions) ? (input.mentions as string[]) : [];
        const replyToId = typeof input.reply_to_id === "string" ? input.reply_to_id : null;
        const toActors = this.resolveAddressees(room, actorId, mentions, replyToId);
        const recipients = toActors.map((id) => ({
          actorId: id,
          displayName: this.actorName(id),
          kind: this.actorKind(id),
        }));
        return {
          toActors,
          recipients,
          summary: summaryFor(
            recipients.map((r) => r.displayName),
            room.members.length > 1,
          ),
        } satisfies CoreOutput<"rooms.preview_addressees">;
      }

      case "rooms.create": {
        const title = String(input.title ?? "").trim();
        if (title === "") {
          throw coreErr("INVALID_ARGUMENT", "rooms.title_empty", "Enter a title for the room.");
        }
        const entryId = typeof input.entry_id === "string" ? input.entry_id : null;
        if (entryId !== null && !ULID_RE.test(entryId)) {
          throw coreErr("INVALID_ARGUMENT", "rooms.invalid_entry_id", "Invalid file entry id.");
        }
        const invite = Array.isArray(input.invite) ? (input.invite as string[]) : [];
        const opening = typeof input.opening_message === "string" ? input.opening_message : null;
        const now = Date.now();
        const roomId = `dev-${actorId}.${this.nextRoomSeq++}`;
        const uniqueInvites = [...new Set(invite.filter((id) => id !== actorId))];
        const newRoom: StandinRoom = {
          id: roomId,
          domain: this.domain,
          title,
          entryId,
          archived: false,
          createdByActor: actorId,
          createdAtMs: now,
          lastActivityMs: now,
          members: [
            {
              actorId,
              role: "owner",
              addedByActor: actorId,
              addedAtMs: now,
              readUntil: now,
              present: true,
            },
            ...uniqueInvites.map((id) => ({
              actorId: id,
              role: (this.actorKind(id) === "agent" ? "agent" : "person") as "person" | "agent",
              addedByActor: actorId,
              addedAtMs: now,
              readUntil: null,
              present: false,
            })),
          ],
          messages: [],
        };
        let messageId: string | undefined;
        let toActors: string[] = [];
        if (opening && opening.trim() !== "") {
          toActors = this.resolveAddressees(newRoom, actorId, [], null);
          messageId = `01J0000000000000000000${String(this.nextMsgSeq++).padStart(4, "0")}`;
          newRoom.messages.push({
            id: messageId,
            roomId,
            pageKey: `${roomId}/2026-12`,
            authorActor: actorId,
            toActors,
            replyToId: null,
            body: opening,
            metadata: null,
            createdAtMs: now,
          });
        }
        this.rooms.push(newRoom);
        this.emitChanged(this.domain, roomId);
        return {
          roomId,
          commitId: `commit-${roomId}`,
          ...(messageId ? { messageId } : {}),
          toActors,
          delivery: "confirmed",
        } satisfies CoreOutput<"rooms.create">;
      }

      case "rooms.send": {
        const roomId = String(input.room_id ?? "");
        const room = this.rooms.find((r) => r.domain === this.domain && r.id === roomId);
        if (!room?.members.some((m) => m.actorId === actorId)) {
          throw coreErr("NOT_FOUND", "not_found", "No such room in this domain.");
        }
        const body = String(input.body ?? "");
        const mentions = Array.isArray(input.mentions) ? (input.mentions as string[]) : [];
        const replyToId = typeof input.reply_to_id === "string" ? input.reply_to_id : null;
        const toActors = this.resolveAddressees(room, actorId, mentions, replyToId);
        if (Array.isArray(input.expected_to_actors)) {
          const expected = [...new Set(input.expected_to_actors.map(String))].sort();
          if (
            expected.length !== toActors.length ||
            expected.some((actor, idx) => actor !== toActors[idx])
          ) {
            throw coreErr(
              "REFUSED",
              "rooms.addressees_changed",
              "Who this message will address changed while you were writing. Review the updated recipients and send again — your text was kept.",
            );
          }
        }
        const now = Math.max(Date.now(), room.lastActivityMs + 1);
        const messageId = `01J0000000000000000000${String(this.nextMsgSeq++).padStart(4, "0")}`;
        room.messages.push({
          id: messageId,
          roomId,
          pageKey: `${roomId}/2026-12`,
          authorActor: actorId,
          toActors,
          replyToId,
          body,
          metadata: input.metadata ?? null,
          createdAtMs: now,
        });
        room.lastActivityMs = now;
        this.emitChanged(this.domain, roomId);
        return {
          roomId,
          messageId,
          commitId: `commit-${messageId}`,
          toActors,
          delivery: "confirmed",
        } satisfies CoreOutput<"rooms.send">;
      }

      case "rooms.leave": {
        const roomId = String(input.room_id ?? "");
        const room = this.rooms.find((r) => r.domain === this.domain && r.id === roomId);
        const me = room?.members.find((m) => m.actorId === actorId);
        if (!room || !me) {
          throw coreErr("NOT_FOUND", "not_found", "No such room in this domain.");
        }
        if (me.role === "owner") {
          throw coreErr("REFUSED", "rooms.owner_cannot_leave", "The owner cannot leave the room.");
        }
        room.members = room.members.filter((m) => m.actorId !== actorId);
        this.emitChanged(this.domain, roomId);
        return { roomId, delivery: "confirmed" } satisfies CoreOutput<"rooms.leave">;
      }

      case "rooms.remove_member": {
        const roomId = String(input.room_id ?? "");
        const removeId = String(input.actor_id ?? "");
        const room = this.rooms.find((r) => r.domain === this.domain && r.id === roomId);
        const me = room?.members.find((m) => m.actorId === actorId);
        if (!room || !me) {
          throw coreErr("NOT_FOUND", "not_found", "No such room in this domain.");
        }
        if (me.role !== "owner") {
          throw coreErr("REFUSED", "rooms.not_owner", "Only the room owner may remove members.");
        }
        this.removeMemberFromServer(roomId, removeId);
        return { roomId, delivery: "confirmed" } satisfies CoreOutput<"rooms.remove_member">;
      }

      case "rooms.mark_read": {
        const roomId = String(input.room_id ?? "");
        const room = this.rooms.find((r) => r.domain === this.domain && r.id === roomId);
        const me = room?.members.find((m) => m.actorId === actorId);
        if (!room || !me) {
          throw coreErr("NOT_FOUND", "not_found", "No such room in this domain.");
        }
        if (typeof input.read_until_ms === "number") {
          me.readUntil = Math.max(me.readUntil ?? 0, input.read_until_ms);
        }
        return { roomId, delivery: "confirmed" } satisfies CoreOutput<"rooms.mark_read">;
      }

      case "rooms.set_presence": {
        const roomId = String(input.room_id ?? "");
        const room = this.rooms.find((r) => r.domain === this.domain && r.id === roomId);
        const me = room?.members.find((m) => m.actorId === actorId);
        if (!room || !me) {
          throw coreErr("NOT_FOUND", "not_found", "No such room in this domain.");
        }
        me.present = Boolean(input.present);
        this.presenceRev += 1;
        return { roomId, delivery: "confirmed" } satisfies CoreOutput<"rooms.set_presence">;
      }

      case "rooms.rename": {
        const roomId = String(input.room_id ?? "");
        const room = this.rooms.find((r) => r.domain === this.domain && r.id === roomId);
        if (!room) throw coreErr("NOT_FOUND", "not_found", "No such room in this domain.");
        room.title = String(input.title ?? "").trim();
        this.emitChanged(this.domain, roomId);
        return { roomId, delivery: "confirmed" } satisfies CoreOutput<"rooms.rename">;
      }

      case "rooms.archive": {
        const roomId = String(input.room_id ?? "");
        const room = this.rooms.find((r) => r.domain === this.domain && r.id === roomId);
        if (!room) throw coreErr("NOT_FOUND", "not_found", "No such room in this domain.");
        room.archived = Boolean(input.archived);
        this.emitChanged(this.domain, roomId);
        return { roomId, delivery: "confirmed" } satisfies CoreOutput<"rooms.archive">;
      }

      case "rooms.invite": {
        const roomId = String(input.room_id ?? "");
        const room = this.rooms.find((r) => r.domain === this.domain && r.id === roomId);
        if (!room) throw coreErr("NOT_FOUND", "not_found", "No such room in this domain.");
        const actors = Array.isArray(input.actors) ? (input.actors as string[]) : [];
        for (const id of actors) {
          if (room.members.some((m) => m.actorId === id)) continue;
          room.members.push({
            actorId: id,
            role: this.actorKind(id) === "agent" ? "agent" : "person",
            addedByActor: actorId,
            addedAtMs: Date.now(),
            readUntil: null,
            present: false,
          });
        }
        this.emitChanged(this.domain, roomId);
        return { roomId, delivery: "confirmed" } satisfies CoreOutput<"rooms.invite">;
      }

      case "rooms.page": {
        const roomId = String(input.room_id ?? "");
        const room = this.rooms.find((r) => r.domain === this.domain && r.id === roomId);
        if (!room?.members.some((m) => m.actorId === actorId)) {
          throw coreErr("NOT_FOUND", "not_found", "No such room in this domain.");
        }
        return {
          roomId,
          messages: [],
          hasMore: false,
          nextBeforeMs: null,
          nextBeforeId: null,
          nextPageKey: null,
        } satisfies CoreOutput<"rooms.page">;
      }

      default:
        throw coreErr("NOT_FOUND", "unknown_operation", `Unknown operation: ${operation}`);
    }
  }

  watchAs(
    actorId: string,
    operation: string,
    rawInput: unknown,
    handlers: CoreWatchHandlers<unknown>,
  ): CoreWatch {
    if (operation !== "rooms.follow" || this.olderServer) {
      return { started: Promise.resolve(), stop() {} };
    }
    const input = rawInput as CoreInput<"rooms.follow">;
    const entry: WatcherEntry = {
      actorId,
      domain: input.target.domain,
      roomId: input.room_id ?? null,
      handlers: handlers as CoreWatchHandlers<RoomFollowEvent>,
    };
    this.watchers.add(entry);
    return {
      started: Promise.resolve(),
      stop: () => {
        this.watchers.delete(entry);
      },
    };
  }

  /**
   * Build a `CoreClient` for `actorId`, delegating `rooms.*` and `accounts.domains`
   * to this stand-in and any other operations (such as `companion.*`) to `fallback`.
   */
  clientFor(
    actorId: string,
    fallback?: (operation: string, input: Record<string, unknown>) => Promise<unknown>,
  ): CoreClient {
    return {
      call: async (operation: string, input: unknown) => {
        if (operation.startsWith("rooms.") || operation === "accounts.domains") {
          return await this.callAs(actorId, operation, input);
        }
        if (fallback) {
          return await fallback(operation, (input ?? {}) as Record<string, unknown>);
        }
        throw coreErr("NOT_FOUND", "unknown_operation", `Unknown operation: ${operation}`);
      },
      watch: (operation: string, input: unknown, handlers: CoreWatchHandlers<unknown>) =>
        this.watchAs(actorId, operation, input, handlers),
      describe: () => Promise.reject(new Error("unused in test")),
    } as unknown as CoreClient;
  }
}
