/** A workflow's draft is in the browser's store: the page says so, and says where it is not. */
import { beforeEach, expect, it, vi } from "vitest";
import { writeAllNow } from "@/lib/draft-writes";
import {
  clearStartDraft,
  EMPTY_START_DRAFT,
  loadStartDraft,
  saveStartDraft,
} from "@/lib/places/workflows-form";
import { memory } from "@/test/answer-rig";

const draft = (workflow: string) => ({ ...EMPTY_START_DRAFT, workflow });

beforeEach(() => {
  vi.stubGlobal("localStorage", memory());
});

it("says nothing against a draft that another window cleared or wrote on", async () => {
  saveStartDraft("t", draft("triage"));
  expect(await writeAllNow("quit")).toBe(true);
  localStorage.clear();
  expect(await writeAllNow("quit")).toBe(true);
});

it("does not call a draft kept that the store did not take, until it does or the draft is gone", async () => {
  vi.spyOn(localStorage, "setItem").mockImplementationOnce(() => {
    throw new Error("full");
  });
  saveStartDraft("t", draft("triage"));
  expect(loadStartDraft("t").workflow).toBe("");
  expect(await writeAllNow("quit")).toBe(false);
  saveStartDraft("t", draft("triage it"));
  expect(await writeAllNow("quit")).toBe(true);
  vi.spyOn(localStorage, "setItem").mockImplementationOnce(() => {
    throw new Error("full");
  });
  saveStartDraft("t", draft("again"));
  clearStartDraft("t");
  expect(await writeAllNow("quit")).toBe(true);
});
