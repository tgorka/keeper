import { act, render, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { type CoreTransport, createCoreClient } from "@/lib/core/client";
import type { ModulesVm } from "@/lib/core/gen/operations";
import {
  createNativePortTransport,
  type NativePort,
  type NativeTimers,
} from "@/lib/core/native-transport";
import type { RegistryViewVm } from "@/lib/ipc/gen/RegistryViewVm";
import type { ShellRegistryVm } from "@/lib/ipc/gen/ShellRegistryVm";
import { NO_WEB_VIEW_SENTENCE, OTHER_VERSION_SENTENCE, WebApp } from "./app";
import { createConnection } from "./connection";

const DIGEST = "built-digest";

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
      modules: ModulesVm;
      refuse?: { code: string; message: string; retryable: boolean; reason: string };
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
    const output =
      frame.operation === "app.version"
        ? { version: this.keeper.version, build: "b", snapshot_digest: this.keeper.digest }
        : this.keeper.modules;
    queueMicrotask(() =>
      this.send(
        this.keeper.refuse === undefined
          ? { type: "reply", call_id: frame.call_id, output }
          : { type: "reply", call_id: frame.call_id, error: this.keeper.refuse },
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
  waits: (() => void)[] = [];
  setTimeout(callback: () => void) {
    this.waits.push(callback);
    return callback;
  }
  clearTimeout() {}
}

const READY: ModulesVm = {
  modules: [
    { id: "graph", state: "ready" },
    { id: "app", state: "ready" },
  ],
};

function mount(keepers: ConstructorParameters<typeof Host>[0][]) {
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
      registry={REGISTRY}
      views={VIEWS}
      digest={DIGEST}
    />,
  );
  return { hosts, timers, operations };
}

describe("WebApp", () => {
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

    act(() => timers.waits.shift()?.());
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
    act(() => timers.waits.shift()?.());
    expect(
      await screen.findByText("keeper's browser door is off: switch it on in keeper's Settings"),
    ).toBeInTheDocument();
    expect(screen.queryByText("keeper 0.13.1")).toBeNull();
    expect(screen.queryByText(OTHER_VERSION_SENTENCE)).toBeNull();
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
