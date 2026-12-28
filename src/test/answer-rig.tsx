/**
 * A window of keeper's and keeper itself behind it, for what a person types and does not save: which texts keeper's disk has, whose turn
 * it is, and what the page answers when keeper quits or locks. The test that uses it mocks `@/lib/ipc/client` as `src/test/editors-answer.test.tsx` does.
 */
import { act, cleanup, fireEvent, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { expect, vi } from "vitest";
import { KeptTextView } from "@/components/kept-text-view";
import { useCloseReport } from "@/hooks/use-close-report";
import { useEditorsKey } from "@/hooks/use-turn";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { resetDraftWritesForTest } from "@/lib/draft-writes";
import * as ipc from "@/lib/ipc/client";
import type { EditsWordVm } from "@/lib/ipc/gen/EditsWordVm";
import type { KeptTextVm } from "@/lib/ipc/gen/KeptTextVm";
import { resetKeptAccountsForTest } from "@/lib/kept-accounts";
import { resetKeptBetweenForTest } from "@/lib/kept-between";
import { resetKeptTextsForTest } from "@/lib/kept-texts";
import { accountsStore } from "@/lib/stores/accounts";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import { attachmentsStore } from "@/lib/stores/attachments";
import { outboxStore } from "@/lib/stores/outbox";
import { resetDraftedForTest } from "@/lib/stores/proposed-drafts";
import { recordingMetaStore } from "@/lib/stores/recording-meta";

export const [ANA, BO] = [3, 4];
/** keeper's own half: whose turn it is, what its disk has, and whether it takes any more. */
export const keeper = {
  turn: ANA,
  disk: new Map<string, { turn: number; text: KeptTextVm }>(),
  isFull: false,
  say: (_: EditsWordVm) => {},
};
const offered = () =>
  [...keeper.disk.values()].flatMap(({ turn, text }) => (turn === keeper.turn ? [text] : []));
const opened = () => ({
  page: 7,
  turn: keeper.turn,
  texts: offered(),
  ofNobody: false,
  strangers: false,
  unread: null,
});

/** A window of keeper's: what a person writes in goes down with their turn. */
export function Page({ children }: { children?: ReactNode }) {
  useCloseReport();
  return (
    <>
      <div key={useEditorsKey()}>{children}</div>
      <KeptTextView />
    </>
  );
}
export const type = (field: HTMLElement, value: string) =>
  fireEvent.input(field, { target: { value } });
export const settled = () => act(async () => void (await new Promise((done) => setTimeout(done))));

/** Ask the page as keeper quits or locks: whether it says that all is kept. */
export async function asked(kind: "quitting" | "locking") {
  vi.mocked(ipc.windowEditsTold).mockClear();
  await act(async () => keeper.say({ kind, page: 7, token: 1 }));
  await waitFor(() => expect(ipc.windowEditsTold).toHaveBeenCalled());
  return vi.mocked(ipc.windowEditsTold).mock.lastCall?.[2];
}
/** Ask the page as `keeper-cli app safe-to-close` does: what it has at this moment that is not safe on this disk. */
export async function counted() {
  vi.mocked(ipc.windowEditsCounted).mockClear();
  await act(async () => keeper.say({ kind: "count", page: 7, token: 2 }));
  const [page, token, turn, files, drafts] = vi.mocked(ipc.windowEditsCounted).mock.lastCall ?? [];
  expect([page, token, turn]).toEqual([7, 2, keeper.turn]);
  return { files, drafts };
}
export const kept = () => offered().map(({ name, text }) => [name, text]);

/** `localStorage` as a browser has it; Node's own is not there without a file. It outlives a page. */
export function memory(): Storage {
  const all = new Map<string, string>();
  return {
    get length() {
      return all.size;
    },
    key: (at) => [...all.keys()][at] ?? null,
    getItem: (key) => all.get(key) ?? null,
    setItem: (key, value) => void all.set(key, value),
    removeItem: (key) => void all.delete(key),
    clear: () => all.clear(),
  };
}

/** Answers of the Core API by operation; one that is not here stays unanswered. */
export const core = (answers: Record<string, unknown>) =>
  ({
    call: (operation: string) =>
      operation in answers ? Promise.resolve(answers[operation]) : new Promise(() => {}),
    watch: () => ({ stop: () => {} }),
  }) as unknown as CoreClient;
/** An account signed in to a messenger here. */
export const account = (accountId: string, userId: string) => ({
  accountId,
  userId,
  homeserverUrl: "https://h/",
  hueIndex: 0,
  provider: "password" as const,
});

/** Before each test: a keeper that Ana works in, with one account of hers signed in and an empty disk. */
export function begins() {
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  vi.stubGlobal("localStorage", memory());
  resetKeptAccountsForTest();
  resetKeptBetweenForTest();
  accountsStore.getState().hydrateAll([]);
  accountsStore.getState().hydrateAll([account("a", "@ana:h")]);
  vi.spyOn(console, "debug").mockImplementation(() => {});
  resetDraftWritesForTest();
  resetKeptTextsForTest();
  resetCoreClientForTest(core({}));
  Object.assign(keeper, { turn: ANA, disk: new Map(), isFull: false });
  vi.mocked(ipc.windowEditsOpen).mockImplementation(async (hears) => {
    keeper.say = hears;
    return opened();
  });
  vi.mocked(ipc.windowEditsLook).mockImplementation(async () => opened());
  vi.mocked(ipc.windowReportEdits).mockImplementation(async (report) => {
    const { turn, texts, ended, refused, loose } = report;
    if (keeper.isFull) {
      const failed = texts.map(({ id, name }) => ({ id, name, reason: "the disk is full" }));
      return { confirmedIds: [], failed, removalError: null };
    }
    for (const text of texts) keeper.disk.set(text.id, { turn, text });
    for (const { id } of [...ended, ...refused]) keeper.disk.delete(id);
    // What is in no editor any more is offered from now on: keeper says so to its pages.
    if (loose.length > 0) setTimeout(() => keeper.say({ kind: "look", turn: keeper.turn }));
    return { confirmedIds: texts.map(({ id }) => id), failed: [], removalError: null };
  });
}

/** After each test. */
export async function ends() {
  cleanup();
  agentSessionsStore.setState({ newDraft: null });
  recordingMetaStore.getState().consume();
  outboxStore.getState().clear();
  attachmentsStore.getState().clear();
  resetDraftedForTest();
  resetCoreClientForTest();
  await settled();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
}
