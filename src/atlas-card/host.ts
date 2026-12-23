/**
 * The page's side of MCP Apps (2026-01-26): JSON-RPC over `postMessage` with the window that holds
 * the frame. It can send only what `contract.ts` lists.
 */
import type { PageMessage } from "./contract";

type Fields = Record<string, unknown>;
type Request = Extract<PageMessage, { method: string; id: number }>;
/** A request without its number, which {@link connect} gives it. */
type Asked = Request extends infer One ? (One extends Request ? Omit<One, "id"> : never) : never;

/** Why a request was refused that the host did not answer in time. */
export const UNANSWERED = "unanswered";

export interface Host {
  /**
   * Resolves with the host's result; rejects with its words when it answers an error or none, and
   * with {@link UNANSWERED} after `seconds`: what it answers then is not heard.
   */
  request: (message: Asked, seconds?: number) => Promise<Fields>;
  send: (message: PageMessage) => void;
}

export function isFields(value: unknown): value is Fields {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Where a page answers from: `null` or nothing is a page with no origin, and `*` is no page. */
const isAddress = (origin: string) => origin.includes("://");

/**
 * Speaks with `view`'s parent; `notified` hears each notification of the host.
 *
 * The frame does not know who holds it, so its hello, which says nothing of the card or the person,
 * goes to any page. The answer names its page's origin (T3 relays its messages and hands that origin
 * along); from then on the card posts to that origin alone and hears nothing from another. A host with
 * no origin of its own cannot be addressed: its answer counts as a refusal, so it gets nothing after
 * the hello, and no pick and no open.
 */
export function connect(view: Window, notified: (method: string, params: Fields) => void): Host {
  const waiting = new Map<
    number,
    { resolve: (result: Fields) => void; reject: (why: string) => void }
  >();
  let last = 0;
  let host: string | null = null;

  const post = (message: PageMessage, to: string) => {
    view.parent.postMessage({ jsonrpc: "2.0", ...message }, to);
  };
  const send = (message: PageMessage) => {
    if (host !== null) post(message, host);
  };

  view.addEventListener("message", (event: MessageEvent<unknown>) => {
    // T3 relays its messages inside the frame, so `isTrusted` is false for the real ones.
    if (event.source !== view.parent || (host !== null && event.origin !== host)) return;
    const { data } = event;
    if (!isFields(data) || data.jsonrpc !== "2.0") return;
    const { id, method } = data;
    if (typeof method === "string") {
      if (host === null) return;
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
    // An answer is one with a result; before the first there is only the hello to answer.
    if (data.error !== undefined || !isFields(data.result) || !isAddress(event.origin)) {
      waiter.reject(isFields(data.error) ? String(data.error.message) : "no result");
      return;
    }
    host = event.origin;
    waiter.resolve(data.result);
  });

  return {
    send,
    request: (message, seconds) =>
      new Promise((resolve, reject) => {
        const to = message.method === "ui/initialize" ? "*" : host;
        const refused = (why: string) => reject(new Error(why));
        if (to === null) {
          refused("no host answered yet");
          return;
        }
        last += 1;
        const id = last;
        waiting.set(id, { resolve, reject: refused });
        if (seconds !== undefined) {
          setTimeout(() => {
            if (waiting.delete(id)) refused(UNANSWERED);
          }, seconds * 1000);
        }
        post({ ...message, id } as Request, to);
      }),
  };
}
