import { readFileSync } from "node:fs";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { CoreFrame } from "@/lib/ipc/gen/CoreFrame";
import { createCoreClient } from "./client";
import {
  AGENT_PANELS_SENTENCE,
  chromeConnect,
  createNativePortTransport,
  HOST_NAME,
  MAX_WATCHES,
  type NativePort,
  type NativeState,
  type NativeTimers,
  STABLE_MS,
} from "./native-transport";
import { isCallId } from "./ulid";

const HELLO = {
  type: "hello",
  wire: "keeper.wire.v1",
  app_version: "0.13.1",
  catalogue_digest: "d1",
  max_line_bytes: 4194304,
  max_in_flight: 64,
};

/** A port the test drives: what the page posted, and the host's side. */
class FakePort implements NativePort {
  posted: Record<string, unknown>[] = [];
  disconnected = false;
  private messageListeners: ((message: unknown) => void)[] = [];
  private disconnectListeners: ((reason?: string) => void)[] = [];
  onMessage = { addListener: (l: (message: unknown) => void) => this.messageListeners.push(l) };
  onDisconnect = {
    addListener: (l: (reason?: string) => void) => this.disconnectListeners.push(l),
  };

  postMessage(message: unknown) {
    if (this.disconnected) {
      throw new Error("Attempting to use a disconnected port object");
    }
    this.posted.push(message as Record<string, unknown>);
  }

  disconnect() {
    this.disconnected = true;
  }

  /** The host sends `message`. */
  send(message: unknown) {
    for (const listener of this.messageListeners) {
      listener(message);
    }
  }

  /** The host went away. */
  drop(reason?: string) {
    this.disconnected = true;
    for (const listener of this.disconnectListeners) {
      listener(reason);
    }
  }

  last(): Record<string, unknown> {
    const frame = this.posted[this.posted.length - 1];
    if (frame === undefined) {
      throw new Error("nothing was posted");
    }
    return frame;
  }
}

class FakeTimers implements NativeTimers {
  waits: { ms: number; callback: () => void; live: boolean }[] = [];
  setTimeout(callback: () => void, ms: number) {
    const wait = { ms, callback, live: true };
    this.waits.push(wait);
    return wait;
  }
  clearTimeout(handle: unknown) {
    (handle as { live: boolean }).live = false;
  }
  /** Runs the one live wait; its delay. */
  fire(): number {
    const live = this.waits.filter((wait) => wait.live);
    expect(live).toHaveLength(1);
    const wait = live[0];
    if (wait === undefined) {
      throw new Error("no wait");
    }
    wait.live = false;
    wait.callback();
    return wait.ms;
  }
  pending(): number {
    return this.waits.filter((wait) => wait.live).length;
  }
}

function setup() {
  const ports: FakePort[] = [];
  const timers = new FakeTimers();
  const states: NativeState[] = [];
  const transport = createNativePortTransport({
    connect: () => {
      const port = new FakePort();
      ports.push(port);
      return port;
    },
    timers,
    onState: (state) => states.push(state),
  });
  const port = (i: number): FakePort => {
    const found = ports[i];
    if (found === undefined) {
      throw new Error(`no port ${i}`);
    }
    return found;
  };
  return { transport, ports, port, timers, states };
}

describe("the native-port transport: calls", () => {
  it("connects lazily, posts a call frame at once and resolves the reply's output", async () => {
    const { transport, ports, port, states } = setup();
    expect(ports).toHaveLength(0);
    expect(transport.state().status).toBe("idle");

    const answer = transport.call("app.version", {});
    expect(ports).toHaveLength(1);
    const frame = port(0).last();
    expect(frame).toEqual({
      type: "call",
      call_id: frame.call_id,
      operation: "app.version",
      input: {},
    });
    expect(isCallId(String(frame.call_id))).toBe(true);
    expect(states.map((state) => state.status)).toEqual(["connecting"]);

    port(0).send(HELLO);
    expect(transport.state()).toEqual({
      status: "connected",
      hello: { appVersion: "0.13.1", catalogueDigest: "d1", state: null },
      error: null,
    });
    port(0).send({ type: "reply", call_id: frame.call_id, output: { version: "0.13.1" } });
    await expect(answer).resolves.toEqual({ version: "0.13.1" });
  });

  it("rejects a reply's error as a CoreError, reason empty when keeper names none", async () => {
    const { transport, port } = setup();
    const refused = transport.call("app.version", {});
    port(0).send(HELLO);
    port(0).send({
      type: "reply",
      call_id: port(0).last().call_id,
      error: {
        code: "REFUSED",
        message: "keeper's browser door is off: switch it on in keeper's Settings",
        retryable: false,
        reason: "web_off",
      },
    });
    await expect(refused).rejects.toEqual({
      code: "REFUSED",
      reason: "web_off",
      message: "keeper's browser door is off: switch it on in keeper's Settings",
      retryable: false,
    });

    const unnamed = transport.call("app.modules", {});
    port(0).send({
      type: "reply",
      call_id: port(0).last().call_id,
      error: { code: "INTERNAL", message: "keeper failed", retryable: true },
    });
    await expect(unnamed).rejects.toEqual({
      code: "INTERNAL",
      reason: "",
      message: "keeper failed",
      retryable: true,
    });
  });

  it("delivers a reply split into parts once, whole", async () => {
    const { transport, port } = setup();
    const answer = transport.call("app.version", {});
    port(0).send(HELLO);
    const line = JSON.stringify({
      type: "reply",
      call_id: port(0).last().call_id,
      output: { text: "x".repeat(3000) },
    });
    const cut = [0, 1000, 2000, line.length];
    for (let i = 0; i < 3; i += 1) {
      port(0).send({
        type: "part",
        id: 4,
        index: i,
        count: 3,
        data: line.slice(cut[i], cut[i + 1]),
      });
    }
    await expect(answer).resolves.toEqual({ text: "x".repeat(3000) });
  });

  it("treats a bad sequence of parts as a disconnect", async () => {
    const { transport, port, timers } = setup();
    const answer = transport.call("app.version", {});
    port(0).send(HELLO);
    port(0).send({ type: "part", id: 1, index: 1, count: 3, data: "{" });
    await expect(answer).rejects.toMatchObject({
      code: "UNAVAILABLE",
      reason: "disconnected",
      retryable: true,
    });
    expect(port(0).disconnected).toBe(true);
    expect(transport.state().status).toBe("reconnecting");
    expect(timers.pending()).toBe(1);

    // The next port reads parts afresh: a whole line in two parts arrives.
    timers.fire();
    port(1).send(HELLO);
    const next = transport.call("app.version", {});
    const line = JSON.stringify({
      type: "reply",
      call_id: port(1).last().call_id,
      output: { version: "0.13.1" },
    });
    port(1).send({ type: "part", id: 2, index: 0, count: 2, data: line.slice(0, 10) });
    port(1).send({ type: "part", id: 2, index: 1, count: 2, data: line.slice(10) });
    await expect(next).resolves.toEqual({ version: "0.13.1" });
    expect(port(1).disconnected).toBe(false);
  });

  it("asks describe with full detail and reads its snake_case answer", async () => {
    const { transport, port } = setup();
    const answer = transport.describe();
    port(0).send(HELLO);
    const frame = port(0).last();
    expect(frame).toMatchObject({ type: "describe", detail: "full" });
    port(0).send({
      type: "reply",
      call_id: frame.call_id,
      output: {
        envelope: "keeper.wire.v1",
        app_version: "0.13.1",
        catalogue_digest: "d1",
        operations: [
          {
            id: "app.version",
            kind: "query",
            effect: "read",
            summary: "keeper's version",
            input_schema: { type: "object" },
            output_schema: { type: "object" },
          },
          { id: "app.modules", kind: "query", effect: "read", summary: "modules" },
        ],
      },
    });
    await expect(answer).resolves.toEqual({
      appVersion: "0.13.1",
      catalogueDigest: "d1",
      moduleDigests: {},
      operations: [
        {
          id: "app.version",
          kind: "query",
          effect: "read",
          summary: "keeper's version",
          inputSchema: { type: "object" },
          outputSchema: { type: "object" },
        },
        {
          id: "app.modules",
          kind: "query",
          effect: "read",
          summary: "modules",
          inputSchema: null,
          outputSchema: null,
        },
      ],
    });
  });
});

describe("the native-port transport: agent surfaces (INV-5)", () => {
  it("refuses every a2ui call and watch before anything is posted", async () => {
    const { transport, ports } = setup();
    const refusal = {
      code: "REFUSED",
      reason: "surfaces_refused",
      message: AGENT_PANELS_SENTENCE,
      retryable: false,
    };
    await expect(transport.call("a2ui.state_get", {})).rejects.toEqual(refusal);
    await expect(transport.watch("a2ui.state_watch", {}, () => {})).rejects.toEqual(refusal);

    const client = createCoreClient(transport);
    const watch = client.watch("a2ui.state_watch", {} as never, { onEvent: () => {} });
    await expect(watch.started).rejects.toEqual(refusal);
    await expect(client.call("a2ui.state_get", {} as never)).rejects.toEqual(refusal);
    expect(ports).toHaveLength(0);
  });
});

describe("the native-port transport: watches", () => {
  it("relays events and the end to the watch's handler", async () => {
    const { transport, port } = setup();
    const frames: CoreFrame[] = [];
    const id = await transport.watch("sessions.follow", { session: "s" }, (frame) =>
      frames.push(frame),
    );
    const sent = port(0).last();
    expect(sent).toMatchObject({
      type: "watch",
      operation: "sessions.follow",
      input: { session: "s" },
    });
    port(0).send(HELLO);
    port(0).send({ type: "event", call_id: sent.call_id, seq: 1, output: { n: 1 } });
    port(0).send({
      type: "end",
      call_id: sent.call_id,
      error: { code: "REFUSED", message: "off", retryable: false, reason: "web_off" },
    });
    expect(frames).toEqual([
      { type: "event", seq: 1, output: { n: 1 } },
      {
        type: "end",
        error: { code: "REFUSED", reason: "web_off", message: "off", retryable: false },
      },
    ]);
    // Ended: a cancel is a no-op and posts nothing.
    const before = port(0).posted.length;
    await transport.cancel(id);
    expect(port(0).posted).toHaveLength(before);
  });

  it("cancels an open watch by its call id", async () => {
    const { transport, port } = setup();
    const id = await transport.watch("sessions.follow", {}, () => {});
    const sent = port(0).last();
    await transport.cancel(id);
    expect(port(0).last()).toEqual({ type: "cancel", call_id: sent.call_id });
  });
});

describe("the native-port transport: reconnect", () => {
  it("rejects a pending call, backs off, and re-sends an open watch after the new hello", async () => {
    const { transport, ports, port, timers, states } = setup();
    const frames: CoreFrame[] = [];
    await transport.watch("sessions.follow", { session: "s" }, (frame) => frames.push(frame));
    const first = port(0).last();
    port(0).send(HELLO);
    port(0).send({ type: "event", call_id: first.call_id, seq: 1, output: { n: 1 } });

    const pending = transport.call("app.version", {});
    port(0).drop();
    await expect(pending).rejects.toEqual({
      code: "UNAVAILABLE",
      reason: "disconnected",
      message: "the connection to keeper ended before the answer",
      retryable: true,
    });
    expect(transport.state().status).toBe("reconnecting");

    // A call while no port is open is refused the same way, and opens nothing early.
    await expect(transport.call("app.version", {})).rejects.toMatchObject({
      reason: "disconnected",
    });
    expect(ports).toHaveLength(1);

    expect(timers.fire()).toBe(250);
    expect(ports).toHaveLength(2);
    expect(transport.state().status).toBe("connecting");
    // Not re-sent before keeper's hello.
    expect(port(1).posted).toHaveLength(0);
    port(1).send(HELLO);
    expect(transport.state().status).toBe("connected");
    const again = port(1).last();
    expect(again).toMatchObject({
      type: "watch",
      operation: "sessions.follow",
      input: { session: "s" },
    });
    expect(again.call_id).not.toBe(first.call_id);
    port(1).send({ type: "event", call_id: again.call_id, seq: 1, output: { n: 2 } });
    // The old call id is forgotten.
    port(1).send({ type: "event", call_id: first.call_id, seq: 2, output: { n: 99 } });
    expect(frames).toEqual([
      { type: "event", seq: 1, output: { n: 1 } },
      { type: "event", seq: 1, output: { n: 2 } },
    ]);
    expect(states.map((state) => state.status)).toEqual([
      "connecting",
      "connected",
      "reconnecting",
      "connecting",
      "connected",
    ]);
  });

  it("waits 250 ms, then twice as long each time, up to 10 s", () => {
    const { transport, port, timers } = setup();
    void transport.call("app.version", {}).catch(() => {});
    const delays: number[] = [];
    for (let i = 0; i < 8; i += 1) {
      port(i).drop();
      delays.push(timers.fire());
    }
    expect(delays).toEqual([250, 500, 1000, 2000, 4000, 8000, 10_000, 10_000]);
  });

  it("keeps climbing to 10 s for a host that says hello, then closes", () => {
    const { transport, port, timers } = setup();
    void transport.call("app.version", {}).catch(() => {});
    const delays: number[] = [];
    for (let i = 0; i < 8; i += 1) {
      port(i).send(HELLO);
      port(i).send({
        type: "close",
        error: { code: "UNAVAILABLE", message: "gone", retryable: true, reason: "not_running" },
        wire: ["keeper.wire.v1"],
      });
      delays.push(timers.fire());
    }
    expect(delays).toEqual([250, 500, 1000, 2000, 4000, 8000, 10_000, 10_000]);
  });

  it("keeps climbing for a host that says hello, answers once, then dies", async () => {
    const { transport, port, timers } = setup();
    void transport.call("app.version", {}).catch(() => {});
    const delays: number[] = [];
    for (let i = 0; i < 8; i += 1) {
      port(i).send(HELLO);
      const answer = transport.call("app.version", {});
      port(i).send({ type: "reply", call_id: port(i).last().call_id, output: { version: "1" } });
      await expect(answer).resolves.toEqual({ version: "1" });
      port(i).drop();
      // The stability window was cleared with the port; only the reconnect waits.
      expect(timers.pending()).toBe(1);
      delays.push(timers.fire());
    }
    expect(delays).toEqual([250, 500, 1000, 2000, 4000, 8000, 10_000, 10_000]);
  });

  it("treats an answer before keeper's hello as a broken host", async () => {
    const { transport, port, timers } = setup();
    const pending = transport.call("app.version", {});
    port(0).send({ type: "reply", call_id: port(0).last().call_id, output: { version: "1" } });
    await expect(pending).rejects.toMatchObject({ reason: "disconnected" });
    expect(port(0).disconnected).toBe(true);
    expect(transport.state().status).toBe("reconnecting");
    expect(timers.fire()).toBe(250);
    port(1).send(HELLO);
    const answer = transport.call("app.version", {});
    port(1).send({ type: "reply", call_id: port(1).last().call_id, output: { version: "2" } });
    await expect(answer).resolves.toEqual({ version: "2" });
  });

  it("resets the backoff once a port has stayed up for the stability window", () => {
    const { transport, port, timers } = setup();
    void transport.call("app.version", {}).catch(() => {});
    for (let i = 0; i < 4; i += 1) {
      port(i).drop();
      timers.fire();
    }
    port(4).send(HELLO);
    expect(timers.fire()).toBe(STABLE_MS);
    port(4).drop();
    expect(timers.fire()).toBe(250);
  });

  it("reconnects on a second hello on the same port", async () => {
    const { transport, ports, port, timers } = setup();
    const pending = transport.call("app.version", {});
    port(0).send(HELLO);
    port(0).send(HELLO);
    await expect(pending).rejects.toMatchObject({ reason: "disconnected" });
    expect(port(0).disconnected).toBe(true);
    expect(transport.state().status).toBe("reconnecting");
    expect(timers.fire()).toBe(250);
    expect(ports).toHaveLength(2);
    port(1).send(HELLO);
    expect(transport.state().status).toBe("connected");
  });

  it("follows at most 64 streams at once", async () => {
    const { transport } = setup();
    for (let i = 0; i < MAX_WATCHES; i += 1) {
      await transport.watch("sessions.follow", { i }, () => {});
    }
    await expect(transport.watch("sessions.follow", {}, () => {})).rejects.toEqual({
      code: "RESOURCE_EXHAUSTED",
      reason: "too_many_watches",
      message: "keeper web follows at most 64 streams at once: stop one first",
      retryable: false,
    });
    await transport.cancel(1);
    await expect(transport.watch("sessions.follow", {}, () => {})).resolves.toBe(MAX_WATCHES + 1);
  });

  it("shows a close's sentence, then reconnects as for a disconnect", async () => {
    const { transport, ports, port, timers } = setup();
    const pending = transport.call("app.version", {});
    port(0).send({
      type: "close",
      error: {
        code: "UNAVAILABLE",
        message: "keeper is not running, or its wire is off",
        retryable: true,
        reason: "not_running",
      },
      wire: ["keeper.wire.v1"],
    });
    await expect(pending).rejects.toMatchObject({ reason: "disconnected" });
    expect(port(0).disconnected).toBe(true);
    expect(transport.state()).toEqual({
      status: "reconnecting",
      hello: null,
      error: {
        code: "UNAVAILABLE",
        reason: "not_running",
        message: "keeper is not running, or its wire is off",
        retryable: true,
      },
    });
    // The host's own exit after its close adds no second reconnect.
    port(0).drop();
    expect(timers.fire()).toBe(250);
    expect(ports).toHaveLength(2);
    expect(transport.state().error?.reason).toBe("not_running");
    port(1).send(HELLO);
    expect(transport.state().error).toBeNull();
  });

  it("forgets a watch stopped during an outage", async () => {
    const { transport, port, timers } = setup();
    const kept = await transport.watch("sessions.follow", { which: "kept" }, () => {});
    const stopped = await transport.watch("sessions.follow", { which: "stopped" }, () => {});
    port(0).send(HELLO);
    port(0).drop();
    await transport.cancel(stopped);
    expect(port(0).posted.filter((frame) => frame.type === "cancel")).toEqual([]);
    timers.fire();
    port(1).send(HELLO);
    expect(port(1).posted).toEqual([
      expect.objectContaining({ type: "watch", input: { which: "kept" } }),
    ]);
    expect(kept).not.toBe(stopped);
  });

  it("sends a watch started during an outage after the next hello", async () => {
    const { transport, port, timers } = setup();
    void transport.call("app.version", {}).catch(() => {});
    port(0).drop();
    const id = await transport.watch("sessions.follow", {}, () => {});
    expect(id).toBeGreaterThan(0);
    timers.fire();
    expect(port(1).posted).toEqual([]);
    port(1).send(HELLO);
    expect(port(1).posted).toEqual([expect.objectContaining({ type: "watch" })]);
  });

  it("reconnects when the port cannot be opened at all", async () => {
    const timers = new FakeTimers();
    let opens = 0;
    const transport = createNativePortTransport({
      connect: () => {
        opens += 1;
        throw new Error("no native messaging here");
      },
      timers,
    });
    await expect(transport.call("app.version", {})).rejects.toMatchObject({
      reason: "disconnected",
    });
    expect(transport.state()).toMatchObject({
      status: "reconnecting",
      error: { message: "no native messaging here" },
    });
    expect(timers.fire()).toBe(250);
    expect(opens).toBe(2);
  });
});

describe("chromeConnect", () => {
  const global = globalThis as { chrome?: unknown };
  afterEach(() => {
    delete global.chrome;
  });

  it("opens keeper's host and passes the browser's reason for a disconnect on", () => {
    const named: string[] = [];
    const disconnects: (() => void)[] = [];
    const runtime: { lastError?: { message: string }; connectNative(name: string): unknown } = {
      connectNative(name: string) {
        named.push(name);
        return {
          postMessage() {},
          onMessage: { addListener() {} },
          onDisconnect: { addListener: (l: () => void) => disconnects.push(l) },
          disconnect() {},
        };
      },
    };
    global.chrome = { runtime };
    const port = chromeConnect();
    expect(named).toEqual([HOST_NAME]);
    const reasons: (string | undefined)[] = [];
    port.onDisconnect.addListener((reason) => reasons.push(reason));
    runtime.lastError = { message: "Specified native messaging host not found." };
    for (const l of disconnects) l();
    expect(reasons).toEqual(["Specified native messaging host not found."]);
  });

  it("says when the page has no native messaging", () => {
    expect(() => chromeConnect()).toThrow(/no native messaging/);
  });

  it("shows the browser's reason while it reconnects", () => {
    const { transport, port } = setup();
    void transport.call("app.version", {}).catch(() => {});
    port(0).drop("Specified native messaging host not found.");
    expect(transport.state()).toEqual({
      status: "reconnecting",
      hello: null,
      error: {
        code: "UNAVAILABLE",
        reason: "host_disconnected",
        message: "Specified native messaging host not found.",
        retryable: true,
      },
    });
  });
});

describe("HOST_NAME", () => {
  it("is keeper_wire_api::browser::HOST_NAME", () => {
    const browser = readFileSync(
      path.resolve(process.cwd(), "src-tauri/crates/keeper-wire-api/src/browser.rs"),
      "utf8",
    );
    const pinned = /pub const HOST_NAME: &str = "([^"]*)";/.exec(browser);
    expect(pinned?.[1]).toBe(HOST_NAME);
  });
});
