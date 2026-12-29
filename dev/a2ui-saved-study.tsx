/**
 * keeper's bar at an agent's panel, with saved states, over invented data and no Rust (D-125): `bun run dev`,
 * then `/dev/a2ui-saved-study.html`. The panel strip, the slot, the bar and everything it opens are the app's
 * own; the store is `createMemoryA2uiTransport`, the drives are `createMemoryDrive` and the graph is `createMemoryGraph`.
 *
 * - `place=slot` stands the panel in the journey's finder slot; `width` is the strip's in pixels.
 * - `drive=none|old|offline|unknown` is what no drive can be saved to for; `drive=group` holds a group's alone.
 * - `states=0` begins with nothing saved; `light` shows the day's theme.
 * - `states=20` is a long list, on the own drive and on a group's; `big=2` gives each file that many MiB, to measure with,
 *   and `long` long names.
 *
 * - `nodes` draws a panel that names nodes of the drive's graph; `graph=refuse` is a graph that takes nothing.
 *
 * What a panel of another keeper or a damaged one looks like is among the kept states, and in the list of every
 * panel two that could not be kept.
 */
import "@/index.css";
import "@/components/graph-journey/river.css";
import { ThemeProvider } from "next-themes";
import { createRoot } from "react-dom/client";
import { KEEPER_GRAPH_CATALOG_ID } from "@/components/a2ui/graph-catalog-api";
import { AgentSlot } from "@/components/graph-journey/agent-slot";
import { PanelStrip } from "@/components/layout/panel-strip";
import { Toaster } from "@/components/ui/sonner";
import { installCoreClient } from "@/lib/core";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import {
  createMemoryDrive,
  MEMORY_SERVER,
  type MemoryDomain,
} from "@/lib/stores/a2ui/memory-drive";
import { createMemoryGraph, setPrincipalForTest } from "@/lib/stores/a2ui/memory-graph";
import { rememberPlace } from "@/lib/stores/a2ui/saved-places";
import { resetA2uiAppForTest, startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { JOURNEY_FINDER_AGENT_SLOT } from "@/lib/stores/a2ui-slots";
import { panelsStore } from "@/lib/stores/panels";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import registry from "../catalogue/shell-registry.json";
import {
  BIRDS_COMPONENTS,
  BIRDS_ID,
  BIRDS_TITLE,
  birds,
  HARBOR,
  MARSH,
} from "./a2ui-saved-fixture";

const params = new URLSearchParams(window.location.search);
const slot = params.get("place") === "slot" ? JOURNEY_FINDER_AGENT_SLOT : undefined;
const how = params.get("drive") ?? "ok";

const DRIVES: Record<string, readonly MemoryDomain[]> = {
  none: [],
  old: [{ ...HARBOR, saidOutside: undefined }],
  group: [MARSH],
  unknown: [{ ...HARBOR, readers: null }],
};
const drive = createMemoryDrive(DRIVES[how] ?? [HARBOR, MARSH]);
if (how === "none") drive.setState("notConnected");
if (how === "offline") drive.setState("offline");
const domainOfGraph = how === "group" ? MARSH.name : HARBOR.name;
const graph = createMemoryGraph(drive, domainOfGraph);
setPrincipalForTest("wren");
if (params.get("graph") === "refuse") graph.setMood("refuse");
installCoreClient(graph.client);

// The shell's reads beside the Core API: the drive's own, and the mock shell's for everything else.
type Invoke = (
  command: string,
  args?: Record<string, unknown>,
  options?: unknown,
) => Promise<unknown>;
const internals = (window as unknown as { __TAURI_INTERNALS__: { invoke: Invoke } })
  .__TAURI_INTERNALS__;
const shell = internals.invoke;
internals.invoke = async (command, args = {}, options) => {
  const [domain, entry] = [String(args.domain), String(args.entryId)];
  if (command === "files_readonly_roots") return drive.shell.filesReadonlyRoots();
  if (command === "files_readonly_get") return drive.shell.filesReadonlyGet(domain, entry);
  if (command === "files_readonly_text") return drive.shell.filesReadonlyText(domain, entry);
  if (command === "wire_settings_get") {
    const domains = [{ server: MEMORY_SERVER, domain: domainOfGraph, listed: true }];
    return { ...((await shell(command, args, options)) as object), domains };
  }
  return shell(command, args, options);
};
shellRegistryStore.setState({ registry: registry as ShellRegistryVm, failed: false });

const store = createMemoryA2uiTransport();
const at = (clock: string) => new Date(`2026-06-18T${clock}:00`).getTime();
const NAMED = ["Reed beds", "Tide tables, June", "The north hide and who has its key this week"];
const links = NAMED.map((title, n) => {
  const { id } = graph.add({ id: `01JQ0KF000000000000000000${n + 1}`, title });
  return `keeper://d/${domainOfGraph}/node/${id}`;
});
/** The fixture's drawing, with a list of nodes at its end where the page asks for one. */
const COMPONENTS = params.has("nodes")
  ? [
      ...BIRDS_COMPONENTS.map((one) =>
        one.id === "root" ? { ...one, children: [...(one.children as string[]), "named"] } : one,
      ),
      { id: "named", component: "NodeList", nodes: links },
    ]
  : BIRDS_COMPONENTS;
const drawn = (state: Record<string, unknown>) =>
  store.agent.upsert(BIRDS_ID, {
    title: BIRDS_TITLE,
    components: COMPONENTS,
    ...(params.has("nodes") && { catalogId: KEEPER_GRAPH_CATALOG_ID }),
    state,
    ...(slot && { slot }),
  });
const { call } = store.transport;

/** As a person did it earlier that morning: three saves on the drive and two restores. */
async function history(): Promise<void> {
  const saved = async (clock: string, name: string, state: Record<string, unknown>) => {
    store.setNow(at(clock));
    drawn(state);
    const { text } = await call("a2ui.state_export", { surface_id: BIRDS_ID });
    const path = `files/panels/Dawn-bird-count/2026-06-18-${clock.replace(":", "")}-${name}.panel.json`;
    drive.write("harbor", path, text);
    return text;
  };
  await saved("06:50", "At-sunrise", birds(2, 1, 8));
  const sweep = await saved("07:12", "First-sweep", birds(4, 2, 12));
  store.setNow(at("07:28"));
  await call("a2ui.surface_restore", { text: sweep, here: BIRDS_ID });
  await saved("07:35", "After-the-mist", birds(6, 3, 14));
  const newer = sweep.replace('"format": 1', '"format": 2');
  drive.write(
    "harbor",
    "files/panels/Dawn-bird-count/2026-06-18-0740-From-the-new-tablet.panel.json",
    newer,
  );
  store.setNow(at("07:48"));
  await call("a2ui.state_keep", { surface_id: BIRDS_ID });
  drawn(birds(7, 3, 16));
}

const LONG_NAMES = [
  "What-the-northern-hide-counted-between-low-tide-and-breakfast",
  "Rohrsängerbestandsaufnahmeprotokoll-vor-dem-ersten-Regen",
  "First-sweep",
];
const NAMES = ["At-sunrise", "First-sweep", "After-the-mist", "Low-tide", "Rain-over-the-reeds"];

/** `count` states of one morning, most on the own drive, some on a group's, three on this device. */
async function long(count: number): Promise<void> {
  const names = params.has("long") ? LONG_NAMES : NAMES;
  const mebibytes = Number(params.get("big")) || 0;
  const filler = Array.from({ length: mebibytes * 12_400 }, (_, n) => ({
    ring: `A${100_000 + n}`,
    wing: n % 90,
    seen: n % 7 === 0,
  }));
  for (let n = 0; n < count; n += 1) {
    const clock = `0${6 + Math.floor(n / 12)}:${String((n % 12) * 5).padStart(2, "0")}`;
    store.setNow(at(clock));
    drawn(birds(2 + Math.floor(n / 2), 1 + Math.floor(n / 3), 8 + n));
    if (n >= count - 3) {
      await call("a2ui.state_keep", { surface_id: BIRDS_ID });
      continue;
    }
    const { text } = await call("a2ui.state_export", { surface_id: BIRDS_ID });
    const file = JSON.parse(text) as { state: Record<string, unknown> };
    if (filler.length > 0)
      file.state.rings = filler.map((one, m) => (m === n ? { ...one, wing: -1 } : one));
    const name = `2026-06-18-${clock.replace(":", "")}-${names[n % names.length]}`;
    drive.write(
      n % 6 === 5 ? "marshwatch" : "harbor",
      `files/panels/Dawn-bird-count/${name}.panel.json`,
      filler.length > 0 ? `${JSON.stringify(file, null, 2)}\n` : text,
    );
  }
}

async function begin(): Promise<void> {
  const states = params.get("states");
  if (Number(states) > 0) {
    await rememberPlace({
      ...{ server: MEMORY_SERVER, domain: "marshwatch", drive: "marshwatch", label: "" },
      ...{ own: false, readers: [], writable: true, hasGraph: true },
    });
    await long(Number(states));
  } else if (states !== "0") await history();
  else drawn(birds(2, 1, 8));
  store.setNow(at("07:52"));
  store.saved.leave({
    surface_id: "tides",
    title: "Tide table",
    bytes: 36_400_000,
    why: "too_large",
  });
  store.saved.leave({ surface_id: "old", bytes: 41_000, why: "not_written" });
  resetA2uiAppForTest(store.transport);
  startA2uiSurfaces();
  if (slot === undefined) {
    panelsStore.getState().presentPanel({ kind: "a2ui", surfaceId: BIRDS_ID });
  }
}

const width = Number(params.get("width")) || undefined;
void begin().then(() => {
  const root = document.getElementById("root");
  if (root === null) return;
  createRoot(root).render(
    <ThemeProvider attribute="class" forcedTheme={params.has("light") ? "light" : "dark"}>
      {slot === undefined ? (
        <main className="flex h-screen bg-background text-foreground" style={{ width }}>
          <PanelStrip />
        </main>
      ) : (
        <main className="flex h-screen justify-end bg-background text-foreground">
          <aside
            className="journey-agent-slot overflow-y-auto border-l border-border bg-card"
            style={{ width: width ?? 380 }}
          >
            <AgentSlot slot={slot} resolver={{ resolve: async () => null }} />
          </aside>
        </main>
      )}
      <Toaster />
    </ThemeProvider>,
  );
});
// For the page's own pictures: what an agent, the drive or a clock does meanwhile.
Object.assign(window, { study: { store, drive, graph, birds, draw: drawn } });
