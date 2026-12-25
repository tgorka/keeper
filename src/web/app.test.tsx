import { act, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { type CoreTransport, createCoreClient } from "@/lib/core/client";
import type { ModulesVm } from "@/lib/core/gen/operations";
import {
  createNativePortTransport,
  type NativePort,
  type NativeTimers,
  STABLE_MS,
} from "@/lib/core/native-transport";
import type { RegistryViewVm } from "@/lib/ipc/gen/RegistryViewVm";
import type { ShellRegistryVm } from "@/lib/ipc/gen/ShellRegistryVm";
import SHELL_REGISTRY_SNAPSHOT from "../../catalogue/shell-registry.json";
import { NO_WEB_VIEW_SENTENCE, OTHER_VERSION_SENTENCE, WebApp, type WebAppProps } from "./app";
import { createConnection } from "./connection";
import { WEB_VIEWS } from "./views";

// The River's own chunk (J2.2) is not what this page tests: a stand-in shows it was mounted.
vi.mock("@/components/graph-journey/river-view", () => ({
  default: () => <p>the river map</p>,
}));

const DIGEST = "built-digest";
const MODULE_DIGESTS: Readonly<Record<string, string>> = {
  app: "app-digest",
  graph: "graph-digest",
  companion: "companion-digest",
  rooms: "rooms-digest",
};
const OWN_VERSION = "0.13.1";

function view(id: string, module: string, web: boolean, icon = "graph") {
  return {
    id,
    module,
    title: `${id} view`,
    icon,
    component: id,
    documentArea: "none",
    condition: { capability: null, tier: null },
    web,
  } satisfies RegistryViewVm;
}

const REGISTRY: ShellRegistryVm = {
  views: [
    view("river", "graph", true),
    view("notes", "graph", false),
    view("drive", "drive", true),
  ],
  categories: [],
  panelKinds: [
    { id: "a2ui", module: "a2ui", fallbackName: "Agent surface", component: "a2ui" },
    { id: "note", module: "app", fallbackName: "Note", component: "note" },
  ],
  slots: [],
  commands: [],
};

const VIEWS = {
  river: () => <p>the river</p>,
  notes: () => <p>the notes</p>,
  drive: () => <p>the drive</p>,
};

/** keeper behind keeper-web-host, answering whatever the page posts. */
class Host implements NativePort {
  posted: Record<string, unknown>[] = [];
  private listeners: ((message: unknown) => void)[] = [];
  private drops: (() => void)[] = [];
  onMessage = { addListener: (l: (message: unknown) => void) => this.listeners.push(l) };
  onDisconnect = { addListener: (l: () => void) => this.drops.push(l) };

  constructor(
    private readonly keeper: {
      version: string;
      digest: string;
      /** Per-module digests returned by `app.version`; `MODULE_DIGESTS` unless set; `null` omits the field (older daemon). */
      moduleDigests?: Readonly<Record<string, string>> | null;
      /** What `app.modules` answers; `modules` unless set. */
      modules: unknown;
      refuse?: { code: string; message: string; retryable: boolean; reason: string };
      /** Answer `app.version` after `app.modules`. */
      versionLast?: boolean;
      /** Refuse `app.modules` only. */
      refuseModules?: { code: string; message: string; retryable: boolean; reason: string };
    },
  ) {
    queueMicrotask(() =>
      this.send({
        type: "hello",
        wire: "keeper.wire.v1",
        app_version: keeper.version,
        catalogue_digest: keeper.digest,
        max_line_bytes: 4194304,
        max_in_flight: 64,
      }),
    );
  }

  postMessage(message: unknown) {
    const frame = message as Record<string, unknown>;
    this.posted.push(frame);
    if (frame.type !== "call") {
      return;
    }
    const versionOutput =
      this.keeper.moduleDigests === null
        ? { version: this.keeper.version, build: "b", snapshot_digest: this.keeper.digest }
        : {
            version: this.keeper.version,
            build: "b",
            snapshot_digest: this.keeper.digest,
            module_digests: this.keeper.moduleDigests ?? MODULE_DIGESTS,
          };
    const output = frame.operation === "app.version" ? versionOutput : this.keeper.modules;
    const refuse =
      this.keeper.refuse ??
      (frame.operation === "app.modules" ? this.keeper.refuseModules : undefined);
    const later =
      this.keeper.versionLast === true && frame.operation === "app.version"
        ? (reply: () => void) => setTimeout(reply, 10)
        : queueMicrotask;
    later(() =>
      this.send(
        refuse === undefined
          ? { type: "reply", call_id: frame.call_id, output }
          : { type: "reply", call_id: frame.call_id, error: refuse },
      ),
    );
  }

  disconnect() {}

  send(message: unknown) {
    for (const listener of this.listeners) {
      listener(message);
    }
  }

  drop() {
    for (const drop of this.drops) {
      drop();
    }
  }
}

class Timers implements NativeTimers {
  waits: { callback: () => void; ms: number; live: boolean }[] = [];
  setTimeout(callback: () => void, ms: number) {
    const wait = { callback, ms, live: true };
    this.waits.push(wait);
    return wait;
  }
  clearTimeout(handle: unknown) {
    (handle as { live: boolean }).live = false;
  }
  /** Runs the waiting reconnect (not the stability window). */
  reconnect() {
    const wait = this.waits.find((w) => w.live && w.ms !== STABLE_MS);
    if (wait === undefined) {
      throw new Error("no reconnect is waiting");
    }
    wait.live = false;
    wait.callback();
  }
}

const READY: ModulesVm = {
  modules: [
    { id: "graph", state: "ready" },
    { id: "app", state: "ready" },
  ],
};

function mount(
  keepers: ConstructorParameters<typeof Host>[0][],
  page: { registry: ShellRegistryVm; views: WebAppProps["views"] } = {
    registry: REGISTRY,
    views: VIEWS,
  },
) {
  const hosts: Host[] = [];
  const timers = new Timers();
  const { connection, onState } = createConnection();
  const native = createNativePortTransport({
    connect: () => {
      const next = keepers[Math.min(hosts.length, keepers.length - 1)];
      if (next === undefined) {
        throw new Error("no keeper");
      }
      const host = new Host(next);
      hosts.push(host);
      return host;
    },
    timers,
    onState,
  });
  const operations: string[] = [];
  const recording: CoreTransport = {
    call: (operation, input) => {
      operations.push(operation);
      return native.call(operation, input);
    },
    watch: (operation, input, onFrame) => {
      operations.push(operation);
      return native.watch(operation, input, onFrame);
    },
    cancel: (id) => native.cancel(id),
    describe: () => native.describe(),
  };
  render(
    <WebApp
      client={createCoreClient(recording)}
      connection={connection}
      registry={page.registry}
      views={page.views}
      moduleDigests={MODULE_DIGESTS}
      version={OWN_VERSION}
    />,
  );
  return { hosts, timers, operations };
}

describe("WebApp", () => {
  it("lists and mounts the committed registry's River (J2.2) while the graph module is ready", async () => {
    const all: ModulesVm = {
      modules: [...new Set(SHELL_REGISTRY_SNAPSHOT.views.map((v) => v.module))].map((id) => ({
        id,
        state: "ready",
      })),
    };
    mount([{ version: OWN_VERSION, digest: DIGEST, modules: all }], {
      registry: SHELL_REGISTRY_SNAPSHOT as ShellRegistryVm,
      views: WEB_VIEWS,
    });
    const nav = await screen.findByRole("navigation", { name: "Views" });
    expect(await within(nav).findByRole("button", { name: "River" })).toBeInTheDocument();
    expect(await screen.findByText("the river map")).toBeInTheDocument();
  });

  it("lists only ready web views, says where agent panels open, and shows keeper's version", async () => {
    const { operations, hosts } = mount([{ version: "0.13.1", digest: DIGEST, modules: READY }]);
    expect(screen.getByTestId("web-state")).toHaveTextContent("Connecting…");
    expect(await screen.findByText("keeper 0.13.1")).toBeInTheDocument();

    const nav = screen.getByRole("navigation", { name: "Views" });
    expect(
      within(nav)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["river view"]);
    expect(screen.getByText("the river")).toBeInTheDocument();
    expect(screen.queryByText("the notes")).toBeNull();
    expect(screen.queryByText("the drive")).toBeNull();
    expect(screen.getByText("Agent panels open in keeper's window.")).toBeInTheDocument();
    expect(screen.queryByText(OTHER_VERSION_SENTENCE)).toBeNull();
    expect(screen.queryByText(NO_WEB_VIEW_SENTENCE)).toBeNull();

    expect(operations.filter((op) => op.startsWith("a2ui."))).toEqual([]);
    expect(hosts[0]?.posted.some((f) => String(f.operation ?? "").startsWith("a2ui."))).toBe(false);
    // One connection, read once.
    expect(operations).toEqual(["app.version", "app.modules"]);
  });

  it("says when no view runs in the browser, and when keeper is another version", async () => {
    mount([{ version: "0.14.0", digest: "other", modules: { modules: [] } }]);
    expect(await screen.findByText("keeper 0.14.0")).toBeInTheDocument();
    expect(screen.getByText(NO_WEB_VIEW_SENTENCE)).toBeInTheDocument();
    expect(screen.getByText(OTHER_VERSION_SENTENCE)).toBeInTheDocument();
  });

  it("shows keeper's sentence when the browser door is off", async () => {
    mount([
      {
        version: "0.13.1",
        digest: DIGEST,
        modules: READY,
        refuse: {
          code: "REFUSED",
          message: "keeper's browser door is off: switch it on in keeper's Settings",
          retryable: false,
          reason: "web_off",
        },
      },
    ]);
    expect(
      await screen.findByText("keeper's browser door is off: switch it on in keeper's Settings"),
    ).toBeInTheDocument();
    expect(screen.getByText(NO_WEB_VIEW_SENTENCE)).toBeInTheDocument();
  });

  it("says it is reconnecting, then reads keeper again on the next connection", async () => {
    const { hosts, timers, operations } = mount([
      { version: "0.13.1", digest: DIGEST, modules: READY },
      { version: "0.13.2", digest: DIGEST, modules: READY },
    ]);
    expect(await screen.findByText("keeper 0.13.1")).toBeInTheDocument();

    act(() => hosts[0]?.drop());
    expect(screen.getByTestId("web-state")).toHaveTextContent("Reconnecting…");

    act(() => timers.reconnect());
    expect(await screen.findByText("keeper 0.13.2")).toBeInTheDocument();
    expect(operations).toEqual(["app.version", "app.modules", "app.version", "app.modules"]);
    expect(operations.some((op) => op.startsWith("a2ui."))).toBe(false);
  });

  it("drops the last connection's version when the next one refuses it", async () => {
    const { hosts, timers } = mount([
      { version: "0.13.1", digest: DIGEST, modules: READY },
      {
        version: "0.13.1",
        digest: "other",
        modules: READY,
        refuse: {
          code: "REFUSED",
          message: "keeper's browser door is off: switch it on in keeper's Settings",
          retryable: false,
          reason: "web_off",
        },
      },
    ]);
    expect(await screen.findByText("keeper 0.13.1")).toBeInTheDocument();
    act(() => hosts[0]?.drop());
    act(() => timers.reconnect());
    expect(
      await screen.findByText("keeper's browser door is off: switch it on in keeper's Settings"),
    ).toBeInTheDocument();
    expect(screen.queryByText("keeper 0.13.1")).toBeNull();
    expect(screen.queryByText(OTHER_VERSION_SENTENCE)).toBeNull();
  });

  it("says keeper is another version when its version differs, the catalogue alike", async () => {
    mount([{ version: "0.13.9", digest: DIGEST, modules: READY }]);
    expect(await screen.findByText("keeper 0.13.9")).toBeInTheDocument();
    expect(screen.getByText(OTHER_VERSION_SENTENCE)).toBeInTheDocument();
  });

  it("ignores digest differences in desktop-only modules like companion (E01-REQ-06)", async () => {
    mount([
      {
        version: OWN_VERSION,
        digest: "different-folded-digest",
        moduleDigests: {
          ...MODULE_DIGESTS,
          companion: "other-companion-digest",
          rooms: "other-rooms-digest",
        },
        modules: READY,
      },
    ]);
    expect(await screen.findByText(`keeper ${OWN_VERSION}`)).toBeInTheDocument();
    expect(screen.getByText("the river")).toBeInTheDocument();
    expect(screen.queryByText(OTHER_VERSION_SENTENCE)).toBeNull();
  });

  it("shows OTHER_VERSION_SENTENCE when a web-mounted module digest differs (E01-REQ-06)", async () => {
    mount([
      {
        version: OWN_VERSION,
        digest: "different-folded-digest",
        moduleDigests: {
          ...MODULE_DIGESTS,
          graph: "stale-graph-digest",
        },
        modules: READY,
      },
    ]);
    expect(await screen.findByText(`keeper ${OWN_VERSION}`)).toBeInTheDocument();
    expect(screen.getByText(OTHER_VERSION_SENTENCE)).toBeInTheDocument();
  });

  it("shows OTHER_VERSION_SENTENCE when the app module digest differs (E01-REQ-06)", async () => {
    mount([
      {
        version: OWN_VERSION,
        digest: "different-folded-digest",
        moduleDigests: {
          ...MODULE_DIGESTS,
          app: "stale-app-digest",
        },
        modules: READY,
      },
    ]);
    expect(await screen.findByText(`keeper ${OWN_VERSION}`)).toBeInTheDocument();
    expect(screen.getByText(OTHER_VERSION_SENTENCE)).toBeInTheDocument();
  });

  it("handles an older daemon that omits module_digests without crashing (E01-REQ-06)", async () => {
    mount([{ version: OWN_VERSION, digest: "legacy-digest", moduleDigests: null, modules: READY }]);
    expect(await screen.findByText(`keeper ${OWN_VERSION}`)).toBeInTheDocument();
    expect(screen.getByText("the river")).toBeInTheDocument();
    expect(screen.queryByText(OTHER_VERSION_SENTENCE)).toBeNull();
  });

  it("handles an empty module_digests map without false OTHER_VERSION_SENTENCE (E01-REQ-06)", async () => {
    mount([{ version: OWN_VERSION, digest: "legacy-digest", moduleDigests: {}, modules: READY }]);
    expect(await screen.findByText(`keeper ${OWN_VERSION}`)).toBeInTheDocument();
    expect(screen.getByText("the river")).toBeInTheDocument();
    expect(screen.queryByText(OTHER_VERSION_SENTENCE)).toBeNull();
  });

  it("shows OTHER_VERSION_SENTENCE when populated module_digests omits a mounted web module (E01-REQ-06)", async () => {
    mount([
      {
        version: OWN_VERSION,
        digest: "different-folded-digest",
        moduleDigests: {
          app: MODULE_DIGESTS.app,
        },
        modules: READY,
      },
    ]);
    expect(await screen.findByText(`keeper ${OWN_VERSION}`)).toBeInTheDocument();
    expect(screen.getByText(OTHER_VERSION_SENTENCE)).toBeInTheDocument();
  });

  it("shows an app.modules answer it cannot read as a refusal, and lists nothing", async () => {
    mount([
      { version: "0.13.1", digest: DIGEST, modules: { modules: [{ id: "graph", state: 3 }] } },
    ]);
    expect(
      await screen.findByText("keeper's answer to app.modules could not be read"),
    ).toBeInTheDocument();
    expect(screen.getByText("keeper 0.13.1")).toBeInTheDocument();
    expect(screen.getByText(NO_WEB_VIEW_SENTENCE)).toBeInTheDocument();
  });

  it("keeps app.modules' refusal when app.version answers", async () => {
    mount([
      {
        version: "0.13.1",
        digest: DIGEST,
        modules: READY,
        versionLast: true,
        refuseModules: {
          code: "UNAVAILABLE",
          message: "keeper's window is not open",
          retryable: true,
          reason: "window_closed",
        },
      },
    ]);
    expect(await screen.findByText("keeper's window is not open")).toBeInTheDocument();
    // app.version answers after app.modules was refused: the refusal stays.
    expect(await screen.findByText("keeper 0.13.1")).toBeInTheDocument();
    expect(screen.getByText("keeper's window is not open")).toBeInTheDocument();
  });

  it("shows the host's close sentence while it reconnects", async () => {
    const { hosts } = mount([{ version: "0.13.1", digest: DIGEST, modules: READY }]);
    expect(await screen.findByText("keeper 0.13.1")).toBeInTheDocument();
    act(() =>
      hosts[0]?.send({
        type: "close",
        error: {
          code: "UNAVAILABLE",
          message: "keeper is not running, or its wire is off",
          retryable: true,
          reason: "not_running",
        },
        wire: ["keeper.wire.v1"],
      }),
    );
    expect(screen.getByTestId("web-state")).toHaveTextContent("Reconnecting…");
    expect(screen.getByRole("status")).toHaveTextContent(
      "keeper is not running, or its wire is off",
    );
  });
});
