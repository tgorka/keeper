# keeper-t3's probe

What keeper-t3's tests replay was recorded here, against a throwaway T3 Code server — never the
person's own. Everything runs in `sandbox.sh` (bubblewrap): no network but its own loopback, no
real home, its own process tree, and `stub-acp-agent.mjs` as the only agent, so no model, account
or live server is reachable. What the server prints is thrown away: it holds pairing codes.

`scripts/companion-e2e.sh` runs keeper's background service against the same server and agent in the
same sandbox, with a home of its own (`SANDBOX_HOME`).

## Re-record the fixtures for a new T3 version

    bun probe.ts --server /path/to/t3 [--port 3792]

`--server` is required: the T3 Code command to probe, outside `/home` (the sandbox hides it). It
takes about 90 s and exits 1 when a claim keeper relies on no longer holds (`claims.json` says
which). The exchanges land in `probe/fixtures/`; ids and tokens are fixed fakes. Before copying
them to `../tests/fixtures/`:

- read the claims that failed, and the protocol note they belong to;
- grep the new files for anything private — a person's name, a host, a path under a real home, an
  e-mail, a real port — and replace it;
- run `cargo nextest run -p keeper-t3` and `bun run check:secrets`.

`linked.ts` records what two servers linked to each other answer: keeper's second credential, `/mcp`, and the socket's word on a
machine that stands still, refuses the link or whose link ran out (`mcp-*`, `ws-linked-thread-*`, `claims-linked.json`):

    bun linked.ts --server /path/to/t3

## Two linked machines (AA/AD-11)

    probe/linked.sh --server /path/to/t3

runs the ignored `live_linked` test in the same sandbox: it starts `alder` and `birch` itself, links them, and shows birch's
conversations through keeper's module; then birch stands still, comes back, takes the link back, and the link runs out; then both
credentials are given back. Links are read once a minute, so it takes some three minutes.

## The live test (OKR-1)

    probe/live.sh --server /path/to/t3 [--port 3792]

It builds keeper-t3's test binary, starts a throwaway T3 with the stub agent inside the sandbox,
and runs the ignored `live::live_session`: connect, list, launch, message, follow until each run
ends, settle, archive, and revoke. The test runs only with `KEEPER_T3_LIVE=1`, a
`KEEPER_COMPANION_HOME` that is not `$HOME/.t3`, and a server not on the person's own port.
