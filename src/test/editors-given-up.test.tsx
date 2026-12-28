/**
 * Every way out of a form that says "I do not want this any more": nothing of it is offered to the person again, however far what they
 * typed was on its way to the disk. A way out that says no such thing leaves it among the unsaved texts.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { type ReactNode, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApprovalPane } from "@/components/approval/approval-pane";
import { Composer } from "@/components/chat/composer";
import { NewChatDialog } from "@/components/chat/new-chat-dialog";
import { InlineEdit } from "@/components/chat/room-people/inline-edit";
import { PromoteDialog } from "@/components/graph-journey/promote-dialog";
import { RulesDialog } from "@/components/graph-journey/rules-dialog";
import { TopicDialog } from "@/components/graph-journey/topic-dialog";
import type { TopicAsk } from "@/components/graph-journey/topics";
import {
  RecordingSummaryCard,
  SUMMARY_RETITLE_EDIT_TESTID,
} from "@/components/layout/recording-summary-card";
import { PromotePanel } from "@/components/sessions/promote-panel";
import { TranscriptViewer } from "@/components/transcription/transcript-viewer";
import { FileRoomsAside } from "@/components/workspace/file-rooms-aside";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { DomainVm } from "@/lib/core/gen/operations";
import * as ipc from "@/lib/ipc/client";
import { composerStore } from "@/lib/stores/composer";
import { useConversationComposer } from "@/lib/stores/conversation-stores";
import { newChatStore } from "@/lib/stores/new-chat";
import { restForTest } from "@/lib/stores/proposed-drafts";
import { draftFixture, draftsFake } from "../../dev/messenger/drafts";
import { installMockShell, stagePromoteFixture } from "../../dev/mock-shell";
import { TRANSCRIPT_FIXTURE } from "../../dev/transcription-fixture";
import { asked, at, begins, core, ends, kept, MOMENTS, Page, settled, type } from "./answer-rig";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof ipc>()),
  windowEditsOpen: vi.fn(),
  windowEditsLook: vi.fn(),
  windowEditsTold: vi.fn(async () => {}),
  windowReportEdits: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
  listPendingDrafts: vi.fn(async () => []),
  bridgeCatalog: vi.fn(async () => []),
  transcriptRead: vi.fn(),
  transcriptMedia: vi.fn(async () => ({ parts: [], hasCamera: false, hasScreen: false })),
  listenTranscriptWritten: vi.fn(async () => () => {}),
  listenSessionsChanged: vi.fn(async () => () => {}),
  recordingSessionMeta: vi.fn(async () => null),
  recordingNoteStub: vi.fn(async () => null),
  tagsVocabulary: vi.fn(async () => ({ entries: [] })),
}));
vi.mock("sonner", () => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), info: vi.fn(), dismiss: vi.fn() }),
}));

const WORDS = "Typed, and not wanted";
const SESSION = "01J8SESSIONAAAAAAAAAAAAAAA";
const DRIVE = { server: "s", domain: "harbor", mark: null } as unknown as DomainVm;
const PLACE = { drive: DRIVE, id: "n1" };

/** A form that its opener takes down when it is closed. */
function Closes({ children }: { children: (close: () => void) => ReactNode }) {
  const [isOpen, setOpen] = useState(true);
  return isOpen && children(() => setOpen(false));
}
const press = (name: string | RegExp, at = 0) =>
  fireEvent.click(screen.getAllByRole("button", { name })[at]);
const escapes = (at: Element | Window = document.activeElement ?? document.body) =>
  fireEvent.keyDown(at, { key: "Escape", code: "Escape" });
const box = (name: string | RegExp) => screen.getByRole("textbox", { name });
async function item(line: string, name: string) {
  fireEvent.keyDown(await screen.findByRole("button", { name: `Line actions ${line}` }), {
    key: "Enter",
  });
  fireEvent.click(within(await screen.findByRole("menu")).getByText(name));
}

interface Form {
  form: string;
  draw(): ReactNode;
  field(): HTMLElement | Promise<HTMLElement>;
  /** Each way out, by what the person does, one thing after another. */
  out: Record<string, ((field: HTMLElement) => unknown)[] | ((field: HTMLElement) => unknown)>;
  /** The field stands there still, with other words. */
  stays?: boolean;
}

const approval: Form = {
  form: "an approval",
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
    return box("Edit draft for Crew");
  },
  out: {
    Escape: escapes,
    // An emptied draft is discarded, and its row goes with the very same render.
    "Enter over blanks": [(it) => type(it, "  "), (it) => fireEvent.keyDown(it, { key: "Enter" })],
    "leaving it with blanks": [(it) => type(it, "  "), (it) => fireEvent.blur(it)],
  },
};
const transcript = () => <TranscriptViewer path={TRANSCRIPT_FIXTURE.path} profileId="drive" />;
const rules = (): ReactNode => (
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
        client={core({
          "graph.rules": { written: null, most: 4000, others: [], why: null, file: null },
        })}
        domain={DRIVE}
        onClose={close}
        onComplete={vi.fn()}
      />
    )}
  </Closes>
);
const topic = (): ReactNode => {
  const node = { id: "n1", title: "Wiki" };
  const offer = { ...PLACE, why: null, node, parent: null, tags: [], leaves: [] };
  return (
    <Closes>
      {(close) => (
        <TopicDialog
          state={{ act: "new", node, offers: [offer] } as unknown as TopicAsk}
          client={core({})}
          onState={() => close()}
          onChanged={vi.fn()}
          onRefused={vi.fn()}
        />
      )}
    </Closes>
  );
};
/** The composer as its conversation draws it: the message that is edited stands in the store. */
function Editing() {
  const pending = useConversationComposer((s) => s.pending);
  return (
    <Composer
      accountId="a"
      roomId="!r"
      draftLabel="Chat: Crew"
      onSend={vi.fn()}
      pending={pending}
      editPrefill={pending === null ? null : "As it was"}
      onCancelPending={() => composerStore.getState().cancel()}
    />
  );
}
function shell() {
  Reflect.deleteProperty(window, "__TAURI_INTERNALS__");
  installMockShell();
  stagePromoteFixture("p1", SESSION);
}
const target = async () => {
  fireEvent.click((await screen.findAllByRole("button", { name: "Promote…" }))[0]);
  return screen.getByLabelText("Artifact target");
};

const FORMS: Form[] = [
  approval,
  {
    form: "a transcript's line",
    draw: transcript,
    field: async () => {
      await item("u1", "Edit text");
      return screen.findByRole("textbox", { name: "Edit u1" });
    },
    out: { Escape: escapes, "Cancel edit": () => press("Cancel edit") },
  },
  {
    form: "a new line of a transcript",
    draw: transcript,
    field: async () => {
      await item("u1", "Add a line after");
      return screen.findByRole("textbox", { name: "Text of the line after u1" });
    },
    out: {
      Escape: escapes,
      Cancel: () => press("Cancel"),
      "the menu's item once more": () => item("u1", "Add a line after"),
    },
  },
  {
    form: "a place's rules",
    draw: rules,
    field: async () => {
      const field = await screen.findByRole("textbox");
      await waitFor(() => expect(field).not.toHaveAttribute("readonly"));
      return field;
    },
    // It asks once.
    out: {
      Escape: [() => escapes(window), () => escapes(window)],
      Cancel: [() => press("Cancel"), () => press("Cancel")],
      "×": [() => press("Close"), () => press("Close")],
    },
  },
  {
    form: "a new topic's name",
    draw: topic,
    field: () => box("Name"),
    out: {
      Escape: () => escapes(window),
      Cancel: () => press("Cancel", 1),
      "×": () => press("Cancel", 0),
    },
  },
  {
    form: "a new group",
    draw: () => {
      newChatStore.getState().open();
      return <NewChatDialog />;
    },
    field: async () => {
      fireEvent.mouseDown(await screen.findByRole("tab", { name: "Group" }), { button: 0 });
      return screen.findByRole("textbox", { name: "Group name" });
    },
    out: { Escape: escapes, "×": () => press("Close") },
  },
  {
    form: "a new room beside a file",
    draw: () => (
      <FileRoomsAside
        target={{ server: "s", domain: "harbor" }}
        entryId="e1"
        fileName="plan.md"
        fileLink={null}
      />
    ),
    field: async () => {
      fireEvent.click((await screen.findAllByRole("button", { name: /room/i })).slice(-1)[0]);
      return screen.findByRole("textbox", { name: "Opening message" });
    },
    out: { Back: () => press("Back"), Cancel: () => press("Cancel") },
  },
  {
    form: "a room's topic",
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
      press("Change the topic");
      return screen.getByRole("textbox");
    },
    out: { Escape: escapes, Cancel: () => press("Cancel") },
  },
  {
    form: "a sent message that is edited",
    draw: () => {
      composerStore.getState().startEdit({ targetKey: "k", body: "As it was" } as never, "");
      return <Editing />;
    },
    field: () => box("Message"),
    stays: true,
    out: { Escape: escapes, "×": () => press("Cancel") },
  },
  {
    form: "a promoted file",
    draw: () => {
      shell();
      return <PromotePanel rootId="p1" sessionId={SESSION} />;
    },
    field: target,
    out: {
      "Cancel target": () => press("Cancel target"),
      "the button that opened it": () => press("Promote…"),
    },
  },
  {
    form: "a promoted file in its dialog",
    draw: () => {
      shell();
      return (
        <Closes>
          {(close) => (
            <PromoteDialog
              {...({ onComplete: vi.fn() } as unknown as Parameters<typeof PromoteDialog>[0])}
              request={
                {
                  kind: "promote",
                  rootId: "p1",
                  sessionId: SESSION,
                  sessionTitle: "Release",
                } as unknown as Parameters<typeof PromoteDialog>[0]["request"]
              }
              promote={{ panel: async () => PromotePanel } as never}
              onClose={close}
            />
          )}
        </Closes>
      );
    },
    field: target,
    out: {
      Escape: () => escapes(window),
      "×": () => press("Close", 0),
      Close: () => press("Close", 1),
    },
  },
  {
    form: "a recording's details",
    draw: () => (
      <Closes>
        {(close) => (
          <RecordingSummaryCard
            variant="recovered"
            sessionFolder="/r/standup"
            title="Standup"
            screenSegmentCount={1}
            totalBytes={1}
            onDismiss={close}
          />
        )}
      </Closes>
    ),
    field: async () => {
      fireEvent.click(screen.getByTestId(SUMMARY_RETITLE_EDIT_TESTID));
      return screen.getByDisplayValue("Standup");
    },
    out: { Cancel: () => press("Cancel"), Dismiss: () => press("Dismiss") },
  },
];
const EXITS = FORMS.flatMap(({ out, ...form }) =>
  Object.entries(out).map(([exit, leave]) => ({ ...form, exit, leave })),
);

beforeEach(() => {
  begins();
  resetCoreClientForTest(
    core({
      "rooms.list": { actors: [], selfActorId: "me", rooms: [] },
      "accounts.domains": { domains: [] },
    }),
  );
  vi.mocked(ipc.transcriptRead).mockResolvedValue(structuredClone(TRANSCRIPT_FIXTURE));
});
afterEach(async () => {
  composerStore.getState().clear();
  newChatStore.getState().close();
  await ends();
});

describe.each(EXITS)("$form, left by $exit", ({ draw, field, leave, stays = false }) => {
  it.each(MOMENTS)("is not offered again, %s", async (moment) => {
    render(<Page>{draw()}</Page>);
    await settled();
    const it = await field();
    type(it, WORDS);
    await settled();
    const offered = await at(moment, async () => {
      for (const step of [leave].flat()) {
        await act(async () => void (await step(it)));
        await settled();
      }
    });
    expect(offered).toEqual([]);
    if (stays) expect(it).not.toHaveValue(WORDS);
    else expect(it).not.toBeInTheDocument();
    expect(kept()).toEqual([]);
    expect(screen.queryByRole("button", { name: /Unsaved text/ })).toBeNull();
  });
});

it("stays among the unsaved texts where another line's panel only takes its place", async () => {
  render(<Page>{transcript()}</Page>);
  await settled();
  await item("u1", "Add a line after");
  type(await screen.findByRole("textbox", { name: "Text of the line after u1" }), WORDS);
  await asked("quitting");
  await item("u2", "Add a line after");
  await screen.findByRole("textbox", { name: "Text of the line after u2" });
  await settled();
  expect(kept()).toHaveLength(1);
  expect(await screen.findByRole("button", { name: "Unsaved text (1)" })).toBeVisible();
});

it("stays there too where the edit of another line or message only takes its place", async () => {
  render(<Page>{transcript()}</Page>);
  await settled();
  await item("u1", "Edit text");
  type(await screen.findByRole("textbox", { name: "Edit u1" }), WORDS);
  await asked("quitting");
  await item("u2", "Edit text");
  await screen.findByRole("textbox", { name: "Edit u2" });
  await settled();
  expect(kept().map(([, text]) => text)).toEqual([WORDS]);
});

describe("a program's draft that the person changed", () => {
  const changed = async () => {
    const fake = draftsFake([draftFixture("d1")]);
    resetCoreClientForTest({
      call: (operation: string, input: unknown) => fake.operations[operation](input),
    } as unknown as CoreClient);
    render(<Page>{<ApprovalPane />}</Page>);
    const edit = await screen.findByRole("button", { name: "Edit" });
    restForTest();
    fireEvent.click(edit);
    type(box("Text of the draft"), WORDS);
    return fake;
  };
  const settledElsewhere = async (fake: ReturnType<typeof draftsFake>) => {
    await act(
      async () =>
        void (await fake.operations["messages.settle"]({ draft: "d1", step: "discarded" })),
    );
    await waitFor(() => expect(screen.queryByRole("article")).toBeNull());
    await settled();
  };

  it("keeps their words where another window is done with the draft, or it is too old", async () => {
    const fake = await changed();
    await asked("quitting");
    expect(kept()).toHaveLength(1);
    await settledElsewhere(fake);
    expect(kept()).toHaveLength(1);
    expect(await screen.findByRole("button", { name: "Unsaved text (1)" })).toBeVisible();
  });

  it("keeps them there too where keeper never asked: this page has them no longer", async () => {
    const fake = await changed();
    expect(kept()).toEqual([]);
    await settledElsewhere(fake);
    await waitFor(() => expect(kept().map(([, text]) => text)).toEqual([WORDS]));
  });

  it("is over with the draft where this window discards it", async () => {
    await changed();
    await asked("quitting");
    restForTest();
    await act(async () => press("Discard"));
    await waitFor(() => expect(kept()).toEqual([]));
    expect(screen.queryByRole("button", { name: /Unsaved text/ })).toBeNull();
  });
});
