/**
 * What is typed and not saved, in each place a person can type it, as keeper quits: it is on this device, the page says
 * so only then, and it is offered to nobody else (E02-REQ-28, E02-REQ-29, INV-1).
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { type ReactNode, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { NewSession } from "@/components/agents/new-session";
import { ApprovalPane } from "@/components/approval/approval-pane";
import { Composer } from "@/components/chat/composer";
import { InlineEdit } from "@/components/chat/room-people/inline-edit";
import { NewGroup } from "@/components/chat/room-people/new-group";
import { RulesDialog } from "@/components/graph-journey/rules-dialog";
import { TopicDialog } from "@/components/graph-journey/topic-dialog";
import type { TopicAsk } from "@/components/graph-journey/topics";
import {
  RecordingSummaryCard,
  SUMMARY_RETITLE_EDIT_TESTID,
} from "@/components/layout/recording-summary-card";
import { RecordingMetaCard } from "@/components/recording/recording-meta-card";
import { CreateRoomForm } from "@/components/rooms/create-room-form";
import { PromotePanel } from "@/components/sessions/promote-panel";
import { TranscriptViewer } from "@/components/transcription/transcript-viewer";
import { editCounts } from "@/lib/close-edits";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { DomainVm, GraphRulesOutput } from "@/lib/core/gen/operations";
import * as ipc from "@/lib/ipc/client";
import { holdFile, keptTextsStore, resetKeptTextsForTest } from "@/lib/kept-texts";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import { attachmentsStore } from "@/lib/stores/attachments";
import { keepUnsent } from "@/lib/stores/outbox";
import { restForTest } from "@/lib/stores/proposed-drafts";
import { recordingMetaStore } from "@/lib/stores/recording-meta";
import { draftFixture, draftsFake } from "../../dev/messenger/drafts";
import { installMockShell, stagePromoteFixture } from "../../dev/mock-shell";
import { TRANSCRIPT_FIXTURE } from "../../dev/transcription-fixture";
import {
  ANA,
  asked,
  at,
  BO,
  begins,
  core,
  counted,
  ends,
  keeper,
  kept,
  MOMENTS,
  Page,
  pauses,
  settled,
  type,
} from "./answer-rig";

const READ = vi.hoisted(() => () => structuredClone(read.transcript));
const read = vi.hoisted(() => ({ transcript: null as unknown }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof ipc>()),
  windowEditsOpen: vi.fn(),
  windowEditsLook: vi.fn(),
  windowEditsTold: vi.fn(async () => {}),
  windowEditsCounted: vi.fn(async () => {}),
  windowReportEdits: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
  listPendingDrafts: vi.fn(async () => []),
  saveDraft: vi.fn(async () => {}),
  mirrorDraft: vi.fn(async () => {}),
  transcriptRead: vi.fn(),
  transcriptMedia: vi.fn(async () => ({ parts: [], hasCamera: false, hasScreen: false })),
  listenTranscriptWritten: vi.fn(async () => () => {}),
  listenSessionsChanged: vi.fn(async () => () => {}),
  agentsChoices: vi.fn(),
  recordingSessionMeta: vi.fn(),
  recordingNoteStub: vi.fn(async () => null),
  transcriptEditUtterance: vi.fn(async () => ({ transcript: READ(), suggestions: [] })),
  transcriptInsertUtterance: vi.fn(async () => READ()),
  tagsVocabulary: vi.fn(async () => ({ entries: [] })),
}));
vi.mock("@/lib/ipc/messenger/rooms", async (original) => ({
  ...(await original<object>()),
  roomCreate: vi.fn(async () => ({ accountId: "a", roomId: "!new", refused: [] })),
}));
vi.mock("sonner", () => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), info: vi.fn(), dismiss: vi.fn() }),
}));

const DRIVE = { server: "s", domain: "harbor", mark: null } as unknown as DomainVm;
const PLACE = { drive: DRIVE, id: "n1" };
const RULES = {
  written: { text: "Write in English." },
  most: 4000,
  others: [],
  why: null,
  file: null,
} as unknown as GraphRulesOutput;
const composer = (more: Partial<Parameters<typeof Composer>[0]>) => (
  <Composer accountId="a" roomId="!r" draftLabel="Chat: Crew" onSend={vi.fn()} {...more} />
);

/** What its form may close, as it is drawn by whoever opened it. */
function Closes({ children }: { children: (close: () => void) => ReactNode }) {
  const [isOpen, setOpen] = useState(true);
  return isOpen && children(() => setOpen(false));
}

interface Editor {
  place: string;
  draw(): ReactNode;
  /** The field, once it is there to type in. */
  field(): Promise<HTMLElement> | HTMLElement;
  /** What it says before, where that is not nothing. */
  before?: string;
  name: string;
  /** As it is kept, where that is not what was typed. */
  text?: string;
  /** The person saves it, sends it or gives it up. */
  end(field: HTMLElement): void;
}
/** Press the buttons of these names, one after another. */
const press = (...names: (string | RegExp)[]) => {
  for (const name of names) fireEvent.click(screen.getByRole("button", { name }));
};
const WORDS = "Not sent yet,\nand nowhere else.";
const LINE = "Not saved yet";
const SESSION = "01J8SESSIONAAAAAAAAAAAAAAA";
const EDITORS: (Editor & { typed: string })[] = [
  {
    place: "an approval",
    draw: () => {
      vi.mocked(ipc.listPendingDrafts).mockResolvedValue([
        {
          accountId: "a",
          accountUserId: "@ana:h",
          hueIndex: 0,
          roomId: "!r",
          displayName: "Crew",
          network: null,
          body: "Half a message",
          updatedTs: 0,
        },
      ]);
      return <ApprovalPane />;
    },
    field: async () => {
      fireEvent.keyDown(await screen.findByRole("button", { name: /Draft in Crew/ }), {
        key: "Enter",
      });
      return screen.getByRole("textbox", { name: "Edit draft for Crew" });
    },
    before: "Half a message",
    typed: WORDS,
    name: "Draft for Crew (@ana:h)",
    end: (field) => fireEvent.keyDown(field, { key: "Enter" }),
  },
  {
    place: "a program's draft",
    draw: () => {
      const fake = draftsFake([draftFixture("d1")]);
      resetCoreClientForTest({
        call: (operation: string, input: unknown) => fake.operations[operation](input),
      } as unknown as CoreClient);
      return <ApprovalPane />;
    },
    field: async () => {
      const edit = await screen.findByRole("button", { name: "Edit" });
      restForTest();
      fireEvent.click(edit);
      return screen.getByRole("textbox", { name: "Text of the draft" });
    },
    before: "The build is green.",
    typed: WORDS,
    name: "Draft of a program for matrix:roomid/marta:example.org",
    end: () => {
      restForTest();
      press("Undo my changes");
    },
  },
  {
    place: "a transcript's line",
    draw: () => <TranscriptViewer path={TRANSCRIPT_FIXTURE.path} profileId="drive" />,
    field: async () => {
      fireEvent.keyDown(await screen.findByRole("button", { name: "Line actions u1" }), {
        key: "Enter",
      });
      fireEvent.click(within(await screen.findByRole("menu")).getByText("Edit text"));
      return screen.findByRole("textbox", { name: "Edit u1" });
    },
    before: TRANSCRIPT_FIXTURE.transcript.utterances[0].text,
    typed: WORDS,
    name: expect.stringMatching(/^Transcript line: .+, 0:0\d$/),
    end: () => press("Save text"),
  },
  {
    place: "a new line of a transcript",
    draw: () => <TranscriptViewer path={TRANSCRIPT_FIXTURE.path} profileId="drive" />,
    field: async () => {
      fireEvent.keyDown(await screen.findByRole("button", { name: "Line actions u1" }), {
        key: "Enter",
      });
      fireEvent.click(within(await screen.findByRole("menu")).getByText("Add a line after"));
      return screen.findByRole("textbox", { name: "Text of the line after u1" });
    },
    typed: LINE,
    name: expect.stringMatching(/^New transcript line after .+, 0:0\d$/),
    end: () => press("Add line"),
  },
  {
    place: "a place's rules",
    draw: () => (
      <Closes>
        {(close) => (
          <RulesDialog
            request={
              {
                kind: "rules",
                node: { id: "n1", title: "Notes" },
                places: [PLACE],
              } as unknown as Parameters<typeof RulesDialog>[0]["request"]
            }
            client={core({ "graph.rules": RULES })}
            domain={DRIVE}
            onClose={close}
            onComplete={vi.fn()}
          />
        )}
      </Closes>
    ),
    field: async () => {
      const field = await screen.findByRole("textbox");
      await waitFor(() => expect(field).not.toHaveAttribute("readonly"));
      return field;
    },
    before: "Write in English.",
    typed: WORDS,
    name: "Rules of “Notes” in harbor",
    // It asks once before what was typed goes.
    end: () => press("Cancel", "Cancel"),
  },
  {
    place: "a new room's opening message",
    draw: () => (
      <Closes>
        {(close) => (
          <CreateRoomForm domains={[{ server: "s", domain: "harbor" }]} onCreated={close} />
        )}
      </Closes>
    ),
    field: () => screen.getByRole("textbox", { name: "Opening message" }),
    typed: WORDS,
    name: "New room in harbor: opening message",
    end: () => {
      type(screen.getByRole("textbox", { name: "Room title" }), "Plans");
      press("Create room");
    },
  },
  {
    place: "a new room's title",
    draw: () => (
      <Closes>
        {(close) => (
          <CreateRoomForm domains={[{ server: "s", domain: "harbor" }]} onCreated={close} />
        )}
      </Closes>
    ),
    field: () => screen.getByRole("textbox", { name: "Room title" }),
    typed: LINE,
    name: "New room in harbor: title",
    end: () => press("Create room"),
  },
  {
    place: "a new group's name",
    draw: () => <NewGroup accountId="a" onNotInvited={vi.fn()} />,
    field: () => screen.getByRole("textbox", { name: "Group name" }),
    typed: LINE,
    name: "New group: its name",
    end: (field) => type(field, ""),
  },
  {
    place: "a new group's people",
    draw: () => <NewGroup accountId="a" onNotInvited={vi.fn()} />,
    field: () => screen.getByRole("textbox", { name: "People" }),
    typed: "@bo:h\n@cy:h",
    name: "New group: its people",
    end: () => {
      type(screen.getByRole("textbox", { name: "Group name" }), "Crew");
      press("Make group");
    },
  },
  {
    place: "a room's topic",
    draw: () => (
      <InlineEdit
        room={{ accountId: "a", roomId: "!r" }}
        label="Topic"
        value="Plans"
        empty="No topic"
        save={vi.fn()}
      />
    ),
    field: () => {
      fireEvent.click(screen.getByRole("button", { name: "Change the topic" }));
      return screen.getByRole("textbox");
    },
    before: "Plans",
    typed: LINE,
    name: "Topic of a room, now “Plans”",
    end: () => press("Save"),
  },
  {
    place: "a sent message that is edited",
    draw: () =>
      composer({ pending: { mode: "edit", targetKey: "k" } as never, editPrefill: "As it was" }),
    field: () => screen.getByRole("textbox", { name: "Message" }),
    before: "As it was",
    typed: WORDS,
    name: "Edited message, Chat: Crew",
    end: (field) => type(field, "As it was"),
  },
  {
    place: "an answer in a thread",
    draw: () => composer({ keepsDraft: false }),
    field: () => screen.getByRole("textbox", { name: "Message" }),
    typed: WORDS,
    name: "Answer in a thread, Chat: Crew",
    end: () => press("Send message"),
  },
  {
    place: "a new agent session",
    draw: () => {
      vi.mocked(ipc.agentsChoices).mockResolvedValue([
        {
          agentActor: "neon",
          agentName: "Neon",
          agentMark: "N",
          databases: ["harbor"],
          database: "harbor",
          ask: false,
        } as unknown as Awaited<ReturnType<typeof ipc.agentsChoices>>[number],
      ]);
      return (
        <NewSession
          initial={{ agentActor: "neon", database: "harbor" } as never}
          onCreated={vi.fn()}
          onCancel={vi.fn()}
        />
      );
    },
    field: async () => {
      const field = screen.getByRole("textbox", { name: "Message" });
      await waitFor(() => expect(field).toBeEnabled());
      return field;
    },
    typed: WORDS,
    name: "New agent session",
    end: () => act(() => agentSessionsStore.getState().keepNewDraft(null)),
  },
  {
    place: "a promoted file",
    draw: () => {
      Reflect.deleteProperty(window, "__TAURI_INTERNALS__");
      installMockShell();
      stagePromoteFixture("p1", SESSION);
      return <PromotePanel rootId="p1" sessionId={SESSION} />;
    },
    field: async () => {
      fireEvent.click((await screen.findAllByRole("button", { name: "Promote…" }))[0]);
      return screen.getByLabelText("Artifact target");
    },
    before: "artifacts/run.json",
    typed: "artifacts/elsewhere.md",
    name: expect.stringMatching(/^Where .+ is promoted to$/),
    end: () => press("Cancel target"),
  },
  {
    place: "a new topic",
    draw: () => {
      const node = { id: "n1", title: "Wiki" };
      const offer = { ...PLACE, why: null, node, parent: null, tags: [], leaves: [] };
      return (
        <TopicDialog
          state={{ act: "new", node, offers: [offer] } as unknown as TopicAsk}
          client={core({})}
          onState={vi.fn()}
          onChanged={vi.fn()}
          onRefused={vi.fn()}
        />
      );
    },
    field: () => screen.getByRole("textbox", { name: "In one sentence, what it is about" }),
    typed: LINE,
    name: "New topic in Wiki: what it is about",
    end: (field) => type(field, ""),
  },
  {
    place: "a recording's details",
    draw: () => {
      vi.mocked(ipc.recordingSessionMeta).mockResolvedValue({
        title: "Standup",
        participants: "Ana",
        note: "",
        tags: "",
        custom: [],
      } as unknown as Awaited<ReturnType<typeof ipc.recordingSessionMeta>>);
      return (
        <RecordingSummaryCard
          variant="completion"
          sessionFolder="/r/standup"
          title="Standup"
          screenSegmentCount={1}
          totalBytes={1}
        />
      );
    },
    field: async () => {
      fireEvent.click(screen.getByTestId(SUMMARY_RETITLE_EDIT_TESTID));
      await waitFor(() => expect(screen.getByLabelText("Participants")).toHaveValue("Ana"));
      return screen.getByLabelText("Program / session note");
    },
    typed: LINE,
    name: "Details of “Standup”",
    text: `Title: Standup\nParticipants: Ana\nNote: ${LINE}`,
    end: () => press("Cancel"),
  },
  {
    place: "the next recording's details",
    draw: () => <RecordingMetaCard />,
    field: () => screen.getByLabelText("Program / session note"),
    typed: LINE,
    name: "Details of the next recording",
    text: `Note: ${LINE}`,
    end: () => act(() => void recordingMetaStore.getState().consume()),
  },
];

beforeEach(() => {
  begins();
  resetCoreClientForTest(
    core({
      "rooms.list": { actors: [], selfActorId: "me", rooms: [] },
      "rooms.create": { roomId: "r" },
    }),
  );
  read.transcript = TRANSCRIPT_FIXTURE;
  vi.mocked(ipc.listPendingDrafts).mockResolvedValue([]);
  vi.mocked(ipc.transcriptRead).mockResolvedValue(structuredClone(TRANSCRIPT_FIXTURE));
});
afterEach(ends);

describe.each(EDITORS)("$place", ({ draw, field, before = "", typed, name, text = typed, end }) => {
  const open = async () => {
    render(<Page>{draw()}</Page>);
    await settled();
    const it = await field();
    expect(it).toHaveValue(before);
    return it;
  };

  it.each(["quitting", "locking"] as const)("is kept as keeper is %s", async (kind) => {
    const it = await open();
    expect(await asked(kind)).toBe(true);
    expect(kept()).toEqual([]);
    type(it, typed);
    await settled();
    // At the key nothing is written.
    expect(kept()).toEqual([]);
    expect(await asked(kind)).toBe(true);
    expect(kept()).toEqual([[name, text]]);
    expect(it).toHaveValue(typed);
    // Of the same text there is one, whatever is typed on after it.
    type(it, `${typed}!`);
    expect(await asked(kind)).toBe(true);
    expect(kept()).toEqual([[name, `${text}!`]]);
  });

  it("counts once until the disk has it, or it is saved or sent", async () => {
    const it = await open();
    const total = async () => {
      const { files = 0, drafts = 0 } = await counted();
      return files + drafts;
    };
    expect(await total()).toBe(0);
    type(it, typed);
    expect(await total()).toBe(1);
    keeper.isFull = true;
    await asked("locking");
    expect(await total()).toBe(1);
    keeper.isFull = false;
    await asked("locking");
    // Some are named by the quit question whatever the disk has.
    const { files, drafts } = editCounts();
    expect(files + drafts).toBeLessThanOrEqual(1);
    expect(await total()).toBe(files + drafts);
    end(it);
    await settled();
    expect(await total()).toBe(0);
  });

  it("is not called kept where the disk takes nothing, and stays where it is", async () => {
    const it = await open();
    type(it, typed);
    keeper.isFull = true;
    expect(await asked("quitting")).toBe(false);
    expect(kept()).toEqual([]);
    expect(it).toHaveValue(typed);
    keeper.isFull = false;
    expect(await asked("quitting")).toBe(true);
    expect(kept()).toEqual([[name, text]]);
  });

  it("is on this device soon after the person pauses, though nobody asks, and once for each pause", async () => {
    const it = await open();
    await pauses();
    vi.mocked(ipc.windowReportEdits).mockClear();
    type(it, typed.slice(0, -1));
    await pauses(300);
    type(it, typed);
    await pauses(300);
    const written = () =>
      vi
        .mocked(ipc.windowReportEdits)
        .mock.calls.flatMap(([{ texts }]) => texts.map(({ text }) => text));
    expect(written()).toEqual([]);
    await pauses(150);
    expect(kept()).toEqual([[name, text]]);
    await pauses(5_000);
    expect(written()).toEqual([text]);
    // Who does not pause is not kept waiting for long.
    for (const more of ["1", "2", "3", "4", "5"]) {
      type(it, `${typed}${more}`);
      await pauses(320);
    }
    expect(kept()[0][1]).not.toBe(text);
  });

  it.each(
    MOMENTS,
  )("leaves nothing here once it was saved, sent or given up, %s", async (moment) => {
    const it = await open();
    type(it, typed);
    const offered = await at(moment, () => end(it));
    expect(kept()).toEqual([]);
    expect(offered).toEqual([]);
  });

  it("is there for whoever typed it after a restart, and for nobody else", async () => {
    type(await open(), typed);
    await asked("quitting");
    cleanup();
    await settled();
    for (const turn of [BO, ANA]) {
      resetKeptTextsForTest();
      keeper.turn = turn;
      render(<Page />);
      await settled();
      const list = screen.queryByRole("button", { name: "Unsaved text (1)" });
      if (turn === BO) expect(list).toBeNull();
      else {
        fireEvent.click(list as HTMLElement);
        expect(screen.getByRole("dialog")).toHaveTextContent(text.replace(/\s+/g, " "));
      }
      cleanup();
      await settled();
    }
  });

  it("goes with the person who typed it when somebody else works here", async () => {
    type(await open(), typed);
    keeper.turn = BO;
    await act(async () => keeper.say({ kind: "look", turn: BO }));
    await settled();
    expect(await asked("quitting")).toBe(true);
    expect(kept()).toEqual([]);
    expect(keptTextsStore.getState().offers).toEqual([]);
    keeper.turn = ANA;
    expect(kept()).toEqual([[name, text]]);
  });
});

it.each([
  "quitting",
  "locking",
] as const)("does not say that all is kept for a field that nobody registered, as keeper is %s", async (kind) => {
  render(
    <Page>
      <input aria-label="Stray" />
    </Page>,
  );
  await settled();
  const field = screen.getByRole("textbox", { name: "Stray" });
  fireEvent.focusIn(field);
  expect(await asked(kind)).toBe(true);
  type(field, WORDS);
  expect(await asked(kind)).toBe(false);
  expect(kept()).toEqual([]);
  type(field, "");
  expect(await asked(kind)).toBe(true);
});

it("hears of a field that nobody registered though it is typed in only while the page answers", async () => {
  render(
    <Page>
      <input aria-label="Stray" />
    </Page>,
  );
  await settled();
  act(() => recordingMetaStore.getState().setFields({ title: WORDS }));
  vi.mocked(ipc.windowReportEdits).mockImplementationOnce(async ({ texts }) => {
    type(screen.getByRole("textbox", { name: "Stray" }), "late");
    return { confirmedIds: texts.map(({ id }) => id), failed: [], removalError: null };
  });
  expect(await asked("quitting")).toBe(false);
});

it("is written after its own pause, whatever else keeper is told meanwhile", async () => {
  render(<Page>{composer({ pending: { mode: "edit", targetKey: "k" } as never })}</Page>);
  await settled();
  type(screen.getByRole("textbox", { name: "Message" }), WORDS);
  await pauses(200);
  const file = holdFile("harbor", "f1", "f1", "plan.md");
  file.wrote = true;
  act(() => file.write("Of a file", ""));
  await pauses(100);
  expect(kept()).toEqual([["plan.md", "Of a file"]]);
  await pauses(200);
  expect(kept()).toHaveLength(2);
  act(() => file.discard());
});

it("keeps what was written in a thread and closed, by the name of its chat", async () => {
  const { rerender } = render(<Page>{composer({ keepsDraft: false })}</Page>);
  await settled();
  type(screen.getByRole("textbox", { name: "Message" }), WORDS);
  rerender(<Page />);
  expect(kept()).toEqual([]);
  expect(await asked("quitting")).toBe(true);
  expect(kept()).toEqual([["Answer in a thread, Chat: Crew", WORDS]]);
});

describe("files that are not sent", () => {
  const photo = { id: "p", kind: "path", path: "/p.jpg", filename: "p.jpg" } as const;

  it("are not called kept while they are in this page alone", async () => {
    render(<Page>{composer({ onSendAttachments: vi.fn() })}</Page>);
    await settled();
    expect(await asked("quitting")).toBe(true);
    act(() => attachmentsStore.getState().add(photo));
    expect(await asked("quitting")).toBe(false);
    act(() => attachmentsStore.getState().remove("p"));
    expect(await asked("quitting")).toBe(true);
    act(() => attachmentsStore.getState().reads(1));
    expect(await asked("quitting")).toBe(false);
    act(() => attachmentsStore.getState().reads(-1));
    act(() => keepUnsent("a", "!r", "t", "", [photo]));
    expect(await asked("quitting")).toBe(false);
  });

  it("are heard of though they come while the page answers", async () => {
    render(<Page>{composer({ onSendAttachments: vi.fn() })}</Page>);
    await settled();
    vi.mocked(ipc.windowReportEdits).mockImplementationOnce(async ({ texts }) => {
      attachmentsStore.getState().add(photo);
      return { confirmedIds: texts.map(({ id }) => id), failed: [], removalError: null };
    });
    type(screen.getByRole("textbox", { name: "Message" }), "with a photo");
    act(() => recordingMetaStore.getState().setFields({ title: WORDS }));
    expect(await asked("quitting")).toBe(false);
  });
});
