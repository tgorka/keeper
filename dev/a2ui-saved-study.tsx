/**
 * keeper's bar at an agent's panel, with saved states, over invented data and no Rust (D-125): `bun run dev`,
 * then `/dev/a2ui-saved-study.html`. The panel strip, the slot, the bar and everything it opens are the app's
 * own; the store is `createMemoryA2uiTransport` and the drives are `createMemoryDrive`.
 *
 * - `place=slot` stands the panel in the journey's finder slot; `width` is the strip's in pixels.
 * - `drive=none|old|offline|unknown` is what no drive can be saved to for; `drive=group` holds a group's alone.
 * - `states=0` begins with nothing saved; `light` shows the day's theme.
 *
 * What a panel of another keeper or a damaged one looks like is among the kept states.
 */
import "@/index.css";
import "@/components/graph-journey/river.css";
import { ThemeProvider } from "next-themes";
import { createRoot } from "react-dom/client";
import { AgentSlot } from "@/components/graph-journey/agent-slot";
import { PanelStrip } from "@/components/layout/panel-strip";
import { Toaster } from "@/components/ui/sonner";
import { installCoreClient } from "@/lib/core";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import { createMemoryDrive, type MemoryDomain } from "@/lib/stores/a2ui/memory-drive";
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
installCoreClient(drive.client);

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
  return shell(command, args, options);
};
shellRegistryStore.setState({ registry: registry as ShellRegistryVm, failed: false });

const store = createMemoryA2uiTransport();
const at = (clock: string) => new Date(`2026-06-18T${clock}:00`).getTime();
const drawn = (state: Record<string, unknown>) =>
  store.agent.upsert(BIRDS_ID, {
    title: BIRDS_TITLE,
    components: BIRDS_COMPONENTS,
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

async function begin(): Promise<void> {
  if (params.get("states") !== "0") await history();
  else drawn(birds(2, 1, 8));
  store.setNow(at("07:52"));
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
Object.assign(window, { study: { store, drive, birds, draw: drawn } });
