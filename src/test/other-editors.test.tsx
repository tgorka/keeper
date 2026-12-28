/**
 * The editors that kept their own words before the forms did (`useKeptDraft`): an answer to an agent, a node's title, the note of a
 * recording. They hand them over after a pause as the forms do, and what was sent, saved or given up is offered to nobody.
 */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { type ReactNode, StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SessionView } from "@/components/agents/session-view";
import { DraftsStoneBody } from "@/components/approval/drafts-stone-body";
import { restOwnForTest } from "@/components/approval/own-drafts";
import { NodePanel } from "@/components/graph/node-panel";
import type { PlaceBodyProps } from "@/components/graph-journey/places/contract";
import { RecordingNoteStub } from "@/components/recording/recording-note-stub";
import { TooltipProvider } from "@/components/ui/tooltip";
import * as ipc from "@/lib/ipc/client";
import type { GraphNodeAnswerVm } from "@/lib/ipc/gen/GraphNodeAnswerVm";
import { purgeDrafts } from "@/lib/kept-drafts";
import { ownRow } from "@/lib/stores/drafts-stone";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { restForTest } from "@/lib/stores/proposed-drafts";
import {
  asked,
  at,
  begins,
  countsUntilWritten,
  ends,
  isOverAtOnce,
  kept,
  MOMENTS,
  Page,
  pauses,
  settled,
  total,
  type,
} from "./answer-rig";

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({ onDragDropEvent: vi.fn(async () => () => {}) }),
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof ipc>()),
  windowEditsOpen: vi.fn(),
  windowEditsLook: vi.fn(),
  windowEditsTold: vi.fn(async () => {}),
  windowEditsCounted: vi.fn(async () => {}),
  windowReportEdits: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
  agentSessionOpen: vi.fn(),
  agentSessionClose: vi.fn(async () => {}),
  agentSendLine: vi.fn(async () => {}),
  agentMentionPreview: vi.fn(async (_: unknown, before: string, after: string) => ({
    ...{ before, after, token: null, rows: [], note: null },
  })),
  graphEdit: vi.fn(),
  recordingNoteStub: vi.fn(),
  recordingNoteStubSave: vi.fn(async () => {}),
  listPendingDrafts: vi.fn(async () => []),
  loadDraft: vi.fn(async () => null),
  saveDraft: vi.fn(async () => {}),
  clearDraft: vi.fn(async () => false),
  clearDraftMirror: vi.fn(async () => {}),
  mirrorDraft: vi.fn(async () => {}),
  approveDraft: vi.fn(async () => {}),
}));
vi.mock("sonner", () => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), info: vi.fn(), dismiss: vi.fn() }),
}));

const WORDS = "Typed, and not sent";
const SESSION = {
  ...{ agentMark: "A", database: "beta", sessionId: "s1", title: "Research" },
  ...{ displayName: "assistant · Research", handle: "jolly", agentActor: "assistant" },
  ...{ agentName: "Assistant", readOnly: false, archived: false, hasEarlier: false },
  ...{ loadingEarlier: false, complete: true, readsTrace: true, live: [], tools: [], messages: [] },
  ...{ items: [], folds: [], approvals: [], prefs: { viewMode: "normal" } },
  context: {
    ...{ used: null, window: null, label: "—", percent: null, meterPercent: null },
    ...{ ringBackground: "none", summary: "Unknown.", parts: [] },
  },
  footer: {
    ...{ model: "small", effort: "Default", shortModel: "small", effortCode: "D" },
    ...{ choosesModel: false, choosesEffort: false },
  },
} as unknown as ipc.AgentSessionViewVm;
const NODE = {
  ...{ domain: "harbor", kind: "Resource", title: "plan.md" },
  node: {
    ...{ domain: "harbor", id: "N1", kind: "Resource", title: "plan.md", description: null },
    ...{ titleGenerated: false, descriptionGenerated: false, lifecycle: "active" },
    ...{ mergedInto: null, revision: "3", pending: false, properties: [], tags: [] },
    ...{ connections: [], connectionsSentence: null, files: [], intents: [], editable: true },
    readOnlyReason: null,
  },
  ...{ sentence: null, createForEntry: null, createTitle: null, archivedNode: null },
  queueSentence: null,
} as unknown as GraphNodeAnswerVm;
/** The person leaves the map, and the stone on it. */
const goes = () => act(() => primaryViewStore.setState({ view: "inbox" }));
const press = (name: string) => fireEvent.click(screen.getByRole("button", { name }));

interface Editor {
  place: string;
  draw(): ReactNode;
  field(): Promise<HTMLElement>;
  /** Each way out, by what the person does, one thing after another. */
  out: Record<string, ((field: HTMLElement) => unknown)[] | ((field: HTMLElement) => unknown)>;
  /** When keeper asks, the words go where they belong: there is nothing to keep beside it. */
  isSavedWhenAsked?: boolean;
}
const EDITORS: Editor[] = [
  {
    place: "an answer to an agent",
    draw: () => {
      vi.mocked(ipc.agentSessionOpen).mockImplementation(async (_, hears) => {
        setTimeout(() => act(() => hears(SESSION)));
        return "subscription";
      });
      return (
        <TooltipProvider>
          <SessionView target={{ database: "beta", sessionId: "s1" }} />
        </TooltipProvider>
      );
    },
    field: async () => {
      const field = await screen.findByRole("textbox", { name: "Message" });
      await waitFor(() => expect(field).toBeEnabled());
      return field;
    },
    out: {
      "sending it": (field) => fireEvent.keyDown(field, { key: "Enter" }),
      "emptying it": (field) => type(field, ""),
      "leaving blanks there": (field) => type(field, "  "),
    },
  },
  {
    place: "a node's title",
    draw: () => {
      vi.mocked(ipc.graphEdit).mockResolvedValue({
        ...{ kept: true, requestId: "R1", sentence: "kept", createdNode: null },
      });
      return <NodePanel load={async () => NODE} loadKey="N1" />;
    },
    field: async () => {
      fireEvent.click(await screen.findByRole("button", { name: "Rename" }));
      return screen.getByRole("textbox", { name: "Title" });
    },
    out: { Save: () => press("Save"), Cancel: () => press("Cancel") },
  },
  {
    place: "the note of a recording",
    draw: () => {
      vi.mocked(ipc.recordingNoteStub).mockResolvedValue({
        ...{ path: "/r/standup.md", filename: "standup.md", contents: "# Standup\n" },
        ...{ bodyOffset: 0, inVault: false, sessionId: "r1", relativePath: "standup.md" },
      });
      return <RecordingNoteStub folder="/r/standup" />;
    },
    field: () => screen.findByDisplayValue("# Standup"),
    out: { "leaving the field": (field) => fireEvent.blur(field) },
  },
  {
    place: "the person's own draft on the map",
    isSavedWhenAsked: true,
    draw: () => {
      const draft = {
        ...{ accountId: "a", accountUserId: "@ana:h", hueIndex: 0, roomId: "!r" },
        ...{ displayName: "Crew", network: null, body: "As it was", updatedTs: 0 },
      };
      vi.mocked(ipc.listPendingDrafts).mockResolvedValue([draft]);
      vi.mocked(ipc.loadDraft).mockResolvedValue(draft.body);
      primaryViewStore.setState({ view: RIVER_VIEW });
      return <DraftsStoneBody bodyKey={ownRow("a", "!r")} {...({} as PlaceBodyProps)} />;
    },
    field: async () => {
      fireEvent.click(await screen.findByRole("button", { name: "Edit" }));
      restForTest();
      restOwnForTest();
      return screen.findByRole("textbox", { name: "Edit draft for Crew" });
    },
    out: {
      Done: () => press("Done"),
      "Undo my changes": () => press("Undo my changes"),
      Discard: () => press("Discard"),
      Send: () => press("Send"),
      "going from the stone": goes,
      "typing it back and Done": [(it) => type(it, "As it was"), () => press("Done")],
      "typing it back and going": [(it) => type(it, "As it was"), goes],
      "emptying it and going": [(it) => type(it, ""), goes],
    },
  },
];
const EXITS = EDITORS.flatMap(({ out, ...editor }) =>
  Object.entries(out).map(([exit, leave]) => ({ ...editor, exit, leave })),
);

beforeEach(() => {
  vi.clearAllMocks();
  begins();
});
afterEach(async () => {
  purgeDrafts();
  await ends();
});

it.each(
  EDITORS,
)("$place is on this device soon after the person pauses, though nobody asks", async ({
  draw,
  field,
}) => {
  render(<Page>{draw()}</Page>);
  await settled();
  type(await field(), WORDS);
  await pauses(300);
  expect(kept()).toEqual([]);
  await pauses(150);
  expect(kept().map(([, text]) => text)).toEqual([WORDS]);
});

it.each(EDITORS)("$place counts from the key until the disk has it, and no longer", async ({
  draw,
  field,
}) => {
  render(<Page>{draw()}</Page>);
  await settled();
  const it = await field();
  await countsUntilWritten((more) => type(it, `${WORDS}${more}`));
});

describe.each(EXITS)("$place, after $exit", ({ draw, field, leave, isSavedWhenAsked }) => {
  it("counts no more, though its write is under way", async () => {
    render(<Page>{draw()}</Page>);
    await settled();
    const it = await field();
    type(it, WORDS);
    await isOverAtOnce(async () => {
      for (const step of [leave].flat()) await act(async () => void (await step(it)));
    });
  });

  it.each(
    isSavedWhenAsked ? MOMENTS.slice(1) : MOMENTS,
  )("is offered to nobody, %s", async (moment) => {
    render(<Page>{draw()}</Page>);
    await settled();
    const it = await field();
    const offered = await at(
      moment,
      () => type(it, WORDS),
      async () => {
        for (const step of [leave].flat()) await act(async () => void (await step(it)));
      },
    );
    expect(kept()).toEqual([]);
    expect(offered).toEqual([]);
  });
});

it("counts an answer to an agent until it is through, though its view was closed meanwhile", async () => {
  const { draw, field } = EDITORS[0];
  const page = render(<Page>{draw()}</Page>);
  await settled();
  let arrives = () => {};
  vi.mocked(ipc.agentSendLine).mockReturnValueOnce(new Promise((ok) => (arrives = ok)));
  type(await field(), WORDS);
  fireEvent.keyDown(await field(), { key: "Enter" });
  await settled();
  expect(ipc.agentSendLine).toHaveBeenCalledTimes(1);
  expect(await total(), "on its way").toBe(1);
  page.rerender(<Page />);
  await settled();
  expect(screen.queryByRole("textbox", { name: "Message" })).toBeNull();
  expect(await total(), "its view is closed").toBe(1);
  arrives();
  await settled();
  await pauses(2_000);
  expect(await total(), "it is through").toBe(0);
});

it("writes the person's own draft into the room's as keeper asks, and beside it where that has another text", async () => {
  const { draw, field } = EDITORS.find(({ isSavedWhenAsked }) => isSavedWhenAsked) ?? EDITORS[0];
  render(<Page>{draw()}</Page>);
  await settled();
  const it = await field();
  type(it, WORDS);
  expect(await asked("quitting")).toBe(true);
  expect(ipc.saveDraft).toHaveBeenCalledExactlyOnceWith("a", "!r", WORDS);
  expect(kept()).toEqual([]);
  // Another window wrote there meanwhile: neither text takes the other's place.
  vi.mocked(ipc.loadDraft).mockResolvedValue("Of another window");
  type(it, `${WORDS}!`);
  expect(await asked("quitting")).toBe(true);
  expect(ipc.saveDraft).toHaveBeenCalledTimes(1);
  expect(kept().map(([, text]) => text)).toEqual([`${WORDS}!`]);
});

it("has the words again that were kept beside the draft, also where React draws the card twice", async () => {
  const { draw, field } = EDITORS.find(({ isSavedWhenAsked }) => isSavedWhenAsked) ?? EDITORS[0];
  const first = render(<Page>{draw()}</Page>);
  await settled();
  vi.mocked(ipc.loadDraft).mockResolvedValue("Of another window");
  type(await field(), WORDS);
  await act(async () => void goes());
  await pauses();
  expect(kept().map(([, text]) => text)).toEqual([WORDS]);
  first.unmount();
  render(
    <StrictMode>
      <Page>{draw()}</Page>
    </StrictMode>,
  );
  expect(await screen.findByRole("textbox", { name: "Edit draft for Crew" })).toHaveValue(WORDS);
  await pauses(2_000);
  expect(kept().map(([, text]) => text)).toEqual([WORDS]);
});

it("keeps an answer to an agent that was refused, also where it was just being written", async () => {
  const [{ draw, field }] = EDITORS;
  render(<Page>{draw()}</Page>);
  await settled();
  const it = await field();
  vi.mocked(ipc.agentSendLine).mockRejectedValueOnce(new Error("no answer"));
  await at(
    "while its write is under way",
    () => type(it, WORDS),
    () => act(async () => void fireEvent.keyDown(it, { key: "Enter" })),
  );
  expect(it).toHaveValue(WORDS);
  expect(kept().map(([, text]) => text)).toEqual([WORDS]);
});
