/**
 * Random lives of one page and what it tells Rust: typing, also while a save runs; saves that land late, or
 * after somebody else has written in the same file; editors that are closed and speak once more; notes that
 * are opened twice and count from one each time; people who come and go; discards, claims, reports that fail
 * and answers that never come. Every text begins with the name of who sits at the keyboard, and the
 * stand-in for Rust knows whose each turn is. So the promise is short: no words reach a turn of somebody
 * else, none of them are on the screen or offered in another's time, and what was typed is told, unless its
 * own author saved or discarded just that.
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
import type { ReportEditsVm } from "@/lib/ipc/gen/ReportEditsVm";
import {
  type HeldFile,
  HeldWords,
  holdFile,
  keptTextsStore,
  letGo,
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
  over = new Map<string, number>();
  say: (word: EditsWordVm) => void = () => {};
  fails = false;
  /** It answers nothing: what it was told it may have taken, or not. */
  hangs = false;
  taken = 0;

  turn = () => this.people.length;
  whose = (turn: number) => (turn === UNKNOWN ? "unknown" : this.people[turn - 1]);
  answer = () => ({
    page: 1,
    turn: this.turn(),
    texts: [...this.kept.values()]
      .filter(({ whose }) => whose === this.whose(this.turn()))
      .map(({ text }) => text),
    ofNobody: this.whose(this.turn()) === "unknown",
    strangers: false,
    unread: null,
  });
  /** What this page is told when somebody else comes, or what waits has changed. */
  look = () => this.say({ kind: "look", turn: this.turn() });

  take({ turn, texts, ended, refused }: EditReport): ReportEditsVm {
    if (this.fails) throw { code: "internal", message: "the disk is full" };
    const whose = this.whose(turn);
    for (const { id, version } of [...ended, ...refused]) {
      const key = `${whose} ${id}`;
      const kept = this.kept.get(key);
      if (kept !== undefined && kept.text.version > version) continue;
      this.kept.delete(key);
      this.over.set(key, Math.max(version, this.over.get(key) ?? 0));
    }
    for (const text of texts) {
      const key = `${whose} ${text.id}`;
      // The one rule this is about.
      expect([whose, "unknown"]).toContain(author(text.text));
      if ((this.over.get(key) ?? 0) >= text.version) continue;
      if ((this.kept.get(key)?.text.version ?? 0) < text.version) {
        this.kept.set(key, { whose, text });
      }
    }
    return { confirmedIds: texts.map((text) => text.id), failed: [], removalError: null };
  }
}

async function life(seed: number) {
  const roll = dice(seed);
  const rust = new Rust();
  const never = () => new Promise<never>(() => {});
  resetLeafDraftsForTest();
  resetKeptTextsForTest();
  vi.mocked(windowEditsOpen).mockImplementation(async (hears) => {
    rust.say = hears;
    return rust.hangs ? await never() : rust.answer();
  });
  vi.mocked(windowEditsLook).mockImplementation(async () =>
    rust.hangs ? await never() : rust.answer(),
  );
  vi.mocked(windowReportEdits).mockImplementation(async (report) => {
    rust.taken += 1;
    if (!rust.hangs) return rust.take(report);
    if (rust.taken % 2 === 0) rust.take(report);
    return await never();
  });
  let claimTokenSeq = 0;
  vi.mocked(windowClaimText).mockImplementation(async (_page, turn, id, version) => {
    const kept = rust.kept.get(`${rust.whose(turn)} ${id}`);
    if (turn !== rust.turn() || kept?.text.version !== version) return null;
    claimTokenSeq += 1;
    return { claimToken: claimTokenSeq, text: kept.text };
  });
  const { unmount } = renderHook(useCloseReport);
  await settle();
  const files = ["a", "b"];
  /** What was typed and not ended by its author, by its first words. */
  const alive = new Map<string, string>();
  /** The editors on the screen: what each holds. */
  let editors = new Map<string, { held: HeldFile; text: string }>();
  /** Those that are gone, and may speak once more: with the words they had, unless another one has them. */
  const gone: { held: HeldFile; text: string }[] = [];
  /** The saves that have not landed yet. */
  let saves: { held: HeldFile; text: string }[] = [];
  /** The openings of one note, each with how often it was changed. */
  let notes: { held: HeldWords; edit: number; text: string; is: string }[] = [];
  let shown = keptTextsStore.getState().editors;
  let n = 0;
  const person = () => rust.whose(rust.turn());
  const isTheirs = () => rust.whose(turnNow()) === person();
  const words = () => {
    n += 1;
    return `${person()} ${n}|`;
  };
  const comes = async (who: string) => {
    rust.people.push(who);
    await act(async () => rust.look());
    if (roll(2) === 0) await act(() => vi.advanceTimersByTimeAsync(2_000));
  };
  const open = (file: string) => {
    const held = holdFile("alpha", file, file, file);
    const before = editors.get(file);
    if (before !== undefined) gone.push({ held: before.held, text: "" });
    // What is unsaved of the file goes on in its new editor.
    editors.set(file, { held, text: held.draft?.draft ?? "" });
    return editors.get(file) as { held: HeldFile; text: string };
  };

  /** The person did something with an offered text: whoever had it has it no more. */
  const elsewhere = (offer: KeptTextVm) => {
    for (const one of [...gone, ...notes]) if (own(one.text) === own(offer.text)) one.text = "";
  };

  for (let step = 0; step < 60; step += 1) {
    const file = files[roll(2)];
    // A window whose key changed has taken its editors down.
    const now = keptTextsStore.getState().editors;
    if (now !== shown) {
      shown = now;
      gone.push(...editors.values());
      editors = new Map();
      notes = [];
    }
    const here = editors.get(file);
    const what = roll(14);
    if (what < 4) {
      // Whoever sits here types into what this window shows them.
      if (!isTheirs()) continue;
      const editor = here ?? open(file);
      editor.text = editor.text === "" ? words() : `${editor.text}.`;
      alive.set(own(editor.text), editor.text);
      editor.held.wrote = true;
      await act(async () => editor.held.write(editor.text, ""));
    } else if (what === 4 && here !== undefined) {
      alive.delete(own(here.text));
      here.text = "";
      await act(async () => here.held.discard());
    } else if (what === 5) {
      await comes(["ana", "bo", "ana", "bo", "unknown"][roll(5)]);
    } else if (what === 6) {
      rust.fails = roll(3) === 0;
      rust.hangs = roll(3) === 0;
      await act(() => vi.advanceTimersByTimeAsync(roll(2) * 6_000));
    } else if (what === 7) {
      const [offer] = keptTextsStore.getState().offers;
      if (offer === undefined || !isTheirs()) continue;
      if (offer.domain !== "alpha" || roll(3) === 0) {
        alive.delete(own(offer.text));
        elsewhere(offer);
        await act(async () => letGo(offer));
      } else if ((editors.get(offer.entryId)?.text ?? "") === "") {
        const turn = turnNow();
        const claimed = claimText(offer, turn);
        // Somebody else may come before the answer does.
        if (roll(3) === 0) await comes(person() === "ana" ? "bo" : "ana");
        await act(() => vi.advanceTimersByTimeAsync(16_000));
        const result = await claimed.catch(() => null);
        const text = result?.text ?? null;
        if (text !== null && turn === turnNow() && shown === keptTextsStore.getState().editors) {
          const editor = editors.get(offer.entryId) ?? open(offer.entryId);
          let isIn = false;
          await act(async () => {
            isIn = editor.held.putBack(text);
          });
          if (!isIn) continue;
          editor.text = text.text;
          elsewhere(text);
        }
      }
    } else if (what === 8 && isTheirs()) {
      // A note is opened again, typed in, and does not take it: now, or as it is closed.
      const last = notes[notes.length - 1];
      const note =
        last === undefined || roll(2) === 0
          ? { held: new HeldWords("note:v", "n", (text) => text), edit: 0, text: "", is: "" }
          : last;
      if (note !== last) notes.push(note);
      if (note.text === "") note.text = words();
      else note.text = `${note.text}.`;
      note.is = own(note.text);
      note.edit += 1;
      alive.set(note.is, note.text);
      if (roll(3) === 0) await comes(person() === "ana" ? "bo" : "ana");
      await act(async () => note.held.rescue(note.text, note.edit, roll(2) === 0));
    } else if (what === 9 && notes.length > 0) {
      // Whichever opening it is of: what it had by then is written.
      const note = notes[roll(notes.length)];
      if (alive.get(note.is) !== note.text) continue;
      alive.delete(note.is);
      note.text = "";
      await act(async () => note.held.saved(note.edit));
    } else if (what === 10 && here !== undefined && here.text !== "") {
      saves.push({ held: here.held, text: here.text });
    } else if (what === 11) {
      // Saves land, whoever is here and whatever was typed in the file since.
      const landed = saves;
      saves = [];
      for (const { held, text } of landed) {
        const isWhole = alive.get(own(text)) === text;
        const goesOn = [...editors.values(), ...gone].find((editor) => editor.held === held);
        await act(async () => held.saved(text));
        // An editor that has these words by now has them unsaved still: it did not hear of this.
        const others = [...editors.values()].some(
          (editor) => editor.held !== held && editor.text === text,
        );
        if (isWhole && !others) alive.delete(own(text));
        if (goesOn?.text === text) goesOn.text = "";
      }
    } else if (what === 12 && here !== undefined) {
      if (isTheirs()) open(file);
    } else if (what === 13 && gone.length > 0) {
      // What was typed in a live file comes late from its session, in an editor that is no more.
      const late = gone[roll(gone.length)];
      const whose = rust.whose(late.held.turn);
      if (whose === "unknown") continue;
      n += 1;
      late.text = late.text === "" ? `${whose} ${n}|late` : `${late.text}.`;
      alive.set(own(late.text), late.text);
      late.held.wrote = true;
      await act(async () => late.held.write(late.text, ""));
    } else await settle();
    for (const { draft } of leafDraftsStore.getState().listDrafts()) {
      expect(author(draft)).toBe(rust.whose(turnNow()));
    }
    for (const offer of keptTextsStore.getState().offers) {
      expect(author(offer.text)).toBe(rust.whose(turnNow()));
    }
    for (const [where, { held, text }] of editors) {
      if (keptTextsStore.getState().editors !== shown || text === "") continue;
      // What stands in an editor is what this window says is unsaved there.
      expect([where, held.draft?.draft]).toEqual([where, text]);
    }
  }
  rust.fails = false;
  rust.hangs = false;
  await act(() => vi.advanceTimersByTimeAsync(20_000));
  await settle();
  const there = new Set([...rust.kept.values()].map(({ text }) => text.text));
  expect([...alive.values()].filter((text) => !there.has(text))).toEqual([]);
  unmount();
  await settle();
}

it("joins no two people and loses no words, whatever comes in whatever order", async () => {
  const { KEEPER_TEST_LIVES: lives = 30, KEEPER_TEST_FROM: from = 1 } = process.env;
  for (let seed = Number(from); seed < Number(from) + Number(lives); seed += 1) {
    await life(seed).catch((error: unknown) => {
      throw new Error(`life ${seed}: ${error}`);
    });
  }
}, 60_000);
