// Every tab's first reads (epic-daemon-pure-client S5): the commands the
// Notes, capture, Files, Sessions, Graph/River, Agents, Jobs and Settings
// surfaces issue when they open, through the same IPC the page uses. Each tab
// is said as `tab=<name> sha=<digest> json=<excerpt>`, so the test compares
// embedded mode with daemon mode on the same data directory. With `E2E.pair`
// the page first pairs with the agents server; with `E2E.seed` it gives the
// domain's drive this device's folder and the notes and sessions roles.
(async () => {
  const { invoke, say, wait } = e2e;
  await e2e.settled(60000);
  if (window.sessionStorage.getItem("e2e.tabs")) {
    return;
  }
  window.sessionStorage.setItem("e2e.tabs", "1");

  const answer = async (cmd, args) => {
    try {
      return { ok: await invoke(cmd, args) };
    } catch (error) {
      return { error };
    }
  };
  if (E2E.pair) {
    const paired = await answer("hq_pair_redeem", { code: E2E.pair });
    await say(`pair ${paired.error ? `refused ${JSON.stringify(paired.error)}` : "redeemed"}`);
  }
  if (E2E.seed) {
    const { domain, drive, folder, roles } = E2E.seed;
    // The paired domain arrives after the pairing: ask until its drive takes the folder.
    let set = { error: "not tried" };
    for (let attempt = 0; attempt < 60 && set.error; attempt += 1) {
      set = await answer("files_set_folder", { domain, drive, folder });
      if (set.error) await wait(1000);
    }
    await say(`seed folder ${set.error ? `refused ${JSON.stringify(set.error)}` : "set"}`);
    const seeded = await answer("files_set_roles", { domain, drive, roles });
    await say(`seed roles ${seeded.error ? `refused ${JSON.stringify(seeded.error)}` : "set"}`);
  }
  // What the window reads from keeperd (or its own Hq) settles after the page loads.
  await wait(E2E.settleMs ?? 0);

  // Volatile fields (clocks, ages) are not the tab's data.
  const volatile = /(AtMs|At|Ms|Ago|elapsed|updated|checked|since)$/;
  const canonical = (value) => {
    if (Array.isArray(value)) return value.map(canonical);
    if (value && typeof value === "object") {
      const out = {};
      for (const key of Object.keys(value).sort()) {
        if (!volatile.test(key)) out[key] = canonical(value[key]);
      }
      return out;
    }
    return value;
  };
  const digest = async (text) => {
    const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
    return [...new Uint8Array(bytes)]
      .slice(0, 8)
      .map((b) => b.toString(16).padStart(2, "0"))
      .join("");
  };
  const domain = E2E.seed?.domain ?? E2E.domain ?? "tgdrive";
  // The Core API's domain target: the server as the device paired with it.
  const target = { server: E2E.server ?? "http://127.0.0.1:9", domain };
  const query = (vaultId) => ({
    spaceTerms: true,
    sort: null,
    vaultIds: [vaultId],
    includePrivate: false,
    text: null,
    hideServiceFiles: false,
    tags: {},
    spaces: [],
    origin: null,
    flags: [],
    offset: 0,
    limit: 200,
  });
  const core = (operation, input) => answer("core_call", { operation, input });

  const tabs = {
    notes: async () => {
      const vaults = await answer("notes_vaults");
      const lists = [];
      for (const vault of vaults.ok ?? []) {
        lists.push(await answer("notes_list", { vaultId: vault.id, query: query(vault.id) }));
        lists.push(await answer("notes_tree", { vaultId: vault.id, relDir: "" }));
      }
      return { vaults, lists };
    },
    capture: async () => ({ draft: await answer("notes_capture_draft", { key: "draft" }) }),
    files: async () => ({
      overview: await answer("files_sync_overview"),
      readonly: await answer("files_readonly_roots"),
      drives: await core("files.drives", { target }),
    }),
    sessions: async () => {
      const roots = await answer("sessions_roots");
      const lists = [];
      for (const root of roots.ok ?? []) {
        lists.push(await answer("sessions_list", { rootId: root.id }));
      }
      return { roots, lists };
    },
    graph: async () => ({
      domains: await answer("graph_domains"),
      status: await core("graph.status", { target }),
      river: await core("graph.river", { target }),
    }),
    agents: async () => ({
      choices: await answer("agents_choices"),
      default: await answer("agents_default_get"),
      sessions: await core("sessions.list", { target }),
    }),
    jobs: async () => ({ jobs: await core("jobs.ls", { target }) }),
    settings: async () => ({
      account: await answer("account_state"),
      capabilities: await answer("capabilities"),
      domains: await core("app.domains", {}),
    }),
  };
  for (const [tab, read] of Object.entries(tabs)) {
    let value;
    try {
      value = await read();
    } catch (error) {
      value = { thrown: String(error) };
    }
    const json = JSON.stringify(canonical(value));
    await say(`tab=${tab} sha=${await digest(json)} json=${json.slice(0, 300)}`);
  }
  await say("tabs done");
})();
