/** What a person filtered among their recordings is held while keeper is open, and by no restart (INV-1). */
import { expect, it, vi } from "vitest";
import {
  filterRecordings,
  forgetRecordingsFilter,
  recordingsFilterStore,
} from "./recordings-filter";

it("begins with every recording once keeper is started anew", async () => {
  filterRecordings({ query: "harbor", tags: ["calls"], kind: "conversation" });
  expect(recordingsFilterStore.getState()).toMatchObject({ query: "harbor", durability: null });
  vi.resetModules();
  const anew = await import("./recordings-filter");
  expect(anew.recordingsFilterStore).not.toBe(recordingsFilterStore);
  expect(anew.recordingsFilterStore.getState()).toMatchObject({
    query: "",
    tags: [],
    kind: undefined,
  });
});

it("lists every recording again when the filters are cleared", () => {
  filterRecordings({ query: "harbor", participant: "Ada", startDate: "2026-12-01" });
  forgetRecordingsFilter();
  expect(recordingsFilterStore.getState()).toMatchObject({
    query: "",
    participant: "",
    startDate: null,
  });
});
