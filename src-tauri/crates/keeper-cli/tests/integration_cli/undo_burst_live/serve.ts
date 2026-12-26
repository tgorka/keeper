// A real keeper-hq for `undo_burst_live.rs`: its server from a checkout, on a throwaway Postgres 18
// and store, with one domain, people and paired devices. It prints nothing secret; the fixture file
// (0600) holds the tokens of this run. It ends, and removes what it made, when its stdin closes.
//
//   eval "$(bash $HQ/e2e/bin/local-services.sh env)"
//   HQ=<keeper-hq checkout> bun serve.ts <fixture.json>
import { writeFileSync } from "node:fs";
import { join } from "node:path";

const hq = process.env.HQ ?? "";
const [fixture] = process.argv.slice(2);
const adminUrl = process.env.E2E_PG_ADMIN_URL ?? "";
if (hq === "" || fixture === undefined || adminUrl === "") throw new Error("HQ, E2E_PG_ADMIN_URL and a fixture file are needed");
const lib = (name: string) => import(join(hq, "e2e/lib", name));
const { provision, teardown } = await lib("postgres.ts");
const { Server, Workdir } = await lib("processes.ts");
const { grantOnMap } = await lib("map.ts");
const { storeOrigin } = await lib("store.ts");
const { pair } = await lib("drive-write-fixture.ts");

const DOMAIN = "tgdrive";
const people = { ann: "owner", ben: "owner", eve: "editor", rob: "reader" };
const work = new Workdir();
const operator = work.token("operator");
const credentials = work.write(
  "credentials.json",
  JSON.stringify({
    people: Object.keys(people).map((actorId) => ({ actorId, databases: [DOMAIN], agents: [] })),
    agents: [],
    instances: [],
  }),
);
const layout = await provision(adminUrl, true, [], { preMigrated: true });
let server: { url: string; stop(): Promise<void> } | undefined;
try {
  server = await Server.start(layout, work, credentials, {
    KEEPER_HQ_OPERATOR_TOKEN_SHA256: operator.sha256,
    KEEPER_HQ_ADMIN_SOURCE_CIDRS: "127.0.0.1/32,::1/128",
    KEEPER_HQ_BLOB_ORIGIN_TGDRIVE: storeOrigin(),
  });
  await grantOnMap(
    server,
    operator.token,
    Object.entries(people).map(([actorId, role]) => ({ actorId, domain: DOMAIN, role })),
  );
  const devices: Record<string, unknown> = {};
  // `old` did the burst; `new` is another device of the same person and undoes it.
  for (const [name, actor] of [
    ["laptop", "ann"],
    ["old", "ann"],
    ["new", "ann"],
    ["ben", "ben"],
    ["eve", "eve"],
    ["rob", "rob"],
  ]) {
    const made = await pair(server, work, operator.token, actor, name, "e2e");
    devices[name as string] = { actor, client: made.clientId, token: made.token };
  }
  writeFileSync(fixture, JSON.stringify({ url: server?.url, domain: DOMAIN, devices }), { mode: 0o600 });
  console.log("ready");
  for await (const _ of Bun.stdin.stream()) {
    // Until it closes.
  }
} finally {
  await server?.stop();
  await teardown(adminUrl);
}
process.exit(0);
