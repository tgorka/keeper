import { describe, expect, it, vi } from "vitest";
import { createFrameStore } from "./frame-store";

const make = () => {
  const on = { requestRoom: vi.fn(), openFile: vi.fn(), ask: vi.fn() };
  return { on, store: createFrameStore(on) };
};
const control = (id: string) => ({ id, label: id, run: () => {} });

describe("the frame between a file's host and its viewer", () => {
  it("lets the viewer's word go before the host's, and keeps what each can do apart", () => {
    const { store } = make();
    store.host.say({ title: { text: "ridge.page.html" }, controls: [control("versions")] });
    expect(store.speaks()).toBe(false);
    store.host.viewer.say({ title: { text: "North ridge" }, controls: [control("undo")] });
    expect(store.speaks()).toBe(true);
    expect(store.said().title?.text).toBe("North ridge");
    expect(store.said().host.map(({ id }) => id)).toEqual(["versions"]);
    expect(store.said().viewer.map(({ id }) => id)).toEqual(["undo"]);
    // What it leaves out or takes back, the host says again.
    store.host.viewer.say({ title: undefined });
    expect(store.said().title?.text).toBe("ridge.page.html");
    store.host.viewer.say(null);
    expect(store.speaks()).toBe(false);
  });

  it("tells of a stand once for each change, with the same object between", () => {
    const { store } = make();
    const heard = vi.fn();
    store.host.subscribe(heard);
    store.put({ room: "stone", rooms: ["stone", "full"], bar: true });
    const stand = store.host.stand();
    store.put({ room: "stone", rooms: ["stone", "full"], bar: true });
    expect(heard).toHaveBeenCalledTimes(1);
    expect(store.host.stand()).toBe(stand);
    expect(store.host.viewer.stand()).toBe(stand);
  });

  it("asks for a room only where there is one to have", () => {
    const { on, store } = make();
    store.host.requestRoom("stone");
    expect(on.requestRoom).not.toHaveBeenCalled();
    store.put({ room: "stone", rooms: ["stone", "full"] });
    store.host.viewer.requestRoom("stone");
    expect(on.requestRoom).not.toHaveBeenCalled();
    store.host.viewer.requestRoom("full");
    expect(on.requestRoom).toHaveBeenCalledWith("full");
  });

  it("may be left when both say so, the viewer first", async () => {
    const { store } = make();
    expect(await store.mayLeave()).toBe(true);
    const host = vi.fn(async () => true);
    store.host.say({ canLeave: host });
    store.host.viewer.say({ canLeave: async () => false });
    expect(await store.mayLeave()).toBe(false);
    expect(host).not.toHaveBeenCalled();
    store.host.viewer.say({ canLeave: async () => true });
    expect(await store.mayLeave()).toBe(true);
    expect(host).toHaveBeenCalledOnce();
  });
});
