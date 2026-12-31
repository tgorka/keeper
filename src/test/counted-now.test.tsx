/**
 * What `keeper-cli app safe-to-close` counts of a page (`close-edits.ts`'s `countNow`), beside the editors of
 * `editors-answer.test.tsx`: words that this disk has not, as they are at the moment of the question.
 */
import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { keepBeside } from "@/components/approval/own-drafts";
import { Composer } from "@/components/chat/composer";
import { clearChatDraft, writeChatDraft } from "@/components/companion-chat/draft-storage";
import { clearRoomDraft, writeRoomDraft } from "@/components/rooms/room-draft-storage";
import { saveNote } from "@/hooks/use-notes-body";
import { editCounts } from "@/lib/close-edits";
import * as ipc from "@/lib/ipc/client";
import { goesOn, threadText } from "@/lib/kept-between";
import { HeldWords, holdFile, TYPED } from "@/lib/kept-texts";
import { saveStartDraft } from "@/lib/places/workflows-form";
import { attachmentsStore } from "@/lib/stores/attachments";
import {
  adoptBodySubscription,
  applyBodyBatch,
  dropNoteDocument,
  editBuffer,
  openNoteDocument,
  readNoteDocument,
} from "@/lib/stores/notes-editor";
import { keepUnsent } from "@/lib/stores/outbox";
import {
  begins,
  counted,
  countsUntilWritten,
  ends,
  isOverAtOnce,
  keeper,
  kept,
  land,
  memory,
  Page,
  pauses,
  settled,
  type,
} from "./answer-rig";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof ipc>()),
  windowEditsOpen: vi.fn(),
  windowEditsLook: vi.fn(),
  windowEditsTold: vi.fn(async () => {}),
  windowEditsCounted: vi.fn(async () => {}),
  windowReportEdits: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
  notesSave: vi.fn(),
  saveDraft: vi.fn(async () => {}),
  clearDraft: vi.fn(async () => false),
  mirrorDraft: vi.fn(async () => {}),
}));
vi.mock("sonner", () => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), info: vi.fn(), dismiss: vi.fn() }),
}));

const NOTHING = { files: 0, drafts: 0 };
const ONE = { files: 0, drafts: 1 };
const open = async (children?: React.ReactNode) => {
  render(<Page>{children}</Page>);
  await settled();
  expect(await counted()).toEqual(NOTHING);
};

beforeEach(begins);
afterEach(ends);

it("is a field that nobody registered, until its words are gone", async () => {
  await open(<input aria-label="Stray" />);
  const field = screen.getByRole("textbox", { name: "Stray" });
  field.focus();
  type(field, "half a name");
  expect(await counted()).toEqual(ONE);
  // Asked twice it is there still.
  expect(await counted()).toEqual(ONE);
  type(field, "");
  expect(await counted()).toEqual(NOTHING);
});

describe("a message in a chat", () => {
  const message = async () => {
    await open(<Composer accountId="a" roomId="!r" draftLabel="Crew" onSend={vi.fn()} />);
    return screen.getByRole("textbox", { name: "Message" });
  };

  it("counts from the first letter until the disk has said that it has it", async () => {
    const field = await message();
    let lands = () => {};
    vi.mocked(ipc.saveDraft).mockReturnValueOnce(new Promise((ok) => (lands = ok)));
    type(field, "half a thought");
    expect(ipc.saveDraft).not.toHaveBeenCalled();
    expect(await counted()).toEqual(ONE);
    await pauses(400);
    expect(ipc.saveDraft).toHaveBeenCalledTimes(1);
    expect(await counted()).toEqual(ONE);
    lands();
    await settled();
    expect(await counted()).toEqual(NOTHING);
  });

  it("counts for as long as the disk refuses it", async () => {
    const field = await message();
    vi.mocked(ipc.saveDraft).mockRejectedValueOnce(new Error("the disk is full"));
    type(field, "half a thought");
    await pauses(400);
    expect(await counted()).toEqual(ONE);
    type(field, "half a thought more");
    await pauses(400);
    expect(await counted()).toEqual(NOTHING);
  });
});

describe("a note", () => {
  const opened = async () => {
    openNoteDocument("harbor", "n1");
    const { generation } = readNoteDocument("harbor", "n1");
    adoptBodySubscription("harbor", "n1", generation, "s1");
    applyBodyBatch(
      "harbor",
      "n1",
      { kind: "reset", rev: "1", text: "As it was.", frontmatter: "" } as never,
      generation,
    );
  };
  afterEach(() => void dropNoteDocument("harbor", "n1"));

  it("costs nothing once the disk has its unsaved words, though the note is not saved", async () => {
    await open();
    await opened();
    let lands = () => {};
    const disk = new Promise<void>((ok) => (lands = ok));
    vi.mocked(ipc.windowReportEdits).mockImplementationOnce(async ({ texts }) => {
      await disk;
      return { confirmedIds: texts.map(({ id }) => id), failed: [], removalError: null };
    });
    act(() => editBuffer("harbor", "n1", "As it was. And more."));
    await pauses(500);
    expect(await counted()).toEqual({ files: 1, drafts: 0 });
    lands();
    await settled();
    expect(await counted()).toEqual(NOTHING);
    expect(readNoteDocument("harbor", "n1").dirty).toBe(true);
  });

  it("counts where the disk refuses the note and the copy of its words", async () => {
    await open();
    await opened();
    keeper.isFull = true;
    vi.mocked(ipc.notesSave).mockRejectedValue(new Error("the disk is full"));
    act(() => editBuffer("harbor", "n1", "As it was. And more."));
    await pauses(500);
    await act(async () => expect(await saveNote("harbor", "n1")).toBe(false));
    expect(await counted()).toEqual({ files: 1, drafts: 0 });
  });
});

it("is what a card that went left beside the draft of its room, until the disk has it", async () => {
  await open();
  const draft = { accountId: "a", roomId: "!r", displayName: "Crew", body: "As it was" };
  keeper.waits = [];
  act(() => keepBeside(draft as ipc.ApprovalDraftVm, "Not finished", "As it was"));
  await settled();
  expect(await counted()).toEqual(ONE);
  expect(editCounts().kinds).toEqual(["message"]);
  await land();
  expect(kept()).toEqual([["Message for Crew", "Not finished"]]);
  expect(await counted()).toEqual(NOTHING);
});

it("is only counted: nothing is written, begun or forgotten for the question", async () => {
  await open(
    <>
      <input aria-label="Stray" />
      <Composer accountId="a" roomId="!r" draftLabel="Crew" onSend={vi.fn()} />
    </>,
  );
  type(screen.getByRole("textbox", { name: "Stray" }), "half a name");
  type(screen.getByRole("textbox", { name: "Message" }), "half a thought");
  await settled();
  const calls = [ipc.windowReportEdits, ipc.windowEditsTold, ipc.saveDraft];
  for (const call of calls) vi.mocked(call).mockClear();
  expect(await counted()).toEqual({ files: 0, drafts: 2 });
  for (const call of calls) expect(call).not.toHaveBeenCalled();
  expect(kept()).toEqual([]);
  expect(await counted()).toEqual({ files: 0, drafts: 2 });
});

describe("a file that is not sent", () => {
  const photo = { id: "p", kind: "path", path: "/p.jpg", filename: "p.jpg" } as const;

  it("counts in a chat until it is gone from there", async () => {
    await open(
      <Composer
        accountId="a"
        roomId="!r"
        draftLabel="Crew"
        onSend={vi.fn()}
        onSendAttachments={vi.fn()}
      />,
    );
    act(() => attachmentsStore.getState().add(photo));
    await pauses(2_000);
    expect(await counted()).toEqual(ONE);
    act(() => attachmentsStore.getState().remove("p"));
    expect(await counted()).toEqual(NOTHING);
  });

  it("counts in a thread that was closed, also once the disk has the words beside it", async () => {
    await open();
    const of = threadText("a", "!r", "t");
    const text = "with a word";
    const words = new HeldWords(TYPED, of, () => "Answer in a thread");
    act(() => {
      goesOn(of, { words, version: 1, text }, "a");
      keepUnsent("a", "!r", "t", text, []);
    });
    expect(await counted()).toEqual(ONE);
    await pauses();
    expect(kept()).toEqual([["Answer in a thread", text]]);
    expect(await counted()).toEqual(NOTHING);
    act(() => keepUnsent("a", "!r", "t", "", [photo]));
    await pauses(2_000);
    expect(await counted()).toEqual(ONE);
  });
});

describe("the text of a file", () => {
  const file = () => holdFile("harbor", "e1", "n1", "plan.md");
  const hold = (one: ReturnType<typeof file>) => {
    one.wrote = true;
    return one;
  };

  it("counts from the key until the disk has it, and no longer", async () => {
    await open();
    const plan = hold(file());
    await countsUntilWritten((more) => act(() => plan.write(`half a plan${more}`, "")));
  });

  it("counts no more once the file is saved, though its write is under way", async () => {
    await open();
    const plan = hold(file());
    act(() => plan.write("half a plan", ""));
    await isOverAtOnce(() => act(() => plan.saved("half a plan")));
  });
});

describe("what the browser stores", () => {
  const texts = [
    ["a room's message", () => writeRoomDraft("s\0harbor\0r1", "half a thought")],
    ["a companion's message", () => writeChatDraft("t1", "half a thought")],
    [
      "a workflow's input",
      () => saveStartDraft("w", { workflow: "w", version: "1", jsonInput: "{}", schemaValues: {} }),
    ],
  ] as const;

  it.each(texts)("counts %s until the browser has it on the disk", async (_, store) => {
    await open();
    store();
    expect(await counted()).toEqual(ONE);
    await pauses(1_100);
    expect(await counted()).toEqual(NOTHING);
  });

  it("counts a workflow's input that the browser does not take", async () => {
    vi.stubGlobal("localStorage", {
      ...memory(),
      setItem: () => {
        throw new Error("full");
      },
    });
    await open();
    saveStartDraft("w", { workflow: "w", version: "1", jsonInput: "{}", schemaValues: {} });
    await pauses(1_100);
    expect(await counted()).toEqual(ONE);
    vi.stubGlobal("localStorage", memory());
    saveStartDraft("w", { workflow: "w", version: "1", jsonInput: "{}", schemaValues: {} });
    await pauses(1_100);
    expect(await counted()).toEqual(NOTHING);
  });

  it("counts a room's memory-only draft after the grace window until cleared or saved", async () => {
    const key = "s\0harbor\0r-mem";
    vi.stubGlobal("localStorage", {
      ...memory(),
      setItem: () => {
        throw new Error("full");
      },
    });
    await open();
    writeRoomDraft(key, "half a thought");
    await pauses(1_100);
    expect(await counted()).toEqual(ONE);
    clearRoomDraft(key);
    expect(await counted()).toEqual(NOTHING);

    writeRoomDraft(key, "still unsaved");
    await pauses(1_100);
    expect(await counted()).toEqual(ONE);
    vi.stubGlobal("localStorage", memory());
    writeRoomDraft(key, "saved now");
    expect(await counted()).toEqual(ONE);
    await pauses(1_100);
    expect(await counted()).toEqual(NOTHING);
    clearRoomDraft(key);
  });

  it("counts a companion's memory-only draft after the grace window until cleared or saved", async () => {
    vi.stubGlobal("localStorage", {
      ...memory(),
      setItem: () => {
        throw new Error("full");
      },
    });
    await open();
    writeChatDraft("t-mem", "half a thought");
    await pauses(1_100);
    expect(await counted()).toEqual(ONE);
    clearChatDraft("t-mem");
    expect(await counted()).toEqual(NOTHING);

    writeChatDraft("t-mem", "still unsaved");
    await pauses(1_100);
    expect(await counted()).toEqual(ONE);
    vi.stubGlobal("localStorage", memory());
    writeChatDraft("t-mem", "saved now");
    expect(await counted()).toEqual(ONE);
    await pauses(1_100);
    expect(await counted()).toEqual(NOTHING);
    clearChatDraft("t-mem");
  });
});
