// A real keeper-hq for `undo_burst_live.rs`: its server from a checkout, on a throwaway Postgres 18
// and store, with one domain, people and paired devices. It prints nothing secret; the fixture file
// (0600) holds the tokens of this run. It ends, and removes what it made, when its stdin closes.
//
//   eval "$(bash $HQ/e2e/bin/local-services.sh env)"
//   HQ=<keeper-hq checkout> bun serve.ts <fixture.json>
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const hq = process.env.HQ ?? "";
const [fixture] = process.argv.slice(2);
const adminUrl = process.env.E2E_PG_ADMIN_URL ?? "";
if (hq === "" || fixture === undefined || adminUrl === "")
  throw new Error("HQ, E2E_PG_ADMIN_URL and a fixture file are needed");
const lib = (name: string) => import(join(hq, "e2e/lib", name));
const { provision, teardown } = await lib("postgres.ts");
const { Server, Workdir } = await lib("processes.ts");
const { changeMap, grantOnMap } = await lib("map.ts");
const { storeOrigin } = await lib("store.ts");
const { pair, ulid } = await lib("drive-write-fixture.ts");
const { RawClient } = await lib("raw.ts");
const profile = JSON.parse(readFileSync(join(hq, "contract/syncular/okf-profile.json"), "utf8"));

const DOMAIN = "tgdrive";
const people = { ann: "owner", ben: "owner", eve: "editor", rob: "reader", sam: "owner" };
const work = new Workdir();
const operator = work.token("operator");
const profiler = work.token("profiler");
const ROOT = ulid();
const credentials = work.write(
  "credentials.json",
  JSON.stringify({
    people: Object.keys(people).map((actorId) => ({ actorId, databases: [DOMAIN], agents: [] })),
    agents: [],
    instances: [],
    tools: [
      {
        actorId: "profile",
        clientId: "profile.run1",
        tool: "okf-profile",
        sha256: profiler.sha256,
        databases: [DOMAIN],
      },
    ],
  }),
);
const layout = await provision(adminUrl, true, [], { preMigrated: true });
let server: { url: string; stop(): Promise<void> } | undefined;
let control: { port?: number; stop(force?: boolean): void } | undefined;
const sql = new Bun.SQL({ url: layout.adminUrl, max: 1 });

/** The domain's graph declares the profile's names, as the profile tool has it: the mark is one. */
async function declareNames(url: string, person: { token: string; client: string }) {
  const of = (token: string, clientId: string) =>
    new RawClient({ server: url, db: DOMAIN, token, clientId });
  const node = (kind: string, title: string, properties: unknown, id = ulid()) => ({
    op: "create_node",
    id,
    kind,
    title,
    description: null,
    properties,
  });
  const apply = async (
    client: InstanceType<typeof RawClient>,
    ops: unknown[],
    context: unknown,
  ) => {
    const id = ulid();
    const params = { version: 1, request_id: id, context_id: context, payload: { ops } };
    const answer = await client.command("graph.apply", params, id);
    if (answer.status !== "applied") throw new Error(`the names: ${JSON.stringify(answer)}`);
  };
  await apply(of(person.token, person.client), [node("Collection", "root", {}, ROOT)], null);
  const tool = of(profiler.token, "profile.run1");
  const opened = await tool.query("hq.tool.open_run", { version: 1 });
  const context = opened.rows?.[0]?.context;
  await tool.query("graph.admit_read", { version: 1, context, domain: DOMAIN });
  const names = profile.names.map((n: Record<string, unknown>) =>
    node("Vocabulary", String(n.name), {
      $definition: {
        defines: n.name,
        of: n.of,
        status: "active",
        schema: {
          meaning: n.meaning,
          profile: profile.namespace,
          version: profile.version,
          ...("on" in n ? { on: n.on } : {}),
          ...("from" in n ? { from: n.from, to: n.to } : {}),
        },
      },
    }),
  );
  const map = Object.fromEntries(names.map((n: { title: string; id: string }) => [n.title, n.id]));
  const mark = {
    op: "update_node",
    id: ROOT,
    expected_revision: "1",
    set_properties: { "okf:profile_version": profile.version, "okf:profile_nodes": map },
  };
  await apply(tool, [...names, mark], context);
}
try {
  server = await Server.start(layout, work, credentials, {
    KEEPER_HQ_OPERATOR_TOKEN_SHA256: operator.sha256,
    KEEPER_HQ_ADMIN_SOURCE_CIDRS: "127.0.0.1/32,::1/128",
    KEEPER_HQ_BLOB_ORIGIN_TGDRIVE: storeOrigin(),
  });
  await grantOnMap(server, operator.token, [
    ...Object.entries(people).map(([actorId, role]) => ({ actorId, domain: DOMAIN, role })),
    {
      actorId: "profile",
      domain: DOMAIN,
      capability: {
        classes: ["read", "vocabulary", "content"],
        allowedKinds: ["Collection"],
        collectionRoots: [ROOT],
        guidanceRoots: [],
        profile: true,
      },
    },
  ]);
  const devices: Record<string, unknown> = {};
  // `old` did the burst; `new` is another device of the same person and undoes it.
  for (const [name, actor] of [
    ["laptop", "ann"],
    ["old", "ann"],
    ["new", "ann"],
    ["ben", "ben"],
    ["eve", "eve"],
    ["rob", "rob"],
    ["sam", "sam"],
  ]) {
    const made = await pair(server, work, operator.token, actor, name, "e2e");
    devices[name as string] = { actor, client: made.clientId, token: made.token };
  }
  await declareNames(server?.url ?? "", devices.laptop as { token: string; client: string });
  // What only time does on a real server: an old content is removed, as its ledger has it then.
  control = Bun.serve({
    port: 0,
    hostname: "127.0.0.1",
    async fetch(request) {
      const asked = new URL(request.url).searchParams;
      const reader = asked.get("reader");
      if (reader !== null) {
        const command = { op: "set_membership", domain: DOMAIN, actor_id: reader, role: "reader" };
        await changeMap(server as { url: string }, operator.token, command);
        return new Response("a reader");
      }
      const id = asked.get("gone") ?? "";
      const [held] = await sql.unsafe(
        `DELETE FROM ${DOMAIN}.files_objects WHERE content_id = $1 RETURNING size`,
        [id],
      );
      if (held === undefined) return new Response("no such content", { status: 404 });
      await sql.unsafe(
        `INSERT INTO ${DOMAIN}.files_removals (content_id, size, removed_at_ms) VALUES ($1, $2, $3)`,
        [id, held.size, Date.now()],
      );
      return new Response("gone");
    },
  });
  writeFileSync(
    fixture,
    JSON.stringify({
      url: server?.url,
      control: `127.0.0.1:${control.port}`,
      domain: DOMAIN,
      devices,
    }),
    { mode: 0o600 },
  );
  console.log("ready");
  for await (const _ of Bun.stdin.stream()) {
    // Until it closes.
  }
} finally {
  control?.stop(true);
  await sql.end();
  await server?.stop();
  await teardown(adminUrl);
}
process.exit(0);
