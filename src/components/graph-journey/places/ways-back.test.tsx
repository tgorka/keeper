/**
 * The ways back come by themselves once the map stands (`ways-back.tsx`), over the real River: nobody
 * waits for them, and where they do not come Back and Forward work as they are.
 */
import { fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { back, enter, gate, opened, rig, settle } from "@/test/river-map-rig";
import { placesPort } from "../../../../dev/river-places-fixture";
import { WAYS_BACK } from "../pressed";
import type { HistoryChange } from "./contract";

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

const narrow = () => screen.queryByRole("button", { name: "Places behind" });

it("leaves the map whole when they do not come, and says nothing", async () => {
  const load = vi.spyOn(WAYS_BACK, "load").mockRejectedValue(new Error("no such file"));
  rig();
  await opened();
  await waitFor(() => expect(load).toHaveBeenCalled());
  await settle();
  expect(narrow()).toBeNull();
  expect(screen.queryByRole("alert")).toBeNull();
  await enter("Notes");
  fireEvent.click(back());
  await screen.findByRole("list", { name: "All drives entries" });
});

it("are asked for once the map stands, and write where the person went meanwhile", async () => {
  const load = vi.spyOn(WAYS_BACK, "load");
  const slow = gate((operation) => operation === "graph.river");
  slow.rig();
  slow.shut();
  const sent: HistoryChange[] = [];
  const doc = { off: false, visits: [] };
  const history = {
    doc: { get: () => doc, subscribe: () => () => {} },
    change: async (change: HistoryChange) => void sent.push(change),
  };
  const map = opened({ port: { ...placesPort(), history } });
  await settle();
  expect(load).not.toHaveBeenCalled();
  await slow.open();
  await map;
  await enter("Notes");
  await waitFor(() => expect(narrow()).toBeInTheDocument());
  await waitFor(() => expect(sent).toHaveLength(1));
  expect(sent[0]).toMatchObject({ kind: "visit", visit: { title: "Notes" } });
});
