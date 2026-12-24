import { readFileSync } from "node:fs";
import {
  decodeResponse,
  decodeRow,
  encodeRequest,
  encodeSparseRow,
  type RowValue,
  registrationDigest,
} from "@syncular/core";
import {
  compileSchema,
  ensureSyncServerReady,
  handleSyncRequest,
  MemorySegmentStore,
  type ServerSchema,
  type SyncServerConfig,
  schemaWindowOf,
  seedMutations,
} from "@syncular/server";
import {
  NodeSqliteDatabase,
  type SqliteDatabase,
  SqliteServerStorage,
  type SqliteStatement,
  type SqliteValue,
} from "@syncular/server/sqlite";
import { afterEach, describe, expect, it } from "vitest";
import limits from "../syncular/limits.json";
import { schema as generatedSchema } from "../syncular/syncular.generated";
import * as generatedQueries from "../syncular/syncular.queries";

const schema = generatedSchema as unknown as ServerSchema;
const compiled = compileSchema(schema);

function sameRealm(value: SqliteValue): SqliteValue {
  return typeof value === "object" && value !== null && ArrayBuffer.isView(value)
    ? new Uint8Array(value as Uint8Array)
    : value;
}

function sameRealmRow<Row>(row: Row): Row {
  if (row === null || typeof row !== "object") return row;
  return Object.fromEntries(
    Object.entries(row as Record<string, SqliteValue>).map(([k, v]) => [k, sameRealm(v)]),
  ) as Row;
}

function inThisRealm(db: SqliteDatabase): SqliteDatabase {
  return {
    exec: (sql) => db.exec(sql),
    run: (sql, bindings) => db.run(sql, bindings),
    query<Row = Record<string, SqliteValue>, Params extends readonly SqliteValue[] = SqliteValue[]>(
      sql: string,
    ): SqliteStatement<Row, Params> {
      const statement = db.query<Row, Params>(sql);
      return {
        run: (...params) => statement.run(...params),
        get: (...params) => {
          const row = statement.get(...params);
          return row === null ? null : sameRealmRow(row);
        },
        all: (...params) => statement.all(...params).map(sameRealmRow),
      };
    },
    close: () => db.close(),
  };
}

/** Minimal commutative, associative, idempotent set-union merger for testing
 * the Syncular server's `crdt` merge pipeline without pulling external deps
 * into keeper's package.json. Real servers register `@syncular/crdt-yjs`. */
function setUnionMerger(stored: Uint8Array | null, incoming: Uint8Array): Uint8Array {
  const tokens = new Set<string>();
  const dec = new TextDecoder();
  const enc = new TextEncoder();
  if (stored && stored.length > 0) {
    for (const part of dec.decode(stored).split("|").filter(Boolean)) tokens.add(part);
  }
  if (incoming.length > 0) {
    for (const part of dec.decode(incoming).split("|").filter(Boolean)) tokens.add(part);
  }
  return enc.encode([...tokens].sort().join("|"));
}

const ULID_RE = /^[0-9A-HJKMNP-TV-Z]{26}$/;
const ROOM_ID_RE = /^([^/:]+)\.([1-9][0-9]*)$/;
const PAGE_KEY_RE = /^([^/:]+)\/([0-9]{4})-(0[1-9]|1[0-2])$/;
function hasControlChar(s: string): boolean {
  for (let i = 0; i < s.length; i += 1) {
    const code = s.charCodeAt(i);
    if (code <= 0x1f || code === 0x7f) return true;
  }
  return false;
}

function utcMonth(ms: number): string {
  const d = new Date(ms);
  const y = d.getUTCFullYear().toString().padStart(4, "0");
  const m = (d.getUTCMonth() + 1).toString().padStart(2, "0");
  return `${y}-${m}`;
}

function jsonDepth(value: unknown, current = 0): number {
  if (value === null || typeof value !== "object") return current;
  const next = current + 1;
  if (Array.isArray(value)) {
    let max = next;
    for (const item of value) max = Math.max(max, jsonDepth(item, next));
    return max;
  }
  let max = next;
  for (const v of Object.values(value)) max = Math.max(max, jsonDepth(v, next));
  return max;
}

function utf8Bytes(s: string): number {
  return new TextEncoder().encode(s).length;
}

async function acquireEpoch(
  server: SyncServerConfig,
  partition: string,
  actorId: string,
  clientId: string,
  schemaVersion: number,
): Promise<string> {
  const req = encodeRequest({
    wireVersion: 4,
    msgKind: "request",
    frames: [
      { type: "REQ_HEADER", clientId, schemaVersion },
      {
        type: "PULL_HEADER",
        limitCommits: 10,
        limitSnapshotRows: 10,
        maxSnapshotPages: 1,
        accept: 1,
        cursor: -1,
        registrationDigest: await registrationDigest([]),
        echoDigest: new Uint8Array(0),
      },
    ],
  });
  const resp = decodeResponse(
    await handleSyncRequest(req, { ...server, partition, actorId }),
  ).frames;
  const header = resp.find((f) => f.type === "RESP_HEADER");
  if (header?.type !== "RESP_HEADER") throw new Error("missing RESP_HEADER");
  return header.logEpoch;
}

const REPEAT_RE = /^\$REPEAT:([0-9]+):(.)$/;

function expandRepeats(value: unknown): unknown {
  if (typeof value === "string") {
    const m = REPEAT_RE.exec(value);
    return m ? m[2].repeat(Number(m[1])) : value;
  }
  if (Array.isArray(value)) return value.map(expandRepeats);
  if (value !== null && typeof value === "object") {
    return Object.fromEntries(
      Object.entries(value as Record<string, unknown>).map(([k, v]) => [k, expandRepeats(v)]),
    );
  }
  return value;
}

describe("schema 20 contract: rooms and live files (C6-REQ-01..04)", () => {
  let db: NodeSqliteDatabase | undefined;

  afterEach(() => {
    db?.close();
    db = undefined;
  });

  it("declares schema version 20 with rooms, room_members, room_messages and files_live (crdt)", () => {
    const ir = JSON.parse(readFileSync("syncular/syncular.ir.json", "utf8")) as {
      schemaVersion: number;
      schemaVersions: Array<{ version: number; migrations: string[] }>;
      tables: Array<{
        name: string;
        primaryKey: string;
        columns: Array<{ name: string; type: string; nullable: boolean; crdtType?: string }>;
        scopes: Array<{ pattern: string; variable: string; column: string }>;
        indexes: Array<{ name: string; columns: string[] }>;
      }>;
      subscriptions: Array<{
        name: string;
        scopes: Array<{ variable: string; value: { kind: string; name: string } }>;
      }>;
    };

    expect(ir.schemaVersion).toBe(20);
    expect(ir.schemaVersions.at(-1)).toEqual({
      version: 20,
      migrations: ["0020_rooms_and_live_files"],
    });

    const tableByName = new Map(ir.tables.map((t) => [t.name, t]));

    const rooms = tableByName.get("rooms");
    expect(rooms).toBeDefined();
    expect(rooms?.primaryKey).toBe("id");
    expect(rooms?.scopes).toEqual([{ pattern: "room:{room}", variable: "room", column: "id" }]);
    expect(rooms?.columns.map((c) => c.name)).toEqual([
      "id",
      "title",
      "entry_id",
      "invite",
      "archived",
      "created_by_actor",
      "created_by_client",
      "created_at_ms",
      "last_activity_ms",
      "author_actor",
      "author_client",
    ]);
    expect(rooms?.columns.find((c) => c.name === "entry_id")?.nullable).toBe(true);
    expect(rooms?.indexes.map((i) => i.name)).toContain("rooms_entry_id");

    const members = tableByName.get("room_members");
    expect(members).toBeDefined();
    expect(members?.scopes).toEqual([
      { pattern: "room:{room}", variable: "room", column: "room_id" },
      { pattern: "room_member:{room_member}", variable: "room_member", column: "actor_id" },
    ]);
    expect(members?.columns.map((c) => c.name)).toEqual([
      "id",
      "room_id",
      "actor_id",
      "role",
      "added_by_actor",
      "added_at_ms",
      "read_until",
      "author_actor",
      "author_client",
    ]);

    const messages = tableByName.get("room_messages");
    expect(messages).toBeDefined();
    expect(messages?.scopes).toEqual([
      { pattern: "room_page:{room_page}", variable: "room_page", column: "page_key" },
    ]);
    expect(messages?.columns.map((c) => c.name)).toEqual([
      "id",
      "room_id",
      "page_key",
      "author_kind",
      "to_actors",
      "reply_to_id",
      "body",
      "metadata",
      "created_at_ms",
      "author_actor",
      "author_client",
    ]);

    const filesLive = tableByName.get("files_live");
    expect(filesLive).toBeDefined();
    expect(filesLive?.primaryKey).toBe("id");
    expect(filesLive?.scopes).toEqual([
      { pattern: "files_live:{files_live}", variable: "files_live", column: "live_key" },
    ]);
    const crdtCol = filesLive?.columns.find((c) => c.name === "crdt");
    expect(crdtCol).toEqual({
      name: "crdt",
      type: "crdt",
      nullable: false,
      crdtType: "yjs-doc",
    });

    const subByName = new Map(ir.subscriptions.map((s) => [s.name, s]));
    expect(subByName.get("room")?.scopes).toEqual([
      { variable: "room", value: { kind: "parameter", name: "roomId" } },
    ]);
    expect(subByName.get("roomMemberships")?.scopes).toEqual([
      { variable: "room_member", value: { kind: "parameter", name: "actorId" } },
    ]);
    expect(subByName.get("roomPage")?.scopes).toEqual([
      { variable: "room_page", value: { kind: "parameter", name: "pageKey" } },
    ]);
    expect(subByName.get("filesLive")?.scopes).toEqual([
      { variable: "files_live", value: { kind: "parameter", name: "liveKey" } },
    ]);

    // Named queries exported in syncular.queries.ts
    expect("memberRoomsQuery" in generatedQueries).toBe(true);
    expect("roomMembersQuery" in generatedQueries).toBe(true);
    expect("roomPageQuery" in generatedQueries).toBe(true);
    expect("fileRoomsQuery" in generatedQueries).toBe(true);
    expect("filesLiveRowQuery" in generatedQueries).toBe(true);
  });

  it("merges concurrent sparse CRDT updates on files_live without conflict and fails without a merger", async () => {
    db = new NodeSqliteDatabase(":memory:");
    const entryId = "01J00000000000000000000001";
    const liveKey = `alpha/${entryId}`;
    const partition = "live-crdt-test";
    const now = 1792454400000;

    const baseServer: SyncServerConfig = {
      schema,
      storage: new SqliteServerStorage(inThisRealm(db)),
      segments: new MemorySegmentStore(),
      crdtMergers: { "yjs-doc": setUnionMerger },
      resolveScopes: () => ({ files_live: [liveKey] }),
    };
    await ensureSyncServerReady(baseServer);

    await seedMutations(
      baseServer,
      { partition, actorId: "service-alpha", clientId: "service-alpha", commitId: "open-1" },
      [
        {
          table: "files_live",
          op: "upsert",
          values: {
            id: entryId,
            domain: "alpha",
            live_key: liveKey,
            drive_key: "alpha/notes",
            base_revision: "1",
            base_content_id: `sha256:${"a".repeat(64)}`,
            crdt: new TextEncoder().encode("init"),
            opened_by_actor: "person-a",
            opened_at_ms: now,
            checkpoint_at_ms: null,
            updated_at_ms: now,
            author_actor: "service-alpha",
            author_client: "service-alpha",
          },
        },
      ],
    );

    const filesLiveTable = compiled.tables.get("files_live");
    expect(filesLiveTable).toBeDefined();
    if (!filesLiveTable) throw new Error("files_live missing");
    const crdtIdx = filesLiveTable.columns.findIndex((c) => c.name === "crdt");
    const pkIdx = filesLiveTable.primaryKeyIndex;

    const sparsePayload = (token: string): Uint8Array => {
      const vals: Array<RowValue | undefined> = filesLiveTable.columns.map(() => undefined);
      vals[pkIdx] = entryId;
      vals[crdtIdx] = new TextEncoder().encode(token);
      return encodeSparseRow(filesLiveTable.columns, pkIdx, vals);
    };

    const logEpoch = await acquireEpoch(baseServer, partition, "person-a", "dev-a", 20);

    // Push from editor A (no baseVersion, CRDT-only sparse row)
    const reqA = encodeRequest({
      wireVersion: 4,
      msgKind: "request",
      frames: [
        { type: "REQ_HEADER", clientId: "dev-a", schemaVersion: 20, logEpoch },
        {
          type: "PUSH_COMMIT",
          clientCommitId: "edit-a",
          clientSeq: 0,
          operations: [
            { table: "files_live", rowId: entryId, op: "upsert", payload: sparsePayload("editA") },
          ],
        },
      ],
    });
    const respA = decodeResponse(
      await handleSyncRequest(reqA, { ...baseServer, partition, actorId: "person-a" }),
    ).frames;
    const pushA = respA.find((f) => f.type === "PUSH_RESULT");
    expect(pushA?.type === "PUSH_RESULT" && pushA.status).toBe("applied");

    // Concurrent push from editor B (same starting point, CRDT-only sparse row)
    const reqB = encodeRequest({
      wireVersion: 4,
      msgKind: "request",
      frames: [
        { type: "REQ_HEADER", clientId: "dev-b", schemaVersion: 20, logEpoch },
        {
          type: "PUSH_COMMIT",
          clientCommitId: "edit-b",
          clientSeq: 0,
          operations: [
            { table: "files_live", rowId: entryId, op: "upsert", payload: sparsePayload("editB") },
          ],
        },
      ],
    });
    const respB = decodeResponse(
      await handleSyncRequest(reqB, { ...baseServer, partition, actorId: "person-b" }),
    ).frames;
    const pushB = respB.find((f) => f.type === "PUSH_RESULT");
    expect(pushB?.type === "PUSH_RESULT" && pushB.status).toBe("applied");

    // Stored row holds the merged result of init + editA + editB and untouched metadata.
    const rows = await baseServer.storage.scanRows(partition, {
      table: "files_live",
      scopeFilter: { files_live: [liveKey] },
      afterRowId: null,
      limit: 10,
    });
    expect(rows).toHaveLength(1);
    const decoded = decodeRow(filesLiveTable.columns, rows[0].payload);
    expect(new TextDecoder().decode(decoded[crdtIdx] as Uint8Array)).toBe("editA|editB|init");
    expect(rows[0].serverVersion).toBe(3);

    // Without a registered merger, a crdt push fails with sync.crdt_merge_failed.
    const noMergerServer: SyncServerConfig = {
      ...baseServer,
      crdtMergers: undefined,
    };
    const reqC = encodeRequest({
      wireVersion: 4,
      msgKind: "request",
      frames: [
        { type: "REQ_HEADER", clientId: "dev-a", schemaVersion: 20, logEpoch },
        {
          type: "PUSH_COMMIT",
          clientCommitId: "edit-c",
          clientSeq: 0,
          operations: [
            { table: "files_live", rowId: entryId, op: "upsert", payload: sparsePayload("editC") },
          ],
        },
      ],
    });
    const respC = decodeResponse(
      await handleSyncRequest(reqC, { ...noMergerServer, partition, actorId: "person-a" }),
    ).frames;
    const pushC = respC.find((f) => f.type === "PUSH_RESULT");
    expect(pushC?.type).toBe("PUSH_RESULT");
    if (pushC?.type === "PUSH_RESULT") {
      expect(pushC.status).toBe("rejected");
      expect(pushC.results[0]?.status).toBe("error");
      if (pushC.results[0]?.status === "error") {
        expect(pushC.results[0].code).toBe("sync.crdt_merge_failed");
      }
    }
  });

  it("migrates an old schema-19 database to schema 20 and lets a schema-19 client keep syncing", async () => {
    const schema20OnlyTables = new Set(["rooms", "room_members", "room_messages", "files_live"]);
    const schema19: ServerSchema = {
      version: 19,
      tables: schema.tables.filter((t) => !schema20OnlyTables.has(t.name)),
    };
    const compiled19 = compileSchema(schema19);
    // schemaWindowOf validates compatibility of v19 alongside v20 (no column/scope/ref breaks).
    const window = schemaWindowOf(schema, [compiled, compiled19]);

    db = new NodeSqliteDatabase(":memory:");
    const storage = new SqliteServerStorage(inThisRealm(db));
    const segments = new MemorySegmentStore();
    const partition = "upgrade-compat";
    const now = 1792454400000;

    // 1. Start the database at schema 19 and seed an actor + session.
    const server19: SyncServerConfig = {
      schema: schema19,
      storage,
      segments,
      resolveScopes: () => ({
        dir: [partition],
        session: ["dev-old.1"],
        page: ["dev-old.1/2026-10"],
      }),
    };
    await ensureSyncServerReady(server19);
    await seedMutations(
      server19,
      { partition, actorId: "service-alpha", clientId: "service-alpha", commitId: "seed-v19" },
      [
        {
          table: "actors",
          op: "upsert",
          values: {
            id: "person-a",
            kind: "person",
            display_name: "Alice",
            family: null,
            dir: partition,
            created_at_ms: now,
            author_actor: "service-alpha",
            author_client: "service-alpha",
          },
        },
        {
          table: "sessions",
          op: "upsert",
          values: {
            id: "dev-old.1",
            title: "Old session",
            status: "open",
            agent_actor: "agent-a",
            created_by_actor: "person-a",
            created_by_client: "dev-old",
            preferred_client: null,
            parent_session: null,
            invite: "[]",
            archived: false,
            heard_until: null,
            created_at_ms: now,
            last_activity_ms: now,
            trust: null,
            author_actor: "person-a",
            author_client: "dev-old",
          },
        },
      ],
    );

    // 2. Upgrade the SAME database to schema 20 serving the full window (19..20).
    const server20: SyncServerConfig = {
      schema,
      schemaWindow: window,
      storage,
      segments,
      crdtMergers: { "yjs-doc": setUnionMerger },
      resolveScopes: () => ({
        dir: [partition],
        session: ["dev-old.1"],
        page: ["dev-old.1/2026-10"],
        room: ["dev-new.1"],
        room_member: ["person-a"],
        room_page: ["dev-new.1/2026-10"],
        files_live: ["alpha/01J00000000000000000000001"],
      }),
    };
    await ensureSyncServerReady(server20);

    // 3. Seed schema-20 room + files_live rows on the upgraded server.
    await seedMutations(
      server20,
      { partition, actorId: "person-a", clientId: "dev-new", commitId: "seed-v20-room" },
      [
        {
          table: "rooms",
          op: "upsert",
          values: {
            id: "dev-new.1",
            title: "Team room",
            entry_id: null,
            invite: "[]",
            archived: false,
            created_by_actor: "person-a",
            created_by_client: "dev-new",
            created_at_ms: now,
            last_activity_ms: now,
            author_actor: "person-a",
            author_client: "dev-new",
          },
        },
        {
          table: "files_live",
          op: "upsert",
          values: {
            id: "01J00000000000000000000001",
            domain: "alpha",
            live_key: "alpha/01J00000000000000000000001",
            drive_key: "alpha/notes",
            base_revision: "1",
            base_content_id: `sha256:${"b".repeat(64)}`,
            crdt: new TextEncoder().encode("live"),
            opened_by_actor: "person-a",
            opened_at_ms: now,
            checkpoint_at_ms: null,
            updated_at_ms: now,
            author_actor: "service-alpha",
            author_client: "service-alpha",
          },
        },
      ],
    );

    // 4. An old schema-19 client pushes a schema-19 message and pulls `dir` + `session`.
    const messages19 = compiled19.tables.get("messages");
    if (!messages19) throw new Error("messages missing in v19");
    const msgPayload = encodeSparseRow(messages19.columns, messages19.primaryKeyIndex, [
      "01J00000000000000000000099",
      "dev-old.1",
      "dev-old.1/2026-10",
      null,
      "person",
      "still syncing on schema 19",
      null,
      null,
      now,
      "person-a",
      "dev-old",
    ]);

    const logEpoch19 = await acquireEpoch(server20, partition, "person-a", "dev-old", 19);
    const oldUnits = [{ dir: partition }, { session: "dev-old.1" }];
    const oldClientReq = encodeRequest({
      wireVersion: 4,
      msgKind: "request",
      frames: [
        { type: "REQ_HEADER", clientId: "dev-old", schemaVersion: 19, logEpoch: logEpoch19 },
        {
          type: "PUSH_COMMIT",
          clientCommitId: "old-msg-1",
          clientSeq: 0,
          operations: [
            {
              table: "messages",
              rowId: "01J00000000000000000000099",
              op: "upsert",
              payload: msgPayload,
            },
          ],
        },
        {
          type: "PULL_HEADER",
          limitCommits: 50,
          limitSnapshotRows: 500,
          maxSnapshotPages: 4,
          accept: 1, // inline rows
          cursor: -1,
          registrationDigest: await registrationDigest(oldUnits),
          echoDigest: new Uint8Array(0),
        },
        ...oldUnits.map((scopes) => ({ type: "UNIT" as const, scopes })),
      ],
    });

    const oldClientResp = decodeResponse(
      await handleSyncRequest(oldClientReq, { ...server20, partition, actorId: "person-a" }),
    ).frames;
    const respHeader = oldClientResp.find((f) => f.type === "RESP_HEADER");
    expect(respHeader?.type === "RESP_HEADER" && respHeader.resetRequired).toBe(false);
    expect(respHeader?.type === "RESP_HEADER" && respHeader.latestSchemaVersion).toBe(20);

    const pushRes = oldClientResp.find((f) => f.type === "PUSH_RESULT");
    expect(pushRes?.type === "PUSH_RESULT" && pushRes.status, JSON.stringify(pushRes)).toBe(
      "applied",
    );

    // Old client receives actors/sessions, never any schema-20 table.
    const serialized = JSON.stringify(oldClientResp, (_k, v) =>
      v instanceof Uint8Array ? `<bytes:${v.length}>` : v,
    );
    expect(serialized).not.toContain('"rooms"');
    expect(serialized).not.toContain('"room_members"');
    expect(serialized).not.toContain('"room_messages"');
    expect(serialized).not.toContain('"files_live"');
  });

  it("matches all rooms and files_live bounds in limits.json and reproduces every vector", () => {
    const roomsVectors = JSON.parse(readFileSync("syncular/rooms.vectors.json", "utf8")) as {
      limits: Record<string, number>;
      refusals: string[];
      addressing: Array<{
        name: string;
        sender: string;
        sender_kind: "person" | "agent";
        members: Array<{ actor_id: string; kind: "person" | "agent" }>;
        mentions: string[];
        reply_to_author: string | null;
        speech_to_agent?: boolean;
        expect: string[];
      }>;
      commits: Array<{
        name: string;
        state: {
          now_ms: number;
          actors: Record<string, { kind: "person" | "agent" | "tool"; role?: string }>;
          files?: Record<string, { kind: "file" | "dir"; lifecycle: "live" | "deleted" }>;
          rooms?: Record<
            string,
            {
              title: string;
              entry_id: string | null;
              invite: string[];
              archived: boolean;
              created_by_actor: string;
              created_by_client: string;
              created_at_ms: number;
              last_activity_ms: number;
            }
          >;
          members?: Array<{
            room_id: string;
            actor_id: string;
            role: "owner" | "person" | "agent";
            added_by_actor: string;
            added_at_ms: number;
            read_until: number | null;
          }>;
          messages?: Array<{
            id: string;
            room_id: string;
            author_actor: string;
          }>;
        };
        caller: { actor_id: string; client_id: string; is_service?: boolean };
        kind: "commit" | "remove_member";
        ops?: Array<{
          table: "rooms" | "room_members" | "room_messages";
          op: "insert" | "update" | "delete";
          row: Record<string, unknown>;
        }>;
        command?: { roomId: string; actorId: string; expectedAddedAtMs: number };
        expect: { outcome: "accepted" } | { outcome: "rejected"; code: string };
      }>;
    };

    const liveVectors = JSON.parse(readFileSync("syncular/files-live.vectors.json", "utf8")) as {
      limits: Record<string, number>;
      refusals: string[];
      cases: Array<{
        name: string;
        state: {
          domain: string;
          open_count: number;
          actors: Record<string, { kind: "person" | "agent" | "tool"; role: string }>;
          entries: Record<
            string,
            {
              kind: "file" | "dir";
              lifecycle: "live" | "deleted";
              media_type: string;
              is_utf8: boolean;
              size: number;
              revision: string;
              content_id: string;
            }
          >;
          live?: Record<
            string,
            {
              domain: string;
              live_key: string;
              drive_key: string;
              base_revision: string;
              base_content_id: string;
              crdt_bytes: number;
              text_bytes: number;
              row_version: number;
              opened_by_actor: string;
              opened_at_ms: number;
              checkpoint_at_ms: number | null;
              updated_at_ms: number;
            }
          >;
        };
        caller: { actor_id: string; client_id: string; is_service?: boolean };
        action:
          | {
              kind: "files.live_open";
              version?: number;
              request_id?: string;
              reused_digest_mismatch?: boolean;
              entry_id?: string;
            }
          | {
              kind: "row_write";
              op: "insert" | "update" | "delete";
              entry_id: string;
              changed_columns: string[];
              crdt_valid?: boolean;
              incoming_crdt_bytes?: number;
              merged_crdt_bytes?: number;
              merged_text_bytes?: number;
            }
          | {
              kind: "files.live_checkpoint";
              version?: number;
              request_id?: string;
              entry_id?: string;
              outside_revision_moved?: boolean;
              merged_crdt_bytes?: number;
              merged_text_bytes?: number;
            }
          | {
              kind: "files.live_close";
              version?: number;
              request_id?: string;
              entry_id?: string;
              expected_row_version?: number;
            };
        expect:
          | { outcome: "accepted"; merged_outside?: boolean; conflict_copy?: boolean }
          | { outcome: "rejected"; code: string };
      }>;
    };

    // 1. Every limit in the vectors matches limits.json.
    const limitsMap = limits as Record<string, number>;
    for (const [k, v] of Object.entries(roomsVectors.limits)) {
      expect(limitsMap[k], `limits.json missing ${k}`).toBe(v);
      expect(v).toBeGreaterThan(0);
    }
    for (const [k, v] of Object.entries(liveVectors.limits)) {
      expect(limitsMap[k], `limits.json missing ${k}`).toBe(v);
      expect(v).toBeGreaterThan(0);
    }
    expect(limitsMap.filesLiveMaxBytes).toBe(524288);
    expect(limitsMap.filesLiveCrdtMaxBytes).toBe(4194304);

    // 2. Every declared refusal code is exercised by at least one vector.
    const seenRoomRefusals = new Set<string>();
    for (const c of roomsVectors.commits) {
      if (c.expect.outcome === "rejected") seenRoomRefusals.add(c.expect.code);
    }
    for (const code of roomsVectors.refusals) {
      expect(
        seenRoomRefusals.has(code),
        `rooms.vectors.json missing refusal case for ${code}`,
      ).toBe(true);
    }

    const seenLiveRefusals = new Set<string>();
    for (const c of liveVectors.cases) {
      if (c.expect.outcome === "rejected") seenLiveRefusals.add(c.expect.code);
    }
    for (const code of liveVectors.refusals) {
      expect(
        seenLiveRefusals.has(code),
        `files-live.vectors.json missing refusal case for ${code}`,
      ).toBe(true);
    }

    // 3. Reproduce CV/AD-10 addressing vectors.
    for (const vec of roomsVectors.addressing) {
      const others = vec.members.filter((m) => m.actor_id !== vec.sender);
      const otherIds = new Set(others.map((m) => m.actor_id));
      const people = vec.members.filter((m) => m.kind === "person");
      const agents = vec.members.filter((m) => m.kind === "agent");

      let resolved: string[];
      if (vec.sender_kind === "agent") {
        // An agent's message never addresses an agent.
        const personOthers = others.filter((m) => m.kind === "person");
        const personOtherIds = new Set(personOthers.map((m) => m.actor_id));
        if (vec.reply_to_author && personOtherIds.has(vec.reply_to_author)) {
          resolved = [vec.reply_to_author];
        } else {
          resolved = personOthers.map((m) => m.actor_id).sort();
        }
      } else {
        const validMentions = [...new Set(vec.mentions.filter((id) => otherIds.has(id)))].sort();
        if (validMentions.length > 0) {
          resolved = validMentions;
        } else if (vec.reply_to_author && otherIds.has(vec.reply_to_author)) {
          resolved = [vec.reply_to_author];
        } else if (vec.speech_to_agent && agents.length === 1) {
          resolved = [agents[0].actor_id];
        } else if (people.length === 1 && agents.length === 1) {
          resolved = [agents[0].actor_id];
        } else {
          resolved = others
            .filter((m) => m.kind === "person")
            .map((m) => m.actor_id)
            .sort();
        }
      }
      expect(resolved, `addressing vector: ${vec.name}`).toEqual(vec.expect);
    }

    // 4. Reproduce rooms commit & remove_member vectors.
    const checkRoomCase = (
      c: (typeof roomsVectors.commits)[number],
    ): { outcome: "accepted" } | { outcome: "rejected"; code: string } => {
      const members = new Map(
        (c.state.members ?? []).map((m) => [`${m.room_id}/${m.actor_id}`, { ...m }]),
      );
      const rooms = new Map(Object.entries(c.state.rooms ?? {}).map(([k, v]) => [k, { ...v }]));
      const messages = new Map((c.state.messages ?? []).map((m) => [m.id, { ...m }]));
      const caller = c.caller;

      if (c.kind === "remove_member") {
        const cmd = c.command;
        if (!cmd) return { outcome: "rejected", code: "rooms.invalid_id" };
        const callerMember = members.get(`${cmd.roomId}/${caller.actor_id}`);
        if (callerMember?.role !== "owner") {
          return { outcome: "rejected", code: "rooms.remove_member.not_owner" };
        }
        if (cmd.actorId === caller.actor_id) {
          return { outcome: "rejected", code: "rooms.remove_member.self" };
        }
        const target = members.get(`${cmd.roomId}/${cmd.actorId}`);
        if (!target) {
          return { outcome: "rejected", code: "rooms.remove_member.not_member" };
        }
        if (target.role === "owner") {
          return { outcome: "rejected", code: "rooms.remove_member.owner" };
        }
        if (target.added_at_ms !== cmd.expectedAddedAtMs) {
          return { outcome: "rejected", code: "rooms.member_changed" };
        }
        return { outcome: "accepted" };
      }

      const ops = c.ops ?? [];
      const createdRooms = new Set<string>();
      const createdOwnerMembers = new Set<string>();
      const candidateMembers = new Map<string, Set<string>>();
      for (const m of members.values()) {
        const set = candidateMembers.get(m.room_id) ?? new Set<string>();
        set.add(m.actor_id);
        candidateMembers.set(m.room_id, set);
      }

      for (const op of ops) {
        const row = expandRepeats(op.row) as Record<string, unknown>;
        if (op.op !== "delete" && !caller.is_service) {
          if (row.author_actor !== caller.actor_id || row.author_client !== caller.client_id) {
            return { outcome: "rejected", code: "rooms.forged_author" };
          }
        }

        if (op.table === "rooms") {
          if (op.op === "delete") return { outcome: "rejected", code: "rooms.delete_refused" };
          const id = String(row.id ?? "");
          if (op.op === "insert") {
            const actorInfo = c.state.actors[caller.actor_id];
            if (actorInfo?.kind !== "person") {
              return { outcome: "rejected", code: "rooms.agent_cannot_create" };
            }
            const m = ROOM_ID_RE.exec(id);
            if (!m || m[1] !== caller.client_id) {
              return { outcome: "rejected", code: "rooms.invalid_id" };
            }
            if (
              row.created_by_actor !== caller.actor_id ||
              row.created_by_client !== caller.client_id
            ) {
              return { outcome: "rejected", code: "rooms.forged_author" };
            }
            if (row.archived === true) return { outcome: "rejected", code: "rooms.archived" };
            const title = String(row.title ?? "");
            if (
              title.trim().length === 0 ||
              utf8Bytes(title) > limitsMap.roomTitleMaxBytes ||
              hasControlChar(title)
            ) {
              return { outcome: "rejected", code: "rooms.invalid_title" };
            }
            if (row.entry_id !== null && row.entry_id !== undefined) {
              const entryId = String(row.entry_id);
              const file = c.state.files?.[entryId];
              const role = actorInfo.role ?? "none";
              const canRead = ["reader", "editor", "reviewer", "owner"].includes(role);
              if (
                !ULID_RE.test(entryId) ||
                !file ||
                file.kind !== "file" ||
                file.lifecycle !== "live" ||
                !canRead
              ) {
                return { outcome: "rejected", code: "rooms.invalid_entry" };
              }
            }
            if (!Array.isArray(row.invite)) {
              return { outcome: "rejected", code: "rooms.invalid_invite" };
            }
            const seen = new Set<string>();
            for (const inv of row.invite) {
              if (typeof inv !== "string" || inv.length === 0 || seen.has(inv)) {
                return { outcome: "rejected", code: "rooms.invalid_invite" };
              }
              if (inv === caller.actor_id) {
                return { outcome: "rejected", code: "rooms.invalid_invite" };
              }
              seen.add(inv);
              const target = c.state.actors[inv];
              if (!target || (target.kind !== "person" && target.kind !== "agent")) {
                return { outcome: "rejected", code: "rooms.unknown_actor" };
              }
            }
            if (1 + seen.size > limitsMap.roomMaxMembers) {
              return { outcome: "rejected", code: "rooms.invalid_invite" };
            }
            createdRooms.add(id);
            rooms.set(id, {
              title,
              entry_id: (row.entry_id as string | null) ?? null,
              invite: row.invite as string[],
              archived: false,
              created_by_actor: caller.actor_id,
              created_by_client: caller.client_id,
              created_at_ms: Number(row.created_at_ms),
              last_activity_ms: Number(row.last_activity_ms),
            });
            const set = new Set<string>([caller.actor_id]);
            candidateMembers.set(id, set);
          } else {
            const stored = rooms.get(id);
            if (!stored) return { outcome: "rejected", code: "rooms.invalid_id" };
            if (!caller.is_service) {
              const callerMember = members.get(`${id}/${caller.actor_id}`);
              if (callerMember?.role !== "owner") {
                return { outcome: "rejected", code: "rooms.owner_only" };
              }
              if (
                row.entry_id !== stored.entry_id ||
                row.created_by_actor !== stored.created_by_actor ||
                row.created_by_client !== stored.created_by_client ||
                row.created_at_ms !== stored.created_at_ms ||
                row.last_activity_ms !== stored.last_activity_ms
              ) {
                return { outcome: "rejected", code: "rooms.field_immutable" };
              }
            }
            const title = String(row.title ?? "");
            if (
              title.trim().length === 0 ||
              utf8Bytes(title) > limitsMap.roomTitleMaxBytes ||
              hasControlChar(title)
            ) {
              return { outcome: "rejected", code: "rooms.invalid_title" };
            }
            if (!Array.isArray(row.invite)) {
              return { outcome: "rejected", code: "rooms.invalid_invite" };
            }
            const nextInvite = new Set<string>();
            for (const inv of row.invite) {
              if (typeof inv !== "string" || inv.length === 0 || nextInvite.has(inv)) {
                return { outcome: "rejected", code: "rooms.invalid_invite" };
              }
              const targetMember = members.get(`${id}/${inv}`);
              if (targetMember?.role === "owner") {
                return { outcome: "rejected", code: "rooms.invalid_invite" };
              }
              const target = c.state.actors[inv];
              if (!target || (target.kind !== "person" && target.kind !== "agent")) {
                return { outcome: "rejected", code: "rooms.unknown_actor" };
              }
              nextInvite.add(inv);
            }
            const prevInvite = new Set(stored.invite);
            for (const oldInv of prevInvite) {
              if (!nextInvite.has(oldInv) && members.has(`${id}/${oldInv}`) && !caller.is_service) {
                return { outcome: "rejected", code: "rooms.remove_via_command" };
              }
            }
            const added = [...nextInvite].filter((x) => !prevInvite.has(x));
            if (added.length > 0 && (stored.archived || row.archived === true)) {
              return { outcome: "rejected", code: "rooms.archived" };
            }
            const existingSet = candidateMembers.get(id) ?? new Set<string>();
            const nextTotal = new Set([...existingSet, ...added]).size;
            if (nextTotal > limitsMap.roomMaxMembers) {
              return { outcome: "rejected", code: "rooms.invalid_invite" };
            }
            rooms.set(id, {
              ...stored,
              title,
              invite: [...nextInvite],
              archived: Boolean(row.archived),
            });
          }
        } else if (op.table === "room_members") {
          const roomId = String(row.room_id ?? "");
          const actorId = String(row.actor_id ?? "");
          const id = String(row.id ?? "");
          if (op.op === "insert") {
            if (id !== `${roomId}/${actorId}`) {
              return { outcome: "rejected", code: "rooms.invalid_id" };
            }
            if (!caller.is_service) {
              if (
                actorId !== caller.actor_id ||
                !createdRooms.has(roomId) ||
                row.role !== "owner" ||
                row.added_by_actor !== caller.actor_id ||
                row.read_until !== null
              ) {
                return { outcome: "rejected", code: "rooms.member_write_refused" };
              }
              createdOwnerMembers.add(roomId);
            }
          } else if (op.op === "update") {
            const stored = members.get(`${roomId}/${actorId}`);
            if (!stored || actorId !== caller.actor_id) {
              return { outcome: "rejected", code: "rooms.member_write_refused" };
            }
            if (
              row.id !== `${roomId}/${actorId}` ||
              row.room_id !== stored.room_id ||
              row.actor_id !== stored.actor_id ||
              row.role !== stored.role ||
              row.added_by_actor !== stored.added_by_actor ||
              row.added_at_ms !== stored.added_at_ms
            ) {
              return { outcome: "rejected", code: "rooms.field_immutable" };
            }
          } else if (op.op === "delete") {
            const stored = members.get(`${roomId}/${actorId}`);
            if (!stored) return { outcome: "rejected", code: "rooms.member_write_refused" };
            if (!caller.is_service && actorId !== caller.actor_id) {
              return { outcome: "rejected", code: "rooms.member_write_refused" };
            }
            if (stored.role === "owner") {
              return { outcome: "rejected", code: "rooms.owner_cannot_leave" };
            }
          }
        } else if (op.table === "room_messages") {
          if (op.op !== "insert") {
            return { outcome: "rejected", code: "rooms.message_immutable" };
          }
          const id = String(row.id ?? "");
          const roomId = String(row.room_id ?? "");
          if (!ULID_RE.test(id)) return { outcome: "rejected", code: "rooms.invalid_id" };
          const room = rooms.get(roomId);
          if (!room) return { outcome: "rejected", code: "rooms.not_member" };
          const roomMembersSet = candidateMembers.get(roomId) ?? new Set<string>();
          if (!roomMembersSet.has(caller.actor_id)) {
            return { outcome: "rejected", code: "rooms.not_member" };
          }
          if (room.archived) return { outcome: "rejected", code: "rooms.archived" };
          const actorInfo = c.state.actors[caller.actor_id];
          if (!actorInfo || row.author_kind !== actorInfo.kind) {
            return { outcome: "rejected", code: "rooms.forged_author" };
          }
          const createdAt = Number(row.created_at_ms);
          const pageKey = String(row.page_key ?? "");
          const pm = PAGE_KEY_RE.exec(pageKey);
          const msgMonth = utcMonth(createdAt);
          const roomMonth = utcMonth(room.created_at_ms);
          const nowMonth = utcMonth(c.state.now_ms);
          if (
            !pm ||
            pm[1] !== roomId ||
            `${pm[2]}-${pm[3]}` !== msgMonth ||
            msgMonth < roomMonth ||
            msgMonth > nowMonth
          ) {
            return { outcome: "rejected", code: "rooms.invalid_page_key" };
          }
          if (!Array.isArray(row.to_actors)) {
            return { outcome: "rejected", code: "rooms.invalid_addressees" };
          }
          const seenAddressees = new Set<string>();
          for (const to of row.to_actors) {
            if (typeof to !== "string" || to.length === 0 || seenAddressees.has(to)) {
              return { outcome: "rejected", code: "rooms.invalid_addressees" };
            }
            seenAddressees.add(to);
          }
          if (seenAddressees.size > limitsMap.roomMaxMembers) {
            return { outcome: "rejected", code: "rooms.invalid_addressees" };
          }
          if (seenAddressees.has(caller.actor_id)) {
            return { outcome: "rejected", code: "rooms.self_addressed" };
          }
          const addresseeSet = new Set<string>([...roomMembersSet, ...room.invite]);
          for (const to of seenAddressees) {
            if (!addresseeSet.has(to)) {
              return { outcome: "rejected", code: "rooms.addressee_not_member" };
            }
            if (actorInfo.kind === "agent" && c.state.actors[to]?.kind === "agent") {
              return { outcome: "rejected", code: "rooms.agent_cannot_address_agent" };
            }
          }
          if (row.reply_to_id !== null && row.reply_to_id !== undefined) {
            const replyId = String(row.reply_to_id);
            const targetMsg = messages.get(replyId);
            if (!ULID_RE.test(replyId) || !targetMsg || targetMsg.room_id !== roomId) {
              return { outcome: "rejected", code: "rooms.invalid_reply_target" };
            }
          }
          const body = String(row.body ?? "");
          if (body.trim().length === 0) return { outcome: "rejected", code: "rooms.message_empty" };
          if (utf8Bytes(body) > limitsMap.roomMessageMaxBytes) {
            return { outcome: "rejected", code: "rooms.message_too_large" };
          }
          if (row.metadata !== null && row.metadata !== undefined) {
            if (typeof row.metadata !== "object" || Array.isArray(row.metadata)) {
              return { outcome: "rejected", code: "rooms.metadata_invalid" };
            }
            if (jsonDepth(row.metadata) > limitsMap.roomJsonMaxDepth) {
              return { outcome: "rejected", code: "rooms.metadata_invalid" };
            }
            if (utf8Bytes(JSON.stringify(row.metadata)) > limitsMap.roomMetadataMaxBytes) {
              return { outcome: "rejected", code: "rooms.metadata_too_large" };
            }
          }
          messages.set(id, { id, room_id: roomId, author_actor: caller.actor_id });
        }
      }

      for (const createdRoomId of createdRooms) {
        if (!createdOwnerMembers.has(createdRoomId)) {
          return { outcome: "rejected", code: "rooms.missing_owner_member" };
        }
      }
      return { outcome: "accepted" };
    };

    for (const c of roomsVectors.commits) {
      expect(checkRoomCase(c), `rooms commit vector: ${c.name}`).toEqual(c.expect);
    }

    // 5. Reproduce files_live vectors.
    const checkLiveCase = (
      c: (typeof liveVectors.cases)[number],
    ):
      | { outcome: "accepted"; merged_outside?: boolean; conflict_copy?: boolean }
      | { outcome: "rejected"; code: string } => {
      const actor = c.state.actors[c.caller.actor_id];
      const isEditor =
        actor?.kind === "person" && ["editor", "reviewer", "owner"].includes(actor.role);
      const act = c.action;

      if (act.kind === "files.live_open") {
        if (act.version !== undefined && act.version !== 1) {
          return { outcome: "rejected", code: "files_live.unsupported_version" };
        }
        if (!act.request_id || !ULID_RE.test(act.request_id) || !act.entry_id) {
          return { outcome: "rejected", code: "files_live.invalid_request" };
        }
        if (act.reused_digest_mismatch) {
          return { outcome: "rejected", code: "files_live.idempotency_mismatch" };
        }
        if (actor?.kind !== "person") {
          return { outcome: "rejected", code: "files_live.agent_refused" };
        }
        if (!isEditor) return { outcome: "rejected", code: "files_live.not_editor" };
        const entry = c.state.entries[act.entry_id];
        if (!ULID_RE.test(act.entry_id) || !entry || entry.lifecycle !== "live") {
          return { outcome: "rejected", code: "files_live.entry_not_found" };
        }
        if (entry.kind !== "file") return { outcome: "rejected", code: "files_live.not_a_file" };
        if (!entry.is_utf8) return { outcome: "rejected", code: "files_live.not_text" };
        if (entry.size > limitsMap.filesLiveMaxBytes) {
          return { outcome: "rejected", code: "files_live.too_large" };
        }
        if (c.state.live?.[act.entry_id]) return { outcome: "accepted" };
        if (c.state.open_count >= limitsMap.filesLiveMaxOpenPerDomain) {
          return { outcome: "rejected", code: "files_live.too_many_open" };
        }
        return { outcome: "accepted" };
      }

      if (act.kind === "row_write") {
        if (!c.caller.is_service) {
          if (actor?.kind !== "person") {
            return { outcome: "rejected", code: "files_live.agent_refused" };
          }
          if (!isEditor) return { outcome: "rejected", code: "files_live.not_editor" };
          if (act.op === "insert") {
            return { outcome: "rejected", code: "files_live.open_via_command" };
          }
          if (act.op === "delete") {
            return { outcome: "rejected", code: "files_live.close_via_command" };
          }
          if (act.changed_columns.some((col) => col !== "crdt")) {
            return { outcome: "rejected", code: "files_live.metadata_immutable" };
          }
          if (act.crdt_valid === false) {
            return { outcome: "rejected", code: "files_live.invalid_crdt" };
          }
          if (
            (act.incoming_crdt_bytes ?? 0) > limitsMap.filesLiveCrdtMaxBytes ||
            (act.merged_crdt_bytes ?? 0) > limitsMap.filesLiveCrdtMaxBytes ||
            (act.merged_text_bytes ?? 0) > limitsMap.filesLiveMaxBytes
          ) {
            return { outcome: "rejected", code: "files_live.too_large" };
          }
        }
        return { outcome: "accepted" };
      }

      if (act.kind === "files.live_checkpoint") {
        if (act.version !== undefined && act.version !== 1) {
          return { outcome: "rejected", code: "files_live.unsupported_version" };
        }
        if (!act.request_id || !ULID_RE.test(act.request_id) || !act.entry_id) {
          return { outcome: "rejected", code: "files_live.invalid_request" };
        }
        if (!c.caller.is_service) {
          if (actor?.kind !== "person") {
            return { outcome: "rejected", code: "files_live.agent_refused" };
          }
          if (!isEditor) return { outcome: "rejected", code: "files_live.not_editor" };
        }
        const live = c.state.live?.[act.entry_id];
        if (!live) return { outcome: "rejected", code: "files_live.not_open" };
        const entry = c.state.entries[act.entry_id];
        if (entry?.lifecycle !== "live") {
          return { outcome: "rejected", code: "files_live.entry_deleted" };
        }
        if (act.outside_revision_moved && !entry.is_utf8) {
          return { outcome: "rejected", code: "files_live.not_text" };
        }
        if (
          (act.merged_crdt_bytes ?? live.crdt_bytes) > limitsMap.filesLiveCrdtMaxBytes ||
          (act.merged_text_bytes ?? live.text_bytes) > limitsMap.filesLiveMaxBytes
        ) {
          return { outcome: "rejected", code: "files_live.too_large" };
        }
        return act.outside_revision_moved
          ? { outcome: "accepted", merged_outside: true, conflict_copy: false }
          : { outcome: "accepted" };
      }

      // files.live_close
      if (act.version !== undefined && act.version !== 1) {
        return { outcome: "rejected", code: "files_live.unsupported_version" };
      }
      if (!act.request_id || !ULID_RE.test(act.request_id) || !act.entry_id) {
        return { outcome: "rejected", code: "files_live.invalid_request" };
      }
      if (!c.caller.is_service) {
        if (actor?.kind !== "person") {
          return { outcome: "rejected", code: "files_live.agent_refused" };
        }
        if (!isEditor) return { outcome: "rejected", code: "files_live.not_editor" };
      }
      const live = c.state.live?.[act.entry_id];
      if (!live) return { outcome: "accepted" }; // idempotent close
      if (act.expected_row_version !== undefined && act.expected_row_version !== live.row_version) {
        return { outcome: "rejected", code: "files_live.conflict" };
      }
      const entry = c.state.entries[act.entry_id];
      if (entry?.lifecycle !== "live") {
        return { outcome: "rejected", code: "files_live.entry_deleted" };
      }
      return { outcome: "accepted" };
    };

    for (const c of liveVectors.cases) {
      expect(checkLiveCase(c), `files_live vector: ${c.name}`).toEqual(c.expect);
    }
  });
});
