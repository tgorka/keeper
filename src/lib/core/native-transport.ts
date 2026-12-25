/**
 * The {@link CoreTransport} over browser native messaging (KD/AD-2, KD/AD-6): the keeper web
 * extension's page speaks `keeper.wire.v1` frames to `keeper-web-host` through
 * `chrome.runtime.connectNative`, and the host relays them to keeper's socket as the Web door.
 *
 * - **Frames.** A call is `{type:"call",call_id,operation,input}` with a fresh ULID; its `reply`
 *   resolves the call with `output` or rejects it with a {@link CoreError} built from the wire's
 *   error (`reason` `""` when keeper names none). A watch is a `watch` frame whose `event` and
 *   `end` frames reach its handler; `describe` asks with `detail: "full"`. Every message from the
 *   host goes through {@link createReassembler} first, so a line keeper split into `part`s arrives
 *   whole; a bad sequence of parts closes the port and counts as a disconnect.
 * - **States.** `idle → connecting → connected → reconnecting → connecting …`. Nothing connects
 *   until the first call or watch; frames are posted at once (the host passes keeper's `hello` on
 *   before it reads the page). `connected` is keeper's `hello` having arrived.
 * - **Disconnects.** A call in flight rejects `UNAVAILABLE` (`disconnected`, retryable). A `close`
 *   from the host (`not_running`, …) is remembered for the state line, then treated as a
 *   disconnect. The port is opened again after 250 ms, doubling to at most 10 s, without limit: the
 *   page waits for keeper. The backoff resets only once a port has stayed up {@link STABLE_MS}
 *   (a host that answers once and dies is retried ever more slowly); a second `hello` on one
 *   port, or a `reply`, `event` or `end` before its `hello`, is a broken host, treated as a
 *   disconnect. A call made while no port is open rejects the same way.
 * - **Watches across a disconnect** (KD/AD-9: resume by re-subscribing). An open watch keeps its
 *   local id and its handler; after the next `hello` it is sent again under a new `call_id`, and
 *   its events count `seq` from 1 again (a view invalidates, then reads). A watch stopped during an
 *   outage is forgotten and never sent again. A watch started during an outage resolves at once and
 *   is sent after the next `hello`.
 * - **No start acknowledgement.** The wire answers a watch only with its events or its `end`, so a
 *   watch resolves its local id once the frame is posted, and a refusal (unknown operation, a shut
 *   door) arrives as an `end` with an error: it reaches `onEnd`, never `started`'s rejection.
 * - **No agent surface** (INV-5, KD/AD-6). An `a2ui.*` operation is refused here, `REFUSED`
 *   `surfaces_refused`, and nothing is posted: agent panels open in keeper's window.
 */
import type { CoreDescriptionVm } from "@/lib/ipc/gen/CoreDescriptionVm";
import type { CoreError } from "@/lib/ipc/gen/CoreError";
import type { CoreFrame } from "@/lib/ipc/gen/CoreFrame";
import type { CoreTransport } from "./client";
import { createReassembler, type NativeMessage, type Reassembler } from "./native-parts";
import { newCallId } from "./ulid";

/** The native-messaging host's name (`keeper_wire_api::browser::HOST_NAME`). */
export const HOST_NAME = "dev.tgorka.keeper";

/** The first reconnect waits this long; each next one twice as long, up to {@link MAX_DELAY_MS}. */
export const FIRST_DELAY_MS = 250;
/** The longest wait between two reconnects. */
export const MAX_DELAY_MS = 10_000;
/**
 * A port that stays up this long has proved itself: the backoff resets. Neither a `hello` nor a
 * reply resets it, so a host that greets, answers once and dies is retried ever more slowly, not
 * every 250 ms.
 */
export const STABLE_MS = 30_000;
/** The most streams the page follows at once: the wire's in-flight limit. */
export const MAX_WATCHES = 64;

/** What agent panels say wherever the page would have drawn one. */
export const AGENT_PANELS_SENTENCE = "Agent panels open in keeper's window.";

/** The little of a browser `Port` the transport uses. */
export interface NativePort {
  postMessage(message: unknown): void;
  onMessage: { addListener(listener: (message: unknown) => void): void };
  /** `reason` is the browser's word for why, when it gives one ("Specified native messaging host not found."). */
  onDisconnect: { addListener(listener: (reason?: string) => void): void };
  disconnect(): void;
}

/** The clock the reconnect waits on; the global one unless a test gives its own. */
export interface NativeTimers {
  setTimeout(callback: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

/** keeper's `hello`, as the page reads it. */
export interface NativeHello {
  appVersion: string;
  /** Empty while keeper's background service answers only its launcher (its wire is off). */
  catalogueDigest: string;
  /** `launcher` while keeper's wire is off, else `null`. */
  state: string | null;
}

/** Where the connection to keeper stands. */
export type NativeStatus = "idle" | "connecting" | "connected" | "reconnecting";

/** The connection's state, for the page's state line. */
export interface NativeState {
  status: NativeStatus;
  /** keeper's last `hello` on the current connection; `null` before one. */
  hello: NativeHello | null;
  /** What the host said when it closed the last connection (`close`); cleared by the next `hello`. */
  error: CoreError | null;
}

export interface NativePortTransportOptions {
  /** Opens a port to the host; {@link chromeConnect} in the extension. */
  connect: () => NativePort;
  timers?: NativeTimers;
  /** Called with every change of {@link NativeState}. */
  onState?: (state: NativeState) => void;
}

/** The transport, and where its connection stands. */
export interface NativePortTransport extends CoreTransport {
  state(): NativeState;
}

/** Opens a port to keeper's host through the browser (`nativeMessaging`). */
export function chromeConnect(): NativePort {
  const runtime = (
    globalThis as {
      chrome?: {
        runtime?: {
          connectNative?: (name: string) => ChromePort;
          lastError?: { message?: string };
        };
      };
    }
  ).chrome?.runtime;
  if (runtime === undefined || typeof runtime.connectNative !== "function") {
    throw new Error("this page is not keeper's browser extension: it has no native messaging");
  }
  const port = runtime.connectNative(HOST_NAME);
  return {
    postMessage: (message) => port.postMessage(message),
    onMessage: port.onMessage,
    onDisconnect: {
      addListener(listener) {
        // Reading `lastError` here is what tells the browser it was seen; it says why.
        port.onDisconnect.addListener(() => listener(runtime.lastError?.message));
      },
    },
    disconnect: () => port.disconnect(),
  };
}

/** The browser's `Port`, as much of it as {@link chromeConnect} reads. */
interface ChromePort {
  postMessage(message: unknown): void;
  onMessage: { addListener(listener: (message: unknown) => void): void };
  onDisconnect: { addListener(listener: () => void): void };
  disconnect(): void;
}

/** The refusal an `a2ui.*` operation meets here. */
export function surfacesRefused(): CoreError {
  return {
    code: "REFUSED",
    reason: "surfaces_refused",
    message: AGENT_PANELS_SENTENCE,
    retryable: false,
  };
}

function disconnected(): CoreError {
  return {
    code: "UNAVAILABLE",
    reason: "disconnected",
    message: "the connection to keeper ended before the answer",
    retryable: true,
  };
}

function isAgentSurface(operation: string): boolean {
  return operation.startsWith("a2ui.");
}

type Json = Record<string, unknown>;

function isObject(value: unknown): value is Json {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function text(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

/** The wire's `WireError` as the client's {@link CoreError}. */
function coreError(raw: unknown): CoreError {
  const error = isObject(raw) ? raw : {};
  return {
    code: text(error.code, "INTERNAL"),
    reason: text(error.reason),
    message: text(error.message, "keeper answered with an error it did not describe"),
    retryable: error.retryable === true,
  };
}

/** `describe`'s `DescribeOutput` (snake_case) as the client's {@link CoreDescriptionVm}. */
function description(raw: unknown): CoreDescriptionVm {
  const output = isObject(raw) ? raw : {};
  const operations = Array.isArray(output.operations) ? output.operations : [];
  const rawModuleDigests = isObject(output.module_digests) ? output.module_digests : {};
  const moduleDigests: Record<string, string> = {};
  for (const [k, v] of Object.entries(rawModuleDigests)) {
    if (typeof v === "string") {
      moduleDigests[k] = v;
    }
  }
  return {
    appVersion: text(output.app_version),
    catalogueDigest: text(output.catalogue_digest),
    moduleDigests,
    operations: operations.filter(isObject).map((operation) => ({
      id: text(operation.id),
      kind: text(operation.kind),
      effect: text(operation.effect),
      summary: text(operation.summary),
      inputSchema: operation.input_schema ?? null,
      outputSchema: operation.output_schema ?? null,
    })),
  };
}

const GLOBAL_TIMERS: NativeTimers = {
  setTimeout: (callback, ms) => globalThis.setTimeout(callback, ms),
  clearTimeout: (handle) => globalThis.clearTimeout(handle as ReturnType<typeof setTimeout>),
};

interface Pending {
  resolve(value: unknown): void;
  reject(error: CoreError): void;
  map(output: unknown): unknown;
}

interface OpenWatch {
  operation: string;
  input: unknown;
  onFrame(frame: CoreFrame): void;
  /** Its `call_id` on the current port; `null` while it is not sent there. */
  callId: string | null;
}

/** A {@link CoreTransport} over a native-messaging port; see the module's comment. */
export function createNativePortTransport(
  options: NativePortTransportOptions,
): NativePortTransport {
  const timers = options.timers ?? GLOBAL_TIMERS;
  let state: NativeState = { status: "idle", hello: null, error: null };
  let port: NativePort | null = null;
  let reassemble: Reassembler = createReassembler();
  let retry: unknown = null;
  let attempt = 0;
  /** The stability window's timer on the current port, once its `hello` came. */
  let stable: unknown = null;
  /** Whether the current port said `hello`; a second one is a broken host. */
  let greeted = false;
  let nextWatch = 0;
  const pending = new Map<string, Pending>();
  const watches = new Map<number, OpenWatch>();
  const byCallId = new Map<string, number>();

  const setState = (next: NativeState) => {
    state = next;
    options.onState?.(state);
  };

  const post = (frame: Json): boolean => {
    const current = port;
    if (current === null) {
      return false;
    }
    try {
      current.postMessage(frame);
      return true;
    } catch {
      // A port the browser already closed throws; that is a disconnect.
      lost(current, null);
      return false;
    }
  };

  const send = (id: number, watch: OpenWatch) => {
    const callId = newCallId();
    watch.callId = callId;
    byCallId.set(callId, id);
    if (!post({ type: "watch", call_id: callId, operation: watch.operation, input: watch.input })) {
      byCallId.delete(callId);
      watch.callId = null;
    }
  };

  const schedule = () => {
    const delay = Math.min(FIRST_DELAY_MS * 2 ** attempt, MAX_DELAY_MS);
    attempt += 1;
    retry = timers.setTimeout(() => {
      retry = null;
      open();
    }, delay);
  };

  /** The port `from` is gone: settle what it carried and come back later. */
  function lost(from: NativePort, error: CoreError | null) {
    if (port !== from) {
      return;
    }
    port = null;
    reassemble = createReassembler();
    greeted = false;
    if (stable !== null) {
      timers.clearTimeout(stable);
      stable = null;
    }
    try {
      from.disconnect();
    } catch {
      // Already disconnected: nothing to release.
    }
    const failed = [...pending.values()];
    pending.clear();
    byCallId.clear();
    for (const watch of watches.values()) {
      watch.callId = null;
    }
    for (const call of failed) {
      call.reject(disconnected());
    }
    setState({ status: "reconnecting", hello: null, error: error ?? state.error });
    schedule();
  }

  function receive(from: NativePort, message: unknown) {
    if (port !== from) {
      return;
    }
    let frame: Json;
    try {
      if (!isObject(message) || typeof message.type !== "string") {
        throw new Error("a message from keeper's host is not a frame");
      }
      const line = reassemble(message as NativeMessage);
      if (line === null) {
        return;
      }
      const parsed: unknown = JSON.parse(line);
      if (!isObject(parsed)) {
        throw new Error("a line from keeper is not a frame");
      }
      frame = parsed;
    } catch {
      lost(from, null);
      return;
    }
    if (!greeted && (frame.type === "reply" || frame.type === "event" || frame.type === "end")) {
      // keeper's `hello` comes first on every connection: an answer before it is a broken host.
      lost(from, null);
      return;
    }
    switch (frame.type) {
      case "hello": {
        if (greeted) {
          // One `hello` per connection: a second is a broken host, so start over.
          lost(from, null);
          return;
        }
        greeted = true;
        stable = timers.setTimeout(() => {
          stable = null;
          attempt = 0;
        }, STABLE_MS);
        setState({
          status: "connected",
          hello: {
            appVersion: text(frame.app_version),
            catalogueDigest: text(frame.catalogue_digest),
            state: typeof frame.state === "string" ? frame.state : null,
          },
          error: null,
        });
        for (const [id, watch] of watches) {
          if (watch.callId === null) {
            send(id, watch);
          }
        }
        return;
      }
      case "reply": {
        const callId = text(frame.call_id);
        const call = pending.get(callId);
        if (call === undefined) {
          return;
        }
        pending.delete(callId);
        if (frame.error !== undefined && frame.error !== null) {
          call.reject(coreError(frame.error));
        } else {
          call.resolve(call.map(frame.output ?? null));
        }
        return;
      }
      case "event":
      case "end": {
        const callId = text(frame.call_id);
        const id = byCallId.get(callId);
        const watch = id === undefined ? undefined : watches.get(id);
        if (id === undefined || watch === undefined) {
          return;
        }
        if (frame.type === "event") {
          const seq = typeof frame.seq === "number" ? frame.seq : 0;
          watch.onFrame({ type: "event", seq, output: frame.output ?? null });
          return;
        }
        byCallId.delete(callId);
        watches.delete(id);
        watch.onFrame(
          frame.error === undefined || frame.error === null
            ? { type: "end" }
            : { type: "end", error: coreError(frame.error) },
        );
        return;
      }
      case "close":
        lost(from, coreError(frame.error));
        return;
      default:
        // The envelope only grows: a frame type this page does not know is not for it.
        return;
    }
  }

  /** Opens a port now. */
  function open() {
    if (port !== null) {
      return;
    }
    if (retry !== null) {
      timers.clearTimeout(retry);
      retry = null;
    }
    setState({ status: "connecting", hello: null, error: state.error });
    let next: NativePort;
    try {
      next = options.connect();
    } catch (error) {
      setState({
        status: "reconnecting",
        hello: null,
        error: {
          code: "UNAVAILABLE",
          reason: "no_native_messaging",
          message: error instanceof Error ? error.message : "keeper's host could not be started",
          retryable: true,
        },
      });
      schedule();
      return;
    }
    port = next;
    next.onMessage.addListener((message) => receive(next, message));
    next.onDisconnect.addListener((reason) =>
      lost(
        next,
        reason === undefined || reason === ""
          ? null
          : { code: "UNAVAILABLE", reason: "host_disconnected", message: reason, retryable: true },
      ),
    );
  }

  /** A port to post on: opened lazily from `idle`; `null` while a reconnect is waiting. */
  const ready = (): boolean => {
    if (port === null && state.status === "idle") {
      open();
    }
    return port !== null;
  };

  const ask = (frame: Json, map: (output: unknown) => unknown): Promise<unknown> =>
    new Promise((resolve, reject) => {
      if (!ready()) {
        reject(disconnected());
        return;
      }
      const callId = newCallId();
      pending.set(callId, { resolve, reject, map });
      if (!post({ ...frame, call_id: callId })) {
        // `lost` rejected it already when the port threw; this covers a port that was never there.
        if (pending.delete(callId)) {
          reject(disconnected());
        }
      }
    });

  return {
    state: () => state,
    call(operation, input) {
      if (isAgentSurface(operation)) {
        return Promise.reject(surfacesRefused());
      }
      return ask({ type: "call", operation, input }, (output) => output);
    },
    async watch(operation, input, onFrame) {
      if (isAgentSurface(operation)) {
        throw surfacesRefused();
      }
      if (watches.size >= MAX_WATCHES) {
        throw {
          code: "RESOURCE_EXHAUSTED",
          reason: "too_many_watches",
          message: `keeper web follows at most ${MAX_WATCHES} streams at once: stop one first`,
          retryable: false,
        } satisfies CoreError;
      }
      nextWatch += 1;
      const id = nextWatch;
      const watch: OpenWatch = { operation, input, onFrame, callId: null };
      watches.set(id, watch);
      if (ready()) {
        send(id, watch);
      }
      return id;
    },
    async cancel(id) {
      const watch = watches.get(id);
      if (watch === undefined) {
        return;
      }
      watches.delete(id);
      if (watch.callId !== null) {
        byCallId.delete(watch.callId);
        post({ type: "cancel", call_id: watch.callId });
      }
    },
    describe() {
      return ask({ type: "describe", detail: "full" }, description) as Promise<CoreDescriptionVm>;
    },
  };
}
