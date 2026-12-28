/**
 * Where the stand-in for the store answers as `keeper-a2ui` does, of who drew a panel and of its slot: a window
 * test that rests on it proves nothing where the two differ. A file's `origin` is held against the vectors the
 * real store is held against.
 */
import { describe, expect, it } from "vitest";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import VECTORS from "../../../../syncular/a2ui-saved.vectors.json";

const ID = "orders";
const COMPONENTS = [{ id: "root", component: "Text", text: "Orders" }];
const SLOT = "graph/journey-finder-agent/v1";
const T3 = { told_by: "t3", agent: "Sedge", t3_thread: "thread-1" } as const;

interface Case {
  why: string;
  with?: { origin?: unknown };
  answer: { drawable: boolean; reason?: string; origin?: unknown };
}
const cases = (VECTORS.cases as Case[]).filter(
  (one) => one.with !== undefined && "origin" in one.with,
);

function begin() {
  const store = createMemoryA2uiTransport();
  const last = new Map<string, { slot?: string; origin?: unknown; fromSaved?: boolean }>();
  store.transport.subscribe((batch) => last.set(batch.surfaceId, batch));
  const { call } = store.transport;
  const file = async (naming: boolean) => {
    const asked = { surface_id: ID, ...(naming && { include_conversation_id: true }) };
    return (await call("a2ui.state_export", asked)).text;
  };
  return { store, call, file, last };
}

describe("the stand-in of the saved states", () => {
  it("has the vectors of a file's origin", () => expect(cases.length).toBeGreaterThan(5));

  it.each(
    cases.map((one) => [one.why, one] as const),
  )("reads a file's origin: %s", async (_, one) => {
    const { call } = begin();
    const text = JSON.stringify({ ...VECTORS.base, ...one.with });
    const { drawable, reason, saved } = await call("a2ui.state_check", { text });
    expect([drawable, reason]).toEqual([one.answer.drawable, one.answer.reason]);
    if ("origin" in one.answer) expect(saved?.origin ?? null).toEqual(one.answer.origin);
  });

  it("writes the conversation's id only where it is asked for, and never keeper's own T3", async () => {
    const { store, file } = begin();
    const origin = { ...T3, t3_environment: "environment-1" };
    store.agent.upsert(ID, { components: COMPONENTS, state: {}, origin });
    const read = async (naming: boolean) => JSON.parse(await file(naming)).origin;
    expect(await read(true)).toEqual(T3);
    expect(await read(false)).toEqual({ told_by: "agent", agent: "Sedge" });
  });

  it("leaves out a name that holds the id, with the id", async () => {
    const { store, file } = begin();
    const origin = { ...T3, agent: "Sedge of THREAD-1" };
    store.agent.upsert(ID, { components: COMPONENTS, state: {}, origin });
    expect(JSON.parse(await file(true)).origin).toEqual(origin);
    expect(await file(false)).not.toMatch(/origin|thread-1/i);
  });

  it("remembers who drew a panel its agent draws again after the dismissal", async () => {
    const { store, call, last } = begin();
    store.agent.upsert(ID, { components: COMPONENTS, state: {}, origin: T3 });
    await call("a2ui.surface_delete", { surface_id: ID });
    store.agent.upsert(ID, { components: COMPONENTS, state: {} });
    expect(last.get(ID)?.origin).toEqual(T3);
    // Deleted by its agent it is gone, and the next of that name is another panel.
    store.agent.remove(ID);
    store.agent.upsert(ID, { components: COMPONENTS, state: {} });
    expect(last.get(ID)?.origin).toBeUndefined();
  });

  it("gives a panel of the strip no slot of the saved state's, and a dismissed one its own", async () => {
    const { store, call, file, last } = begin();
    store.agent.upsert(ID, { components: COMPONENTS, state: {}, slot: SLOT });
    const text = await file(false);
    store.agent.upsert(ID, { components: COMPONENTS, state: {} });
    await call("a2ui.surface_restore", { text, here: ID });
    await Promise.resolve();
    expect(last.get(ID)).toMatchObject({ fromSaved: true });
    expect(last.get(ID)?.slot).toBeUndefined();
    await call("a2ui.surface_delete", { surface_id: ID });
    await call("a2ui.surface_restore", { text, here: ID });
    await Promise.resolve();
    expect(last.get(ID)?.slot).toBe(SLOT);
  });
});
