/**
 * The page's side of MCP Apps (2026-01-26): JSON-RPC over `postMessage` with the window that holds
 * the frame. It can send only what `contract.ts` lists.
 */
import type { PageMessage } from "./contract";

type Fields = Record<string, unknown>;
type Request = Extract<PageMessage, { method: string; id: number }>;
/** A request without its number, which {@link connect} gives it. */
type Asked = Request extends infer One ? (One extends Request ? Omit<One, "id"> : never) : never;

export interface Host {
  /** Resolves with the host's result, and rejects when the host answers an error. */
  request: (message: Asked) => Promise<Fields>;
  send: (message: PageMessage) => void;
}

export function isFields(value: unknown): value is Fields {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Speaks with `view`'s parent; `notified` hears each notification of the host. */
export function connect(view: Window, notified: (method: string, params: Fields) => void): Host {
  const waiting = new Map<number, { resolve: (result: Fields) => void; reject: () => void }>();
  let last = 0;

  // The frame has no origin and does not know its host's, so the address is any. What is sent is
  // links the conversation already holds.
  const send = (message: PageMessage) => {
    view.parent.postMessage({ jsonrpc: "2.0", ...message }, "*");
  };

  view.addEventListener("message", (event: MessageEvent<unknown>) => {
    // T3 relays its messages inside the frame, so `isTrusted` is false for the real ones.
    if (event.source !== view.parent) return;
    const { data } = event;
    if (!isFields(data) || data.jsonrpc !== "2.0") return;
    const { id, method } = data;
    if (typeof method === "string") {
      if (id === undefined) notified(method, isFields(data.params) ? data.params : {});
      else if (
        method === "ui/resource-teardown" &&
        (typeof id === "string" || typeof id === "number")
      ) {
        send({ id, result: {} });
      }
      return;
    }
    const waiter = typeof id === "number" ? waiting.get(id) : undefined;
    if (waiter === undefined) return;
    waiting.delete(id as number);
    if (data.error === undefined) waiter.resolve(isFields(data.result) ? data.result : {});
    else waiter.reject();
  });

  return {
    send,
    request: (message) =>
      new Promise((resolve, reject) => {
        last += 1;
        waiting.set(last, { resolve, reject: () => reject(new Error("the host refused")) });
        send({ ...message, id: last } as Request);
      }),
  };
}
