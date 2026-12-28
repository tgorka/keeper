/**
 * This page's close report under Rust's word that keeper quits or locks, and what the page answers. The
 * test mocks `windowEditsOpen`, `windowEditsTold` and `windowReportEdits` of `@/lib/ipc/client`, and has
 * fake timers.
 */
import { vi } from "vitest";
import { startCloseReport } from "@/lib/close-report";
import { resetDraftWritesForTest } from "@/lib/draft-writes";
import { windowEditsOpen, windowEditsTold, windowReportEdits } from "@/lib/ipc/client";
import type { EditsWordVm } from "@/lib/ipc/gen/EditsWordVm";
import { resetKeptTextsForTest } from "@/lib/kept-texts";

const PAGE = 7;

export async function pageThatEnds() {
  resetKeptTextsForTest();
  resetDraftWritesForTest();
  let say!: (word: EditsWordVm) => void;
  vi.mocked(windowEditsOpen).mockImplementation(async (hears) => {
    say = hears;
    return { page: PAGE, turn: 3, texts: [], ofNobody: false, strangers: false, unread: null };
  });
  vi.mocked(windowReportEdits).mockImplementation(async (report) => ({
    confirmedIds: report.texts.map((text) => text.id),
    failed: [],
    removalError: null,
  }));
  vi.mocked(windowEditsTold).mockReset().mockResolvedValue(undefined);
  const report = startCloseReport();
  await vi.advanceTimersByTimeAsync(0);
  return {
    quits: (token: number) => say({ kind: "quitting", page: PAGE, token }),
    locks: (token: number) => say({ kind: "locking", page: PAGE, token }),
    /** What the page answered to `token`: whether all it had is written, `null` while it has not said. */
    said: (token: number): boolean | null => {
      const answers = vi.mocked(windowEditsTold).mock.calls.filter(([, of]) => of === token);
      if (answers.length > 1) throw new Error("the page answered twice");
      return answers[0]?.[2] ?? null;
    },
    stop: () => report.stop(),
  };
}
