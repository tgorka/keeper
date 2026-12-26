/**
 * Random lives of one page and what it tells Rust: typing, saves that come late or fail, notes, people who
 * come and go, discards, claims, reports that fail. Every text begins with the name of who sits at the
 * keyboard, and the stand-in for Rust knows whose each turn is. So the promise is short: no words reach a
 * turn of somebody else, none of them are on the screen or offered in another's time, and what was typed
 * is told, unless its own author saved or discarded it.
 *
 * Rust's half of the same is `keeper/src/kept_texts_tests.rs`.
 */
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { useCloseReport } from "@/hooks/use-close-report";
import { claimText } from "@/lib/close-report";
import {
  type EditReport,
  windowClaimText,
  windowEditsLook,
  windowEditsOpen,
  windowReportEdits,
} from "@/lib/ipc/client";
import type { EditsWordVm } from "@/lib/ipc/gen/EditsWordVm";
import type { KeptTextVm } from "@/lib/ipc/gen/KeptTextVm";
import {
  keepNote,
  keptTextsStore,
  letGo,
  noteSaved,
  putBack,
  resetKeptTextsForTest,
  turnNow,
  UNKNOWN,
} from "@/lib/kept-texts";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";

vi.mock("sonner", () => ({
  toast: { error: vi.fn(), info: vi.fn(), warning: vi.fn(), dismiss: vi.fn() },
}));
vi.mock("@/lib/ipc/client", async (real) => ({
  ...(await real<typeof import("@/lib/ipc/client")>()),
  windowClaimText: vi.fn(),
  windowEditsOpen: vi.fn(),
  windowEditsLook: vi.fn(),
  windowEditsTold: vi.fn(async () => {}),
  windowReportEdits: vi.fn(),
  windowUnclaimText: vi.fn(async () => {}),
}));

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("__TAURI_INTERNALS__", {});
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const settle = async () => {
  for (let turn = 0; turn < 5; turn += 1) await act(() => vi.advanceTimersByTimeAsync(0));
};
const author = (text: string) => text.split(" ")[0];
const own = (text: string) => text.split("|")[0];

function dice(seed: number) {
  let state = (seed * 2_654_435_761) >>> 0 || 1;
  return (sides: number) => {
    state = Math.imul(state ^ (state >>> 15), 2_246_822_507) >>> 0;
    state = (state ^ (state >>> 13)) >>> 0;
    return state % sides;
  };
}

/** Rust as this page sees it: whose each turn is, and what is kept for them. */
class Rust {
  people = ["ana"];
  kept = new Map<string, { whose: string; text: KeptTextVm }>();
  over = new Set<string>();
  say: (word: EditsWordVm) => void = () => {};
  fails = false;

  turn = () => this.people.length;
  whose = (turn: number) => (turn === UNKNOWN ? "unknown" : this.people[turn - 1]);
  answer = () => ({
    page: 1,
    turn: this.turn(),
    texts: [...this.kept.values()]
      .filter(({ whose }) => whose === this.whose(this.turn()))
      .map(({ text }) => text),
    strangers: false,
    unread: null,
  });

  take({ turn, texts, ended, refused }: EditReport) {
    if (this.fails) throw { code: "internal", message: "the disk is full" };
    const whose = this.whose(turn);
    for (const { id, version } of [...ended, ...refused]) {
      const key = `${whose} ${id}`;
      const kept = this.kept.get(key);
      if (kept !== undefined && kept.text.version > version) continue;
      this.kept.delete(key);
      this.over.add(key);
    }
    for (const text of texts) {
      const key = `${whose} ${text.id}`;
      // The one rule this is about.
      expect([whose, "unknown"]).toContain(author(text.text));
      if (this.over.has(key)) continue;
      if ((this.kept.get(key)?.text.version ?? 0) < text.version) {
        this.kept.set(key, { whose, text });
      }
    }
  }
}

async function life(seed: number) {
  const roll = dice(seed);
  const rust = new Rust();
  resetLeafDraftsForTest();
  resetKeptTextsForTest();
  vi.mocked(windowEditsOpen).mockImplementation(async (hears) => {
    rust.say = hears;
    return rust.answer();
  });
  vi.mocked(windowEditsLook).mockImplementation(async () => rust.answer());
  vi.mocked(windowReportEdits).mockImplementation(async (report) => rust.take(report));
  vi.mocked(windowClaimText).mockImplementation(async (_page, turn, id, version) => {
    const kept = rust.kept.get(`${rust.whose(turn)} ${id}`);
    return turn === rust.turn() && kept?.text.version === version ? kept.text : null;
  });
  const { unmount } = renderHook(useCloseReport);
  await settle();
  const store = leafDraftsStore.getState();
  const files = ["a", "b"];
  /** What was typed and not ended by its author, by its first words. */
  const alive = new Map<string, string>();
  /** The editors on the screen: what each holds, and the turn it began in. */
  let editors = new Map<string, { turn: number; text: string }>();
  let shown = keptTextsStore.getState().editors;
  let n = 0;
  const person = () => rust.whose(rust.turn());
  const write = (file: string, turn: number, text: string) =>
    store.setDraft({
      domain: "alpha",
      entryId: file,
      nodeId: file,
      name: file,
      draft: text,
      baseText: "",
      turn,
    });

  for (let step = 0; step < 50; step += 1) {
    const file = files[roll(2)];
    const act_ = roll(10);
    // A window whose key changed has taken its editors down. One may speak once more after that.
    const now = keptTextsStore.getState().editors;
    if (now !== shown) {
      shown = now;
      const late = [...editors][0];
      editors = new Map();
      if (late !== undefined && roll(2) === 0) {
        const [where, { turn, text }] = late;
        const more = `${text}.`;
        if (alive.has(own(text))) alive.set(own(text), more);
        await act(async () => write(where, turn, more));
      }
    }
    const here = editors.get(file);
    if (act_ < 4) {
      // Whoever sits here types into what this window shows them.
      const turn = here?.turn ?? turnNow();
      if (rust.whose(turn) !== person()) continue;
      n += 1;
      const text = here === undefined ? `${person()} ${n}|` : `${here.text}.`;
      editors.set(file, { turn, text });
      alive.set(own(text), text);
      await act(async () => write(file, turn, text));
    } else if (act_ === 4 && here !== undefined) {
      editors.delete(file);
      alive.delete(own(here.text));
      await act(async () => store.clearDraft("alpha", file));
    } else if (act_ === 5) {
      rust.people.push(["ana", "bo", "ana", "bo", "unknown"][roll(5)]);
      await act(async () => rust.say({ kind: "look" }));
    } else if (act_ === 6) {
      rust.fails = roll(2) === 0;
      if (!rust.fails) await act(() => vi.advanceTimersByTimeAsync(5_000));
    } else if (act_ === 7) {
      const [offer] = keptTextsStore.getState().offers;
      if (offer === undefined) continue;
      expect(author(offer.text)).toBe(rust.whose(turnNow()));
      if (offer.domain.startsWith("note") || roll(3) === 0) {
        alive.delete(own(offer.text));
        await act(async () => letGo(offer));
      } else if (!editors.has(offer.entryId)) {
        const turn = turnNow();
        const claimed = claimText(offer, turn);
        // Somebody else may come before the answer does.
        if (roll(3) === 0) {
          rust.people.push(person() === "ana" ? "bo" : "ana");
          await act(async () => rust.say({ kind: "look" }));
          await settle();
        }
        const text = await claimed;
        if (text !== null && turn === turnNow()) {
          editors.set(offer.entryId, { turn, text: text.text });
          await act(async () => putBack(text, turn));
        }
      }
    } else if (act_ === 8 && rust.whose(turnNow()) === person()) {
      // A note that takes no words, and perhaps does so after somebody else has come.
      n += 1;
      const [turn, text] = [turnNow(), `${person()} ${n}|`];
      alive.set(own(text), text);
      if (roll(2) === 0) {
        rust.people.push(person() === "ana" ? "bo" : "ana");
        await act(async () => rust.say({ kind: "look" }));
      }
      await act(async () => keepNote(turn, "vault", `n${n}`, text, 1));
      if (roll(3) === 0) {
        alive.delete(own(text));
        await act(async () => noteSaved(turn, "vault", `n${n}`, 1));
      }
    } else await settle();
    for (const { draft } of leafDraftsStore.getState().listDrafts()) {
      expect(author(draft)).toBe(rust.whose(turnNow()));
    }
  }
  rust.fails = false;
  await act(() => vi.advanceTimersByTimeAsync(10_000));
  await settle();
  const there = new Set([...rust.kept.values()].map(({ text }) => text.text));
  expect([...alive.values()].filter((text) => !there.has(text))).toEqual([]);
  unmount();
  await settle();
}

it("joins no two people and loses no words, whatever comes in whatever order", async () => {
  const lives = Number(process.env.KEEPER_TEST_LIVES ?? 60);
  for (let seed = 1; seed <= lives; seed += 1) {
    await life(seed).catch((error: unknown) => {
      throw new Error(`life ${seed}: ${error}`);
    });
  }
}, 60_000);
