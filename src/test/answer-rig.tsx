/**
 * A window of keeper's and keeper itself behind it, for what a person types and does not save: which texts keeper's disk has, whose turn
 * it is, and what the page answers when keeper quits. The test that uses it mocks `@/lib/ipc/client` as `src/test/editors-answer.test.tsx` does.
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
import { keptTextsStore, resetKeptTextsForTest } from "@/lib/kept-texts";
import { accountsStore } from "@/lib/stores/accounts";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import { attachmentsStore } from "@/lib/stores/attachments";
import { outboxStore } from "@/lib/stores/outbox";
import { resetDraftedForTest } from "@/lib/stores/proposed-drafts";
import { recordingMetaStore } from "@/lib/stores/recording-meta";

export const [ANA, BO] = [3, 4];
/** A text on keeper's disk. `heldBy` is the page that has it in an editor, by its number: no other one is offered it then. */
interface OnDisk {
  turn: number;
  text: KeptTextVm;
  heldBy?: number;
}
/** keeper's own half (`kept_texts.rs`): whose turn it is, what its disk has, and whether it takes any more. */
export const keeper = {
  turn: ANA,
  disk: new Map<string, OnDisk>(),
  /** What was said to be over, up to which version: also of a text that comes only after it. */
  over: new Map<string, number>(),
  isFull: false,
  /** The writes that wait for the disk, while it takes its time. */
  waits: null as (() => void)[] | null,
  pages: new Map<number, (said: EditsWordVm) => void>(),
  next: 7,
  say: (_: EditsWordVm) => {},
};
const onDisk = () => [...keeper.disk.values()].filter(({ turn }) => turn === keeper.turn);

type Report = Parameters<typeof ipc.windowReportEdits>[0];
function takes({ page, turn, texts, ended, refused, loose }: Report) {
  if (keeper.isFull) {
    const failed = texts.map(({ id, name }) => ({ id, name, reason: "the disk is full" }));
    return { confirmedIds: [], failed, removalError: null };
  }
  const { disk, over } = keeper;
  for (const text of texts) {
    const isOld =
      text.version <= Math.max(over.get(text.id) ?? 0, disk.get(text.id)?.text.version ?? 0);
    if (!isOld) disk.set(text.id, { turn, text, heldBy: page });
  }
  for (const { id, version } of [...ended, ...refused]) {
    over.set(id, Math.max(version, over.get(id) ?? 0));
    if ((disk.get(id)?.text.version ?? 0) <= version) disk.delete(id);
  }
  for (const id of loose) delete disk.get(id)?.heldBy;
  // What is in no editor any more is offered from now on, and what one page refused no more: keeper says so to its pages.
  if (loose.length + refused.length > 0) {
    setTimeout(() => {
      for (const say of keeper.pages.values()) say({ kind: "look", turn: keeper.turn });
    });
  }
  return { confirmedIds: texts.map(({ id }) => id), failed: [], removalError: null };
}

const PAGE = 7;
/** What `page` is offered: also what a page has that is gone by now. */
const opened = (page: number) => ({
  page,
  turn: keeper.turn,
  texts: onDisk()
    .filter(({ heldBy }) => heldBy === undefined || heldBy === page || !keeper.pages.has(heldBy))
    .map(({ text }) => text),
  ofNobody: false,
  strangers: false,
  unread: null,
});
/** keeper answers its pages: there is one, and `next` says the number of another that opens. */
function serves() {
  vi.mocked(ipc.windowEditsOpen).mockImplementation(async (hears) => {
    const page = keeper.next;
    // The page that had this number is gone, and holds nothing.
    for (const one of keeper.disk.values()) if (one.heldBy === page) delete one.heldBy;
    keeper.pages.set(page, hears);
    if (page === PAGE) keeper.say = hears;
    return opened(page);
  });
  vi.mocked(ipc.windowEditsLook).mockImplementation(async (page) => opened(page));
  vi.mocked(ipc.windowReportEdits).mockImplementation(
    async (report) =>
      await new Promise((done) => {
        const take = () => done(takes(report));
        if (keeper.waits === null) take();
        else keeper.waits.push(take);
      }),
  );
}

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

/** Ask the page as keeper quits: whether it says that all is kept. */
export async function asked(kind: "quitting" | "locking", page = PAGE) {
  vi.mocked(ipc.windowEditsTold).mockClear();
  await act(async () => keeper.pages.get(page)?.({ kind, page, token: 1 }));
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
export const kept = () => onDisk().map(({ text: { name, text } }) => [name, text]);

/** Time goes on by `ms`: more than the pause after which what was typed is written. */
export const pauses = (ms = 500) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));

/** How far what was typed is on its way to the disk, as the person saves it, sends it or gives it up. */
export const MOMENTS = [
  "after keeper asked for it",
  "once it is written",
  "while its write is under way",
  "just as it was typed",
] as const;
/** `typing` in `page`, and at `moment` `then` something else; wait until all is over: what was offered here since. */
export async function at(
  moment: (typeof MOMENTS)[number],
  typing: () => unknown,
  then: () => unknown,
  page = PAGE,
): Promise<string[]> {
  if (moment === "while its write is under way") keeper.waits = [];
  typing();
  if (moment === "after keeper asked for it") {
    // keeper was about to quit, and the person stayed.
    expect(await asked("quitting", page)).toBe(true);
    expect(kept()).toHaveLength(1);
  } else if (moment === "once it is written") {
    await pauses();
    expect(kept()).toHaveLength(1);
  } else if (moment === "while its write is under way") {
    await pauses();
    expect(keeper.waits).toHaveLength(1);
    expect(kept()).toEqual([]);
  }
  const offered: string[] = [];
  const stop = keptTextsStore.subscribe(({ offers }) => {
    offered.push(...offers.map(({ text }) => text));
  });
  await then();
  await settled();
  const late = keeper.waits ?? [];
  keeper.waits = null;
  for (const take of late) take();
  await pauses(2_000);
  stop();
  return offered;
}

/** How many texts and files this page has that are not safe on this disk. */
export async function total(): Promise<number> {
  const { files = 0, drafts = 0 } = await counted();
  return files + drafts;
}
/** The writes that wait for the disk land there. */
export async function land() {
  const late = keeper.waits ?? [];
  keeper.waits = null;
  for (const take of late) take();
  await settled();
}
/** Words count from the key until the disk has them, and no longer: `write` types some, others each time. */
export async function countsUntilWritten(write: (more: string) => void) {
  expect(await total(), "nothing was typed").toBe(0);
  // Before the first word: that of a file is handed over at once.
  keeper.waits = [];
  write("");
  expect(await total(), "typed and not written yet").toBe(1);
  await pauses();
  expect(keeper.waits.length).toBeGreaterThan(0);
  expect(await total(), "the write is under way").toBe(1);
  await land();
  expect(await total(), "written").toBe(0);
  write("!");
  expect(await total(), "typed on since it was written").toBe(1);
  keeper.isFull = true;
  await pauses(2_000);
  expect(await total(), "the disk refused it").toBe(1);
  keeper.isFull = false;
  await pauses(6_000);
  expect(await total(), "written after all").toBe(0);
}
/** What was typed is over by `leave`, while its write is under way: it counts no more, and does not come back with the write. */
export async function isOverAtOnce(leave: () => unknown) {
  keeper.waits = [];
  await pauses();
  expect(keeper.waits.length).toBeGreaterThan(0);
  expect(await total()).toBe(1);
  await leave();
  await settled();
  expect(await total(), "settled").toBe(0);
  await land();
  await pauses(2_000);
  expect(await total()).toBe(0);
  expect(kept()).toEqual([]);
}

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
  vi.useFakeTimers({ shouldAdvanceTime: true, advanceTimeDelta: 2 });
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
  Object.assign(keeper, { turn: ANA, isFull: false, waits: null, next: PAGE });
  for (const all of [keeper.disk, keeper.over, keeper.pages]) all.clear();
  serves();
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
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
}
