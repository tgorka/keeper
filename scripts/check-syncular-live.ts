// Live check of the syncular contract against a real Postgres.
//
// KEEPER_SYNC_TEST_PG_URL holds one or more space-separated connection URLs.
// Each logs in as a role whose search_path names the schema the contract is
// served from; one server serves one schema, so a URL per schema checks them
// all. For each URL this runs the server's startup twice — storage
// `migrate()` and `ensureSyncServerReady` over the generated schema — and
// fails unless:
//   - the schema is empty before the first start, and the first start puts
//     every contract table in it and none in `public`;
//   - the second start changes no table, column, index or the stored schema
//     marker;
//   - rows this run commits through the real push path (fresh partition,
//     ids and commit ids, so nothing is a cached replay) come back from the
//     registered `sessionPage` query, newest first, page by page, and a page
//     key outside the actor's scopes is refused;
//   - an agent instance's two memory subscriptions, as the generated
//     templates request them, receive its own rows and its family peers'
//     rows and never another family's;
//   - the graph's units, as the generated templates request them, receive
//     one graph's rows only under that graph's value — its state under
//     `kg_graph`, its ledger under `kg_history` (schema 9) — the state unit
//     no ledger row and the ledger unit no state row, a client's receipts
//     only under its own `kg_client` value, and a caller holding every
//     conversation scope but no graph scope receives no graph row at all;
//   - a proposal (`kg_proposals`, schema 8) reaches its proposer under its
//     own `kg_proposal` value only: another actor's value, and a graph
//     reader without it, receive none; a reviewer's inbox row
//     (`kg_proposal_reviewers`, schema 16) reaches that reviewer under its
//     own `kg_reviewer` value only: another reviewer's value, the proposer's
//     `kg_proposal` and a graph reader receive none.
//
// Point it at a fresh, throwaway database: a schema that already holds
// tables is refused.
//
//   KEEPER_SYNC_TEST_PG_URL="postgres://role_a:…@host/db postgres://role_b:…@host/db" \
//     bun run check:syncular:live

import {
  decodeRemoteOperationResponse,
  encodeRemoteOperationRequest,
  type ScopeMap,
} from "@syncular/core";
import {
  compileSchema,
  computeEffective,
  coveredTables,
  ensureSyncServerReady,
  handleRemoteOperation,
  MemorySegmentStore,
  type PgExecutor,
  type PgQueryable,
  PostgresServerStorage,
  RemoteOperationRegistry,
  registerRemoteQuery,
  type ServerSchema,
  type SyncServerConfig,
  seedMutations,
} from "@syncular/server";
import { SQL } from "bun";
import {
  agentMemoryFamilySubscription,
  agentMemoryOwnSubscription,
  schema as generatedSchema,
  kgGraphSubscription,
  kgHistorySubscription,
  kgProposalsSubscription,
  kgReceiptsSubscription,
  kgReviewerSubscription,
} from "../syncular/syncular.generated.ts";
import { sessionPageQuery } from "../syncular/syncular.queries.ts";

const schema = generatedSchema as unknown as ServerSchema;
const RUN = crypto.randomUUID().replaceAll("-", "");
const PARTITION = `live-check-${RUN}`;
const ACTOR = `person-${RUN}`;
const CLIENT = `device-${RUN}`;
const SESSION = `${CLIENT}.1`;
const PAGE = `${SESSION}/2026-10`;
const OTHER_PAGE = `${CLIENT}.2/2026-10`;
const FIRST_PAGE_CURSOR = { beforeMs: 9007199254740991n, beforeId: "" };
// The agent memory fixture: an agent, a peer in its family, and an agent of
// another family. The service actor writes all three rows.
const SERVICE = `service-${RUN}`;
const AGENT = `agent-${RUN}`;
const PEER = `peer-${RUN}`;
const STRANGER = `stranger-${RUN}`;
const FAMILY = `family-${RUN}`;
const OTHER_FAMILY = `other-family-${RUN}`;
// The graph fixture: two graphs, and receipts of two clients of one actor.
// Client scopes follow the contract's `<a>:<actor><c>:<client>` byte lengths.
const GRAPH = `graph-${RUN}`;
const OTHER_GRAPH = `other-graph-${RUN}`;
// A delegation chain one graph's event carries; the other graph's has none.
const ORIGIN_CHAIN = [
  { session: `${CLIENT}.1`, actor: ACTOR },
  { session: `${CLIENT}.2`, actor: AGENT, context: "01JD000000000000000000000C" },
];
const clientScope = (actor: string, client: string) =>
  `${Buffer.byteLength(actor)}:${actor}${Buffer.byteLength(client)}:${client}`;
const OWN_RECEIPTS = clientScope(ACTOR, CLIENT);
const OTHER_RECEIPTS = clientScope(ACTOR, `${CLIENT}-2`);
const OTHER_PROPOSER = `other-person-${RUN}`;
const CONVERSATION_SCOPES = {
  dir: [PARTITION],
  session: [SESSION],
  member: [ACTOR],
  page: [PAGE],
  trace: [PAGE],
  actor: [ACTOR],
  agent: [AGENT],
  family: [FAMILY],
};

function fail(message: string): never {
  console.error(`check-syncular-live: ${message}`);
  process.exit(1);
}

/** Bun.SQL as syncular's PgExecutor. */
function executor(sql: SQL): PgExecutor {
  const over = (handle: { unsafe(text: string, values: unknown[]): PromiseLike<unknown> }) => ({
    async query<Row>(text: string, params?: readonly unknown[]) {
      const rows = (await handle.unsafe(text, params ? [...params] : [])) as Row[];
      return { rows, rowCount: rows.length };
    },
  });
  return {
    query: over(sql).query,
    transaction: <T>(fn: (client: PgQueryable) => Promise<T>) =>
      sql.begin((tx) => fn(over(tx))) as Promise<T>,
    close: () => sql.end(),
  };
}

function config(sql: SQL): SyncServerConfig {
  return {
    schema,
    storage: new PostgresServerStorage(executor(sql)),
    segments: new MemorySegmentStore(),
    resolveScopes: ({ actorId }) =>
      actorId === SERVICE
        ? {
            agent: [AGENT, PEER, STRANGER],
            family: [FAMILY, OTHER_FAMILY],
            kg_graph: [GRAPH, OTHER_GRAPH],
            kg_history: [GRAPH, OTHER_GRAPH],
            kg_client: [OWN_RECEIPTS, OTHER_RECEIPTS],
            kg_proposal: [ACTOR, OTHER_PROPOSER],
            kg_reviewer: [ACTOR, OTHER_PROPOSER],
          }
        : { session: [SESSION], member: [ACTOR], page: [PAGE], trace: [PAGE], actor: [ACTOR] },
  };
}

/** One server start: the storage's own tables, then the contract's. */
async function start(sql: SQL): Promise<SyncServerConfig> {
  const server = config(sql);
  await (server.storage as PostgresServerStorage).migrate();
  await ensureSyncServerReady(server);
  return server;
}

/** What a start may change: relations, columns, indexes and the marker. */
async function catalog(sql: SQL, schemaName: string): Promise<string> {
  const relations = await sql`
    SELECT c.relname, c.relkind, c.xmin::text AS xmin
      FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
     WHERE n.nspname = ${schemaName} AND c.relkind IN ('r', 'i')
     ORDER BY c.relname`;
  const columns = await sql`
    SELECT table_name, column_name, data_type, is_nullable, ordinal_position
      FROM information_schema.columns
     WHERE table_schema = ${schemaName}
     ORDER BY table_name, ordinal_position`;
  const indexes = await sql`
    SELECT indexname, indexdef FROM pg_indexes
     WHERE schemaname = ${schemaName} ORDER BY indexname`;
  const marker = await sql`SELECT schema_version, layouts FROM sync_schema_meta WHERE id = 1`;
  return JSON.stringify({ relations, columns, indexes, marker });
}

async function runSessionPage(
  server: SyncServerConfig,
  registry: RemoteOperationRegistry,
  params: Record<string, unknown>,
) {
  const bytes = await handleRemoteOperation(
    encodeRemoteOperationRequest({
      revision: 1,
      kind: "query",
      clientId: CLIENT,
      operationId: sessionPageQuery.id,
      params,
    }),
    { ...server, actorId: ACTOR, partition: PARTITION },
    registry,
  );
  return decodeRemoteOperationResponse(bytes);
}

/** The contract as the server compiles it, for its own unit matching. */
const compiled = compileSchema(schema);

/** The rows of `table` a unit receives, through the server's own matching: the
 * server decides which tables the unit covers (`coveredTables`, SPEC §4.1: every
 * table that declares all of its variables) and each one's effective scopes; a
 * table the unit does not cover receives none. */
async function rowsFor(
  server: SyncServerConfig,
  table: string,
  unit: Record<string, string>,
  allowed: ScopeMap,
): Promise<string[]> {
  if (!compiled.tables.has(table)) fail(`no table ${table} in the contract`);
  const covered = coveredTables(compiled, unit).find((candidate) => candidate.name === table);
  if (covered === undefined) return [];
  const requested: ScopeMap = Object.fromEntries(
    Object.entries(unit).map(([variable, value]) => [variable, [value]]),
  );
  const outcome = computeEffective(covered.declaredVariables, requested, { ok: true, allowed });
  if (outcome.status !== "active") return [];
  const rows = await server.storage.scanRows(PARTITION, {
    table,
    scopeFilter: outcome.effective,
    afterRowId: null,
    limit: 100,
  });
  return rows.map((row) => row.rowId).sort();
}

/** One graph's worth of every graph table, written in one commit; its event
 * carries `originChain` as `origin_chain` when given, and no chain otherwise. */
function graphRows(graph: string, now: number, originChain?: unknown) {
  const id = (table: string) => `${table}-${graph}`;
  const stamp = { graph, author_actor: SERVICE, author_client: SERVICE };
  const event = id("event");
  const made = { created_event_id: event, updated_event_id: event };
  const rows: Record<string, Record<string, unknown>> = {
    kg_events: {
      graph_seq: "1",
      descriptor: "graph.apply",
      request_id: id("request"),
      request_digest: "0".repeat(64),
      actor_id: ACTOR,
      client_id: CLIENT,
      origin_class: "human",
      ...(originChain === undefined ? {} : { origin_chain: JSON.stringify(originChain) }),
      recorded_at_ms: now,
      op_count: 1,
      delta_digest: "0".repeat(64),
    },
    kg_event_ops: {
      event_id: event,
      ordinal: 0,
      entity_type: "node",
      entity_id: id("node"),
      operation: "create",
      after_revision: "1",
      after_value: "{}",
    },
    kg_head: { graph_seq: "1", event_id: event },
    kg_nodes: {
      kind: "Concept",
      title: "live check",
      properties: "{}",
      lifecycle: "active",
      revision: "1",
      lifecycle_revision: "1",
      ...made,
    },
    kg_edges: {
      from_id: id("node"),
      to_id: id("node"),
      type: "sources",
      properties: "{}",
      lifecycle: "active",
      revision: "1",
      ...made,
    },
    kg_tags: { text: "live-check", revision: "1", ...made },
    kg_node_tags: { node_id: id("node"), tag_id: id("tag"), created_event_id: event },
    kg_contents: {
      owner_node_id: id("node"),
      revision: "1",
      body: JSON.stringify({ inline_text: "live check" }),
      ...made,
    },
    kg_reviews: {
      target_event_id: event,
      target_delta_digest: "0".repeat(64),
      kind: "acknowledgement",
      reviewer_actor: ACTOR,
      revision: "1",
      created_event_id: event,
    },
  };
  const ids: Record<string, string> = {
    kg_events: event,
    kg_event_ops: `${event}/0`,
    kg_head: graph,
    kg_nodes: id("node"),
    kg_edges: id("edge"),
    kg_tags: id("tag"),
    kg_node_tags: id("node_tag"),
    kg_contents: id("content"),
    kg_reviews: id("review"),
  };
  return Object.entries(rows).map(([table, values]) => ({
    table,
    op: "upsert" as const,
    values: { id: ids[table], ...values, ...stamp },
  }));
}

/** One proposal revision of `proposer`'s, private to them. */
function proposalRow(proposer: string, now: number) {
  return {
    table: "kg_proposals",
    op: "upsert" as const,
    values: {
      id: `proposal-${proposer}/1`,
      graph: GRAPH,
      proposal_id: `proposal-${proposer}`,
      revision: "1",
      status: "open",
      digest: "0".repeat(64),
      change: JSON.stringify({ ops: [] }),
      reviewers: JSON.stringify([OTHER_PROPOSER]),
      proposer_actor: proposer,
      proposer_client: CLIENT,
      source_labels: "[]",
      created_at_ms: now,
      author_actor: SERVICE,
      author_client: SERVICE,
    },
  };
}

/** One reviewer's inbox row for `proposer`'s revision 1 (schema 16). */
function reviewerRow(proposer: string, reviewer: string, now: number) {
  return {
    table: "kg_proposal_reviewers",
    op: "upsert" as const,
    values: {
      id: `proposal-${proposer}/1/${reviewer}`,
      graph: GRAPH,
      reviewer_actor: reviewer,
      proposal_id: `proposal-${proposer}`,
      revision: "1",
      status: "open",
      proposer_actor: proposer,
      created_at_ms: now,
      op_count: 0,
      author_actor: SERVICE,
      author_client: SERVICE,
    },
  };
}

function receipt(scope: string, now: number) {
  return {
    table: "kg_receipts",
    op: "upsert" as const,
    values: {
      id: `graph.apply/request-${RUN}/${scope}`,
      client_scope: scope,
      descriptor: "graph.apply",
      request_id: `request-${RUN}`,
      request_digest: "0".repeat(64),
      outcome: "rejected",
      reason: "invalid_change",
      detail: "{}",
      recorded_at_ms: now,
      author_actor: SERVICE,
      author_client: SERVICE,
    },
  };
}

async function checkOne(url: string): Promise<void> {
  const sql = new SQL(url);
  const [{ schema_name: schemaName, role }] = await sql`
    SELECT current_schema() AS schema_name, current_user AS role`;
  if (schemaName === null || schemaName === "public") {
    fail(`${role}: search_path must name the role's own schema, got ${schemaName}`);
  }
  const [{ count: before }] = await sql`
    SELECT count(*)::int AS count FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
     WHERE n.nspname = ${schemaName}`;
  if (before !== 0) fail(`${role}: ${schemaName} holds ${before} relations; use a fresh schema`);
  const contract = schema.tables.map((table) => table.name);

  const first = await start(sql);
  const placed = await sql`
    SELECT table_schema, table_name FROM information_schema.tables
     WHERE table_name IN ${sql(contract)}`;
  const inOwn = placed.filter((row: { table_schema: string }) => row.table_schema === schemaName);
  const inPublic = placed.filter((row: { table_schema: string }) => row.table_schema === "public");
  if (inOwn.length !== contract.length) {
    fail(`${role}: ${inOwn.length} of ${contract.length} contract tables in ${schemaName}`);
  }
  if (inPublic.length !== 0) fail(`${role}: contract tables in public: ${inPublic.length}`);
  const afterFirst = await catalog(sql, schemaName);

  await start(sql);
  const afterSecond = await catalog(sql, schemaName);
  if (afterSecond !== afterFirst) fail(`${role}: the second start changed the catalog`);

  const now = 1792454400000; // 2026-10-20T00:00:00Z
  const authored = { author_actor: ACTOR, author_client: CLIENT };
  const messageIds = [0, 1, 2].map((n) => `message-${RUN}-${n}`);
  await seedMutations(
    first,
    { partition: PARTITION, actorId: ACTOR, clientId: CLIENT, commitId: `messages-${RUN}` },
    [
      {
        table: "sessions",
        op: "upsert",
        values: {
          id: SESSION,
          title: "live check",
          status: "open",
          agent_actor: AGENT,
          created_by_actor: ACTOR,
          created_by_client: CLIENT,
          invite: "[]",
          archived: true,
          created_at_ms: now,
          last_activity_ms: now + 2,
          ...authored,
        },
      },
      ...messageIds.map((id, n) => ({
        table: "messages",
        op: "upsert" as const,
        values: {
          id,
          session_id: SESSION,
          page_key: PAGE,
          role: "person",
          body: `message ${n}`,
          created_at_ms: now + n,
          ...authored,
        },
      })),
    ],
  );
  const memory = (id: string, agent: string, family: string) => ({
    table: "agent_memory",
    op: "upsert" as const,
    values: {
      id,
      agent_actor: agent,
      family,
      kind: "journal",
      text: `${agent} wrote this`,
      created_at_ms: now,
      author_actor: SERVICE,
      author_client: SERVICE,
    },
  });
  const ownRow = `memory-${RUN}-own`;
  const peerRow = `memory-${RUN}-peer`;
  const strangerRow = `memory-${RUN}-stranger`;
  await seedMutations(
    first,
    { partition: PARTITION, actorId: SERVICE, clientId: SERVICE, commitId: `memory-${RUN}` },
    [
      memory(ownRow, AGENT, FAMILY),
      memory(peerRow, PEER, FAMILY),
      memory(strangerRow, STRANGER, OTHER_FAMILY),
    ],
  );
  const [{ count: commits }] = await sql`
    SELECT count(*)::int AS count FROM sync_commits WHERE partition = ${PARTITION}`;
  if (commits !== 2) fail(`${role}: ${commits} commits in this run's partition, expected 2`);

  const registry = new RemoteOperationRegistry([
    registerRemoteQuery(sessionPageQuery, { maxRows: 10_000, auth: { access: "scoped" } }),
  ]);
  const page1 = await runSessionPage(first, registry, {
    pageKey: PAGE,
    ...FIRST_PAGE_CURSOR,
    pageSize: 2n,
  });
  if (page1.kind !== "query") fail(`${role}: sessionPage failed: ${JSON.stringify(page1)}`);
  const ids1 = page1.rows.map((row) => row.id);
  if (JSON.stringify(ids1) !== JSON.stringify([messageIds[2], messageIds[1]])) {
    fail(`${role}: first page ${JSON.stringify(ids1)}`);
  }
  const last = page1.rows[1] as { created_at_ms: number; id: string };
  const page2 = await runSessionPage(first, registry, {
    pageKey: PAGE,
    beforeMs: BigInt(last.created_at_ms),
    beforeId: last.id,
    pageSize: 2n,
  });
  if (page2.kind !== "query") fail(`${role}: sessionPage failed: ${JSON.stringify(page2)}`);
  const ids2 = page2.rows.map((row) => row.id);
  if (JSON.stringify(ids2) !== JSON.stringify([messageIds[0]])) {
    fail(`${role}: second page ${JSON.stringify(ids2)}`);
  }
  const outside = await runSessionPage(first, registry, {
    pageKey: OTHER_PAGE,
    ...FIRST_PAGE_CURSOR,
    pageSize: 2n,
  });
  if (outside.kind !== "error" || outside.code !== "operation.forbidden") {
    fail(`${role}: a page outside the actor's scopes answered ${JSON.stringify(outside)}`);
  }

  // What resolveScopes grants an agent instance: itself and its own family.
  const instance = { agent: [AGENT], family: [FAMILY] };
  const own = await rowsFor(
    first,
    "agent_memory",
    agentMemoryOwnSubscription.scopes({ agentActor: AGENT }),
    instance,
  );
  const family = await rowsFor(
    first,
    "agent_memory",
    agentMemoryFamilySubscription.scopes({ family: FAMILY }),
    instance,
  );
  const foreign = await rowsFor(
    first,
    "agent_memory",
    agentMemoryFamilySubscription.scopes({ family: OTHER_FAMILY }),
    instance,
  );
  if (JSON.stringify(own) !== JSON.stringify([ownRow])) {
    fail(`${role}: own memory subscription received ${JSON.stringify(own)}`);
  }
  if (JSON.stringify(family) !== JSON.stringify([ownRow, peerRow].sort())) {
    fail(`${role}: family memory subscription received ${JSON.stringify(family)}`);
  }
  if (foreign.length !== 0) {
    fail(`${role}: another family's memory reached the agent: ${JSON.stringify(foreign)}`);
  }

  // The graph: two graphs and two clients' receipts, then each subscription
  // template under what a graph reader, a reader of the other graph, a
  // conversation-only caller and each client hold.
  await seedMutations(
    first,
    { partition: PARTITION, actorId: SERVICE, clientId: SERVICE, commitId: `graph-${RUN}` },
    graphRows(GRAPH, now, ORIGIN_CHAIN),
  );
  await seedMutations(
    first,
    { partition: PARTITION, actorId: SERVICE, clientId: SERVICE, commitId: `other-graph-${RUN}` },
    graphRows(OTHER_GRAPH, now),
  );
  await seedMutations(
    first,
    { partition: PARTITION, actorId: SERVICE, clientId: SERVICE, commitId: `receipts-${RUN}` },
    [receipt(OWN_RECEIPTS, now), receipt(OTHER_RECEIPTS, now)],
  );
  await seedMutations(
    first,
    { partition: PARTITION, actorId: SERVICE, clientId: SERVICE, commitId: `proposals-${RUN}` },
    [
      proposalRow(ACTOR, now),
      proposalRow(OTHER_PROPOSER, now),
      reviewerRow(OTHER_PROPOSER, ACTOR, now),
      reviewerRow(ACTOR, OTHER_PROPOSER, now),
    ],
  );
  // Schema 9: the state under `kg_graph`, the ledger (head included) under
  // `kg_history`; one unit of each per graph.
  const state = ["kg_nodes", "kg_edges", "kg_tags", "kg_node_tags", "kg_contents"];
  const ledger = ["kg_events", "kg_event_ops", "kg_head", "kg_reviews"];
  const units = [
    { tables: state, variable: "kg_graph", unit: kgGraphSubscription.scopes({ database: GRAPH }) },
    {
      tables: ledger,
      variable: "kg_history",
      unit: kgHistorySubscription.scopes({ database: GRAPH }),
    },
  ];
  const graphReader = { kg_graph: [GRAPH], kg_history: [GRAPH] };
  for (const { tables, variable, unit } of units) {
    for (const table of tables) {
      const reader = await rowsFor(first, table, unit, graphReader);
      const otherReader = await rowsFor(first, table, unit, { [variable]: [OTHER_GRAPH] });
      const conversationOnly = await rowsFor(first, table, unit, CONVERSATION_SCOPES);
      if (reader.length !== 1 || !reader[0]?.includes(GRAPH) || reader[0]?.includes(OTHER_GRAPH)) {
        fail(`${role}: ${table} for its graph's reader received ${JSON.stringify(reader)}`);
      }
      if (otherReader.length !== 0 || conversationOnly.length !== 0) {
        fail(
          `${role}: ${table} reached a caller without its graph: ` +
            `${JSON.stringify({ otherReader, conversationOnly })}`,
        );
      }
    }
  }
  // The state unit holds no ledger row and the ledger unit no state row, even
  // for a reader granted both.
  for (const { tables, unit } of units) {
    for (const table of [...state, ...ledger].filter((name) => !tables.includes(name))) {
      const crossed = await rowsFor(first, table, unit, graphReader);
      if (crossed.length !== 0) {
        fail(`${role}: ${table} reached the other graph unit: ${JSON.stringify(crossed)}`);
      }
    }
  }
  const ownReceipts = await rowsFor(
    first,
    "kg_receipts",
    kgReceiptsSubscription.scopes({ clientScope: OWN_RECEIPTS }),
    { kg_client: [OWN_RECEIPTS], kg_graph: [GRAPH, OTHER_GRAPH] },
  );
  const otherClients = await rowsFor(
    first,
    "kg_receipts",
    kgReceiptsSubscription.scopes({ clientScope: OTHER_RECEIPTS }),
    { kg_client: [OWN_RECEIPTS], kg_graph: [GRAPH, OTHER_GRAPH] },
  );
  if (
    JSON.stringify(ownReceipts) !== JSON.stringify([`graph.apply/request-${RUN}/${OWN_RECEIPTS}`])
  ) {
    fail(`${role}: own receipts received ${JSON.stringify(ownReceipts)}`);
  }
  if (otherClients.length !== 0) {
    fail(`${role}: another client's receipt reached this one: ${JSON.stringify(otherClients)}`);
  }
  const ownProposals = await rowsFor(
    first,
    "kg_proposals",
    kgProposalsSubscription.scopes({ actorId: ACTOR }),
    { kg_proposal: [ACTOR], kg_graph: [GRAPH] },
  );
  const otherProposals = await rowsFor(
    first,
    "kg_proposals",
    kgProposalsSubscription.scopes({ actorId: OTHER_PROPOSER }),
    { kg_proposal: [ACTOR], kg_graph: [GRAPH] },
  );
  const readerProposals = await rowsFor(
    first,
    "kg_proposals",
    kgProposalsSubscription.scopes({ actorId: ACTOR }),
    { kg_graph: [GRAPH, OTHER_GRAPH], kg_client: [OWN_RECEIPTS] },
  );
  if (JSON.stringify(ownProposals) !== JSON.stringify([`proposal-${ACTOR}/1`])) {
    fail(`${role}: own proposals received ${JSON.stringify(ownProposals)}`);
  }
  if (otherProposals.length !== 0 || readerProposals.length !== 0) {
    fail(
      `${role}: a proposal reached another actor or a graph reader: ` +
        `${JSON.stringify({ otherProposals, readerProposals })}`,
    );
  }
  const ownInbox = await rowsFor(
    first,
    "kg_proposal_reviewers",
    kgReviewerSubscription.scopes({ actorId: ACTOR }),
    { kg_reviewer: [ACTOR], kg_graph: [GRAPH] },
  );
  const otherInbox = await rowsFor(
    first,
    "kg_proposal_reviewers",
    kgReviewerSubscription.scopes({ actorId: OTHER_PROPOSER }),
    { kg_reviewer: [ACTOR], kg_graph: [GRAPH] },
  );
  const proposerInbox = await rowsFor(
    first,
    "kg_proposal_reviewers",
    kgProposalsSubscription.scopes({ actorId: ACTOR }),
    { kg_proposal: [ACTOR], kg_graph: [GRAPH, OTHER_GRAPH], kg_history: [GRAPH] },
  );
  if (JSON.stringify(ownInbox) !== JSON.stringify([`proposal-${OTHER_PROPOSER}/1/${ACTOR}`])) {
    fail(`${role}: own inbox received ${JSON.stringify(ownInbox)}`);
  }
  if (otherInbox.length !== 0 || proposerInbox.length !== 0) {
    fail(
      `${role}: an inbox row reached another reviewer, a proposer or a graph reader: ` +
        `${JSON.stringify({ otherInbox, proposerInbox })}`,
    );
  }
  // `kg_events.origin_chain` (schema 6): a nullable JSON column that keeps a
  // delegation chain as written and stays null on an event without one.
  const [chainColumn] = await sql`
    SELECT data_type, is_nullable FROM information_schema.columns
     WHERE table_schema = ${schemaName} AND table_name = 'kg_events'
       AND column_name = 'origin_chain'`;
  if (chainColumn?.is_nullable !== "YES" || !/json/.test(chainColumn.data_type)) {
    fail(`${role}: kg_events.origin_chain is ${JSON.stringify(chainColumn ?? null)}`);
  }
  const chains = await sql`
    SELECT graph, origin_chain FROM kg_events WHERE graph IN ${sql([GRAPH, OTHER_GRAPH])}`;
  const chainOf = (graph: string) => {
    const stored = chains.find((row: { graph: string }) => row.graph === graph)?.origin_chain;
    return typeof stored === "string" ? JSON.parse(stored) : stored;
  };
  // Object member order is not kept: from Syncular 0.97 a JSON column comes back with its
  // members in key order, so the chain is compared by value.
  const sorted = (value: unknown): unknown =>
    Array.isArray(value)
      ? value.map(sorted)
      : value !== null && typeof value === "object"
        ? Object.fromEntries(
            Object.entries(value)
              .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
              .map(([key, member]) => [key, sorted(member)]),
          )
        : value;
  if (JSON.stringify(sorted(chainOf(GRAPH))) !== JSON.stringify(sorted(ORIGIN_CHAIN))) {
    fail(`${role}: a written origin_chain came back as ${JSON.stringify(chainOf(GRAPH))}`);
  }
  if (chainOf(OTHER_GRAPH) !== null || chains.length !== 2) {
    fail(`${role}: an event without a chain holds ${JSON.stringify(chainOf(OTHER_GRAPH))}`);
  }

  await sql.end();
  console.log(
    `${role} → ${schemaName}: empty before, ${contract.length} tables there and none in public, ` +
      `second start a no-op, this run's commits ${commits}, sessionPage paged ` +
      `${ids1.length}+${ids2.length} fresh rows, foreign page refused, memory: own ${own.length}, ` +
      `family ${family.length} (with the peer), other family ${foreign.length}, graph: ` +
      `${state.length} state and ${ledger.length} ledger tables one graph each, none across ` +
      `units, none without a graph scope, ` +
      `receipts own ${ownReceipts.length} other client ${otherClients.length}, ` +
      `proposals own ${ownProposals.length} other actor ${otherProposals.length} ` +
      `graph reader ${readerProposals.length}, ` +
      `inbox own ${ownInbox.length} other reviewer ${otherInbox.length} ` +
      `proposer or reader ${proposerInbox.length}, ` +
      `origin_chain ${chainColumn.data_type} nullable, written chain kept, absent chain null`,
  );
}

const urls = (process.env.KEEPER_SYNC_TEST_PG_URL ?? "").split(/\s+/).filter(Boolean);
if (urls.length === 0) fail("KEEPER_SYNC_TEST_PG_URL is not set");
for (const url of urls) await checkOne(url);
