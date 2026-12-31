/** On which panels the person's last press failed, whoever is there to hear it (D-125, *On the River*). */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { type A2uiMirror, createA2uiMirror } from "@/lib/stores/a2ui-mirror";
import { A2UI_CATALOG_ID } from "@/lib/stores/a2ui-transport";
import { pressRefused, unsentOf } from "./unsent";

const COMPONENTS = [{ id: "root", component: "Button", label: "Send" }];
let store: ReturnType<typeof createMemoryA2uiTransport>;
let mirror: A2uiMirror;
const press = (id = "birds") =>
  mirror.emitAction(id, { event: "send", sourceComponentId: "root", context: {} });
const settled = () => new Promise((resolve) => setTimeout(resolve));
const failed = async () => {
  store.failActions("offline");
  await settled();
};
const said = () => Object.keys(unsentOf(mirror).getState());

beforeEach(() => {
  store = createMemoryA2uiTransport({ holdActions: true });
  store.agent.upsert("birds", { components: COMPONENTS });
  store.agent.upsert("tides", { components: COMPONENTS });
  mirror = createA2uiMirror(store.transport, { report: vi.fn() });
  mirror.start();
  unsentOf(mirror);
});
afterEach(() => mirror.dispose());

describe("a press that fails", () => {
  it("is told of its own panel, however late, until the next press on it", async () => {
    press();
    expect(said()).toEqual([]);
    await failed();
    expect(said()).toEqual(["birds"]);
    press("tides");
    expect(said()).toEqual(["birds"]);
    press();
    expect(said()).toEqual([]);
    store.releaseActions();
    await settled();
    expect(said()).toEqual([]);
  });

  it("is not lost to the errors that come after it, however many", async () => {
    press();
    await failed();
    for (let n = 0; n < 250; n += 1) mirror.recordError("birds", "BATCH_REFUSED", `${n}`);
    expect(mirror.store.getState().errors.some(({ code }) => code === "ACTION_FAILED")).toBe(false);
    expect(said()).toEqual(["birds"]);
  });

  it("goes with its panel, and says nothing of a new one under the id", async () => {
    press();
    await failed();
    store.agent.remove("birds");
    expect(said()).toEqual([]);
    store.agent.upsert("birds", { components: COMPONENTS });
    expect(said()).toEqual([]);
  });

  it("says nothing of a new panel though the old one's press fails only then", async () => {
    press();
    store.agent.remove("birds");
    store.agent.upsert("birds", { components: COMPONENTS });
    await failed();
    const { errors } = mirror.store.getState();
    expect(errors[errors.length - 1]?.code).toBe("ACTION_FAILED");
    expect(said()).toEqual([]);
  });

  it.each([
    ["before it was replaced", true],
    ["after that", false],
  ])("tells a panel that took another's place in one batch: the press failed %s", async (_, first) => {
    press();
    if (first) await failed();
    const revision = (store.agent.peek("birds")?.revision ?? 0) + 1;
    mirror.receive({
      surfaceId: "birds",
      revision,
      messages: [
        { version: "1.0", deleteSurface: { surfaceId: "birds" } },
        { version: "1.0", createSurface: { surfaceId: "birds", catalogId: A2UI_CATALOG_ID } },
        { version: "1.0", updateComponents: { surfaceId: "birds", components: COMPONENTS } },
      ] as never,
    });
    expect(mirror.store.getState().surfaces.birds?.revision).toBe(revision);
    if (!first) await failed();
    expect(said()).toEqual([]);
  });

  it("stays over a redraw: it is the same panel", async () => {
    press();
    await failed();
    store.agent.upsert("birds", { components: [...COMPONENTS] });
    expect(said()).toEqual(["birds"]);
  });

  it("is told at once where nothing of it was sent, and counts up on a second refusal", () => {
    pressRefused(mirror, "birds");
    const first = unsentOf(mirror).getState().birds;
    expect(first).toBeGreaterThan(0);
    pressRefused(mirror, "birds");
    const second = unsentOf(mirror).getState().birds;
    expect(second).toBeGreaterThan(first ?? 0);
  });
});
