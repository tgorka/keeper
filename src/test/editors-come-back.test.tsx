/**
 * What was typed in a form before a link led away, as the person comes back to it: over what it was typed over, and in the drive or the
 * account it was typed for. And a save that ends only after its editor went: what it saved is no unsaved text.
 */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Composer } from "@/components/chat/composer";
import { InlineEdit } from "@/components/chat/room-people/inline-edit";
import { NewGroup } from "@/components/chat/room-people/new-group";
import { RulesDialog } from "@/components/graph-journey/rules-dialog";
import { TopicDialog } from "@/components/graph-journey/topic-dialog";
import type { TopicAsk } from "@/components/graph-journey/topics";
import { CreateRoomForm } from "@/components/rooms/create-room-form";
import { PromotePanel } from "@/components/sessions/promote-panel";
import { TranscriptViewer } from "@/components/transcription/transcript-viewer";
import { resetCoreClientForTest } from "@/lib/core";
import type { DomainVm } from "@/lib/core/gen/operations";
import * as ipc from "@/lib/ipc/client";
import { leaveKeepingDrafts, overtaken } from "@/lib/kept-drafts";
import { keptTextsStore } from "@/lib/kept-texts";
import { installMockShell, stagePromoteFixture } from "../../dev/mock-shell";
import { TRANSCRIPT_FIXTURE } from "../../dev/transcription-fixture";
import { begins, core, ends, kept, Page, pauses, settled, type } from "./answer-rig";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof ipc>()),
  windowEditsOpen: vi.fn(),
  windowEditsLook: vi.fn(),
  windowEditsTold: vi.fn(async () => {}),
  windowReportEdits: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
  transcriptRead: vi.fn(),
  transcriptMedia: vi.fn(async () => ({ parts: [], hasCamera: false, hasScreen: false })),
  listenTranscriptWritten: vi.fn(async () => () => {}),
  transcriptEditUtterance: vi.fn(),
}));
vi.mock("sonner", () => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), info: vi.fn(), dismiss: vi.fn() }),
}));

const WORDS = "Typed before the link";
const ROOT = "p1";
const drive = (domain: string) => ({ server: "s", domain, mark: null }) as unknown as DomainVm;
const box = (name: string) => screen.getByRole("textbox", { name });
const press = (name: string) => fireEvent.click(screen.getByRole("button", { name }));

/** Draw `first`, type in it, and let a link lead away and the person come back to `then`. */
async function comesBack(first: ReactNode, field: () => HTMLElement | Promise<HTMLElement>) {
  const { rerender } = render(<Page>{first}</Page>);
  await settled();
  type(await field(), WORDS);
  await pauses();
  act(() => leaveKeepingDrafts(() => rerender(<Page />)));
  await settled();
  return async (then: ReactNode) => {
    rerender(<Page>{then}</Page>);
    await settled();
    await settled();
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  begins();
  resetCoreClientForTest(core({ "rooms.list": { actors: [], selfActorId: "me", rooms: [] } }));
});
afterEach(ends);

describe("over what somebody changed meanwhile", () => {
  const rules = (written: string) => (
    <RulesDialog
      request={
        {
          kind: "rules",
          node: { id: "n1", title: "Wiki" },
          places: [{ drive: drive("harbor"), id: "n1" }],
        } as unknown as Parameters<typeof RulesDialog>[0]["request"]
      }
      client={core({
        "graph.rules": {
          written: { text: written },
          most: 4000,
          others: [],
          why: null,
          file: null,
        },
      })}
      domain={drive("harbor")}
      onClose={vi.fn()}
      onComplete={vi.fn()}
    />
  );
  const topic = (value: string) => (
    <InlineEdit
      room={{ accountId: "a", roomId: "!r" }}
      label="Topic"
      value={value}
      empty="No topic"
      save={vi.fn()}
    />
  );

  it("does not lay a place's old rules over newer ones: those stand, and the old words are kept", async () => {
    const field = () => screen.findByDisplayValue("In English.");
    const then = await comesBack(rules("In English."), field);
    await then(rules("In Polish."));
    expect(screen.getByRole("textbox")).toHaveValue("In Polish.");
    const name = "Rules of “Wiki” in harbor";
    expect(vi.mocked(toast.info).mock.calls).toEqual([[overtaken(name), expect.anything()]]);
    expect(kept()).toEqual([[name, WORDS]]);
    expect(await screen.findByRole("button", { name: "Unsaved text (1)" })).toBeVisible();
  });

  it("brings the rules back where they are as they were", async () => {
    const field = () => screen.findByDisplayValue("In English.");
    const then = await comesBack(rules("In English."), field);
    await then(rules("In English."));
    expect(screen.getByRole("textbox")).toHaveValue(WORDS);
    expect(toast.info).not.toHaveBeenCalled();
  });

  it("shows a room's newer topic, and keeps the words that were typed over the old one", async () => {
    const field = () => {
      press("Change the topic");
      return screen.getByRole("textbox");
    };
    const then = await comesBack(topic("Plans"), field);
    await then(topic("Plans for May"));
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.getByText("Plans for May")).toBeVisible();
    expect(kept().map(([, text]) => text)).toEqual([WORDS]);
    expect(toast.info).toHaveBeenCalledOnce();
  });
});

describe("where somebody changes what stands under a field that is open", () => {
  it("calls nothing unsaved of a room's topic nobody typed in, and saves no old one", async () => {
    const save = vi.fn();
    const topic = (value: string) => (
      <Page>
        <InlineEdit
          room={{ accountId: "a", roomId: "!r" }}
          label="Topic"
          value={value}
          empty="No topic"
          save={save}
        />
      </Page>
    );
    const { rerender } = render(topic("Plans"));
    await settled();
    press("Change the topic");
    rerender(topic("Plans for May"));
    await pauses();
    expect(screen.getByRole("textbox")).toHaveValue("Plans");
    expect(kept()).toEqual([]);
    press("Save");
    expect(save).not.toHaveBeenCalled();
    expect(screen.getByText("Plans for May")).toBeVisible();
    // What is typed over the older one is kept still.
    press("Change the topic");
    type(screen.getByRole("textbox"), WORDS);
    rerender(topic("Plans for June"));
    await pauses();
    expect(kept().map(([, text]) => text)).toEqual([WORDS]);
  });

  it("calls nothing unsaved of a sent message nobody typed in", async () => {
    const editing = (editPrefill: string) => (
      <Page>
        <Composer
          accountId="a"
          roomId="!r"
          draftLabel="Chat: Crew"
          onSend={vi.fn()}
          pending={{ mode: "edit", targetKey: "k" } as never}
          editPrefill={editPrefill}
        />
      </Page>
    );
    const { rerender } = render(editing("As it was"));
    await settled();
    rerender(editing("As another device has it"));
    await pauses();
    expect(box("Message")).toHaveValue("As it was");
    expect(kept()).toEqual([]);
    type(box("Message"), WORDS);
    await pauses();
    expect(kept()).toEqual([["Edited message, Chat: Crew", WORDS]]);
    // Taken back it reads as it did when the edit began, whatever the message says by now.
    type(box("Message"), "As it was");
    await pauses();
    expect(kept()).toEqual([]);
  });
});

describe("in the place it was typed for", () => {
  const [harbor, wharf] = ["harbor", "wharf"].map((domain) => ({ server: "s", domain }));
  const room = (initialTarget: { server: string; domain: string }) => (
    <CreateRoomForm domains={[harbor, wharf]} initialTarget={initialTarget} onCreated={vi.fn()} />
  );
  const group = (accountId: string) => <NewGroup accountId={accountId} onNotInvited={vi.fn()} />;
  const topic = (domain: string) => {
    const node = { id: "n1", title: "Wiki" };
    const place = { drive: drive(domain), id: "n1" };
    const offer = { ...place, why: null, node, parent: null, tags: [], leaves: [] };
    return (
      <TopicDialog
        state={{ act: "new", node, offers: [offer] } as unknown as TopicAsk}
        client={core({})}
        onState={vi.fn()}
        onChanged={vi.fn()}
        onRefused={vi.fn()}
      />
    );
  };

  it.each([
    ["the opening message of a new room", room(harbor), room(wharf), "Opening message"],
    ["a new group's people", group("a"), group("b"), "People"],
    ["a new topic's name", topic("harbor"), topic("wharf"), "Name"],
  ])("does not bring %s into the form of another one", async (_, mine, others, name) => {
    const then = await comesBack(mine, () => box(name));
    await then(others);
    expect(box(name)).toHaveValue("");
    act(() => leaveKeepingDrafts(() => {}));
    await then(<p />);
    await then(mine);
    expect(box(name)).toHaveValue(WORDS);
  });

  it("does not bring a promoted note's file name into another session's", async () => {
    Reflect.deleteProperty(window, "__TAURI_INTERNALS__");
    installMockShell();
    const panel = (sessionId: string) => {
      const { files } = stagePromoteFixture(ROOT, "01J8SESSIONAAAAAAAAAAAAAAA");
      stagePromoteFixture(ROOT, sessionId, (session) =>
        Object.assign(session, { files, table: true }),
      );
      return <PromotePanel key={sessionId} rootId={ROOT} sessionId={sessionId} />;
    };
    const name = async () => {
      const [first] = await screen.findAllByRole("button", { name: "Promote artifact to notes…" });
      fireEvent.click(first);
      return await screen.findByLabelText("Note filename");
    };
    const then = await comesBack(panel("s1"), name);
    await then(panel("s2"));
    expect(await name()).not.toHaveValue(WORDS);
    await then(<p />);
    await then(panel("s1"));
    expect(await name()).toHaveValue(WORDS);
  });

  it("goes along where the person chooses another drive in the form itself", async () => {
    const { rerender } = render(<Page>{room(harbor)}</Page>);
    await settled();
    type(box("Opening message"), WORDS);
    await pauses();
    expect(kept()).toEqual([["New room in harbor: opening message", WORDS]]);
    fireEvent.change(screen.getByRole("combobox", { name: "Domain" }), { target: { value: "1" } });
    await pauses();
    // Said of the drive it is for by now, though no word of it changed.
    expect(kept()).toEqual([["New room in wharf: opening message", WORDS]]);
    type(box("Opening message"), `${WORDS}!`);
    await pauses();
    // It is the one text it was, and nothing of it waits anywhere else.
    expect(kept()).toEqual([["New room in wharf: opening message", `${WORDS}!`]]);
    expect(screen.queryByRole("button", { name: /^Unsaved text/ })).toBeNull();
    act(() => leaveKeepingDrafts(() => rerender(<Page />)));
    for (const [target, stands] of [
      [harbor, ""],
      [wharf, `${WORDS}!`],
    ] as const) {
      rerender(<Page>{room(target)}</Page>);
      await settled();
      expect(box("Opening message")).toHaveValue(stands);
      rerender(<Page />);
    }
  });
});

it("does not call a promoted note's name unsaved while keeper reads the list after it", async () => {
  Reflect.deleteProperty(window, "__TAURI_INTERNALS__");
  installMockShell();
  stagePromoteFixture(ROOT, "01J8SESSIONAAAAAAAAAAAAAAA");
  render(
    <Page>
      <PromotePanel rootId={ROOT} sessionId="01J8SESSIONAAAAAAAAAAAAAAA" />
    </Page>,
  );
  const [first] = await screen.findAllByRole("button", { name: "Promote artifact to notes…" });
  fireEvent.click(first);
  type(await screen.findByLabelText("Note filename"), "typed.md");
  await pauses();
  expect(kept()).toHaveLength(1);
  const offered: string[] = [];
  const stop = keptTextsStore.subscribe(({ offers }) => {
    offered.push(...offers.map(({ text }) => text));
  });
  press("Promote to this folder");
  await waitFor(() => expect(screen.queryByLabelText("Note filename")).toBeNull());
  await pauses(2_000);
  stop();
  expect(kept()).toEqual([]);
  expect(offered).toEqual([]);
});

describe("a save that ends after its editor went", () => {
  let done: (answer: unknown) => void;
  const later = () => new Promise<never>((ok) => (done = ok as typeof done));
  const SAVES: [string, () => ReactNode, () => Promise<HTMLElement>, () => void, unknown?][] = [
    [
      "a room's topic",
      () => (
        <InlineEdit
          room={{ accountId: "a", roomId: "!r" }}
          label="Topic"
          value="Plans"
          empty="No topic"
          save={later}
        />
      ),
      async () => {
        press("Change the topic");
        return screen.getByRole("textbox");
      },
      () => press("Save"),
    ],
    [
      "a sent message that is edited",
      () => (
        <Composer
          accountId="a"
          roomId="!r"
          draftLabel="Chat: Crew"
          onSend={later}
          pending={{ mode: "edit", targetKey: "k" } as never}
          editPrefill="As it was"
        />
      ),
      async () => box("Message"),
      () => fireEvent.keyDown(box("Message"), { key: "Enter" }),
    ],
    [
      "a transcript's line",
      () => {
        vi.mocked(ipc.transcriptRead).mockResolvedValue(structuredClone(TRANSCRIPT_FIXTURE));
        vi.mocked(ipc.transcriptEditUtterance).mockImplementation(later);
        return <TranscriptViewer path={TRANSCRIPT_FIXTURE.path} profileId="drive" />;
      },
      async () => {
        const line = await screen.findByRole("button", { name: "Line actions u1" });
        fireEvent.keyDown(line, { key: "Enter" });
        fireEvent.click(await screen.findByText("Edit text"));
        return screen.findByRole("textbox", { name: "Edit u1" });
      },
      () => press("Save text"),
      { transcript: structuredClone(TRANSCRIPT_FIXTURE), suggestions: [] },
    ],
  ];

  it.each(
    SAVES,
  )("leaves nothing of %s among the unsaved texts", async (_, draw, field, save, answer) => {
    const { rerender } = render(<Page>{draw()}</Page>);
    await settled();
    const it = await field();
    type(it, WORDS);
    await pauses();
    await act(async () => save());
    rerender(<Page />);
    await pauses();
    // Nobody knows yet whether it is saved.
    expect(kept().map(([, text]) => text)).toEqual([WORDS]);
    await act(async () => done(answer));
    await waitFor(() => expect(kept()).toEqual([]));
    await pauses(2_000);
    expect(kept()).toEqual([]);
    expect(screen.queryByRole("button", { name: /^Unsaved text/ })).toBeNull();
  });
});
