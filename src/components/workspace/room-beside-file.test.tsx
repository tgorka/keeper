/**
 * Component tests of who sees what when a room stands beside an open file
 * (epic-rooms story 6.7; C6-REQ-16, C6-REQ-17, CV/AD-8, CV/AD-10).
 *
 * Uses `RoomsStandin` (checked against `catalogue/modules/rooms.json` and `keeper-rooms`)
 * with four actors in domain `alpha`:
 * - Ana (file reader, room owner)
 * - Ben (file reader, room member)
 * - Clara (file reader, NOT in the room)
 * - David (room member who may NOT read the file)
 * - Helper (room agent — never any person's private chat agent)
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  clearAppliedHandovers,
  clearChatDraft,
  NOT_KEPT_CHAT_AUDIENCE,
} from "@/components/companion-chat";
import {
  clearAllRoomDraftsForTest,
  readRoomDraft,
  roomDraftKey,
} from "@/components/rooms/room-draft-storage";
import { RoomView } from "@/components/rooms/room-view";
import { CommentsPanel } from "@/components/viewers/comments/comments-panel";
import { resetCoreClientForTest } from "@/lib/core";
import type { PinnedConversationVm } from "@/lib/ipc/client";
import type { CompanionSettingsVm } from "@/lib/ipc/gen/CompanionSettingsVm";
import type { CompanionStatusVm } from "@/lib/ipc/gen/CompanionStatusVm";
import type { CompanionTranscriptVm } from "@/lib/ipc/gen/CompanionTranscriptVm";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { resetCompanionForTest } from "@/lib/stores/companion";
import type { PassageComment } from "@/lib/viewers/comment-types";
import {
  companionPage,
  companionSettings,
  companionStatus,
  companionThread,
} from "../../../dev/companion-fixture";
import { resetFileConversationsForTest } from "./file-conversation-storage";
import { resetFileRoomsForTest } from "./file-room-storage";
import { OpenFileWorkspace } from "./open-file-workspace";
import {
  AGENT_SILENCE_NOTICE,
  NOT_E2EE_NOTICE,
  RoomsStandin,
  type StandinRoom,
} from "./rooms-standin";
import { resetWorkspacePrefsForTest } from "./workspace-prefs";

const SERVER = "https://hq.example";
const DOMAIN = "alpha";
const TARGET = { server: SERVER, domain: DOMAIN };
const FILE_ENTRY_ID = "01J0000000000000000000F001";
const FILE_NAME = "plan.md";
const FILE_LINK = `keeper://d/${DOMAIN}/path/notes/${FILE_NAME}`;
const ROOM_PRIMARY = "dev-ana.1";
const ROOM_SECONDARY = "dev-ana.2";

const THREAD_PRIVATE: ThreadRowVm = companionThread("t-private", {
  title: "My private notes",
  updatedAtMs: 5_000,
});
const PINNED_PRIVATE: PinnedConversationVm = {
  label: "My private notes",
  threadId: "t-private",
  environmentId: null,
};

const T0 = 1_792_454_400_000;

function makeStandin(opts?: {
  olderServer?: boolean;
  extraRooms?: StandinRoom[];
  withAgent?: boolean;
}): RoomsStandin {
  const withAgent = opts?.withAgent ?? true;
  const members: StandinRoom["members"] = [
    {
      actorId: "ana",
      role: "owner",
      addedByActor: "ana",
      addedAtMs: T0,
      readUntil: T0 + 10_000,
      present: true,
    },
    {
      actorId: "ben",
      role: "person",
      addedByActor: "ana",
      addedAtMs: T0 + 1_000,
      readUntil: T0 + 10_000,
      present: true,
    },
    {
      actorId: "david",
      role: "person",
      addedByActor: "ana",
      addedAtMs: T0 + 2_000,
      readUntil: T0 + 10_000,
      present: false,
    },
    ...(withAgent
      ? [
          {
            actorId: "helper",
            role: "agent" as const,
            addedByActor: "ana",
            addedAtMs: T0 + 3_000,
            readUntil: null,
            present: false,
          },
        ]
      : []),
  ];

  return new RoomsStandin({
    server: SERVER,
    domain: DOMAIN,
    olderServer: opts?.olderServer,
    actors: [
      { actorId: "ana", displayName: "Ana", kind: "person" },
      { actorId: "ben", displayName: "Ben", kind: "person" },
      { actorId: "clara", displayName: "Clara", kind: "person" },
      { actorId: "david", displayName: "David", kind: "person" },
      { actorId: "helper", displayName: "Helper", kind: "agent" },
    ],
    files: [
      {
        entryId: FILE_ENTRY_ID,
        name: FILE_NAME,
        path: `notes/${FILE_NAME}`,
        link: FILE_LINK,
        // Ana, Ben, and Clara may read the file; David may NOT.
        readableBy: new Set(["ana", "ben", "clara"]),
      },
    ],
    rooms: [
      {
        id: ROOM_PRIMARY,
        domain: DOMAIN,
        title: "Alpha planning",
        entryId: FILE_ENTRY_ID,
        archived: false,
        createdByActor: "ana",
        createdAtMs: T0,
        lastActivityMs: T0 + 20_000,
        members,
        messages: [
          {
            id: "01J00000000000000000000001",
            roomId: ROOM_PRIMARY,
            pageKey: `${ROOM_PRIMARY}/2026-10`,
            authorActor: "ana",
            toActors: ["ben", "david"],
            replyToId: null,
            body: "Shared room note on section 2.",
            metadata: null,
            createdAtMs: T0 + 20_000,
          },
        ],
      },
      ...(opts?.extraRooms ?? []),
    ],
  });
}

function makeCompanionFallback(opts?: {
  status?: CompanionStatusVm;
  settings?: CompanionSettingsVm;
  threads?: ThreadRowVm[];
  onSend?: (input: Record<string, unknown>) => void;
}) {
  const status = opts?.status ?? companionStatus(null);
  const settings = opts?.settings ?? companionSettings(status, { choices: [] });
  const threads = opts?.threads ?? [THREAD_PRIVATE];
  const onSend = opts?.onSend ?? vi.fn();

  const fallback = async (operation: string, input: Record<string, unknown>) => {
    if (operation === "companion.status") return status;
    if (operation === "companion.settings") return settings;
    if (operation === "companion.threads") return companionPage(threads);
    if (operation === "companion.transcript") {
      if (input.afterSequence !== undefined) {
        return await new Promise<CompanionTranscriptVm>(() => {});
      }
      const threadId = String(input.threadId ?? "");
      return {
        threadId,
        title: threads.find((t) => t.id === threadId)?.title ?? threadId,
        sequence: 1,
        runId: null,
        runPhase: "idle",
        lastError: null,
        pending: null,
        reset: true,
        live: true,
        items: [
          {
            kind: "message",
            id: `m-${threadId}-1`,
            role: "assistant",
            text: "Your own local agent is ready.",
            streaming: false,
            atMs: 1_000,
            inherited: false,
            attachments: [],
          },
        ],
        events: [],
      } satisfies CompanionTranscriptVm;
    }
    if (operation === "companion.send") {
      onSend(input);
      return { messageId: "m-priv-sent", sequence: 2 };
    }
    throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
  };
  return { fallback, onSend };
}

beforeEach(() => {
  resetCompanionForTest(null);
  resetWorkspacePrefsForTest();
  resetFileConversationsForTest();
  resetFileRoomsForTest();
  clearAllRoomDraftsForTest();
  clearChatDraft("t-private");
  clearAppliedHandovers("t-private");
});

afterEach(() => {
  cleanup();
  resetCoreClientForTest();
  resetCompanionForTest(null);
  resetWorkspacePrefsForTest();
  resetFileConversationsForTest();
  resetFileRoomsForTest();
  clearAllRoomDraftsForTest();
});

describe("Story 6.7 — A room stands beside a file (C6-REQ-16, C6-REQ-17)", () => {
  it("loads nothing of rooms until the person opens the rooms side, and names who reads each in the switch and above the text field with independent drafts", async () => {
    const standin = makeStandin();
    const { fallback } = makeCompanionFallback();
    resetCoreClientForTest(standin.clientFor("ana", fallback));

    render(
      <OpenFileWorkspace
        label={FILE_NAME}
        fileLink={FILE_LINK}
        domain={TARGET}
        entryId={FILE_ENTRY_ID}
        readPinnedCompanion={async () => PINNED_PRIVATE}
      >
        {() => <div data-testid="open-file-body">Secret plan contents</div>}
      </OpenFileWorkspace>,
    );

    // Starts on Private chat; ZERO rooms.* calls have happened before opening File rooms.
    const chat = await screen.findByTestId("companion-chat");
    expect(standin.calls.filter((c) => c.operation.startsWith("rooms."))).toEqual([]);

    // Switch clearly names both sides AND who reads each right inside the switch itself.
    const asideSwitch = screen.getByTestId("workspace-aside-switch");
    const privateTab = within(asideSwitch).getByTestId("aside-tab-private");
    const roomsTab = within(asideSwitch).getByTestId("aside-tab-rooms");
    expect(privateTab).toHaveAttribute("aria-selected", "true");
    expect(privateTab).toHaveTextContent(/private/i);
    await waitFor(() => {
      expect(privateTab).toHaveTextContent(/only you|private to this device/i);
    });
    expect(roomsTab).toHaveTextContent(/room/i);
    expect(roomsTab).toHaveTextContent(/shared/i);
    expect(roomsTab).toHaveTextContent(/not e2ee|not end-to-end encrypted/i);

    // Above the private text field, who reads it stands before a word is written.
    const privateComposerAudience = within(chat).getByTestId("companion-chat-composer-audience");
    await waitFor(() => {
      expect(privateComposerAudience).toHaveTextContent(NOT_KEPT_CHAT_AUDIENCE);
    });
    const privateInput = within(chat).getByTestId("companion-chat-input") as HTMLTextAreaElement;
    expect(
      privateComposerAudience.compareDocumentPosition(privateInput) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // Type a private draft.
    fireEvent.change(privateInput, { target: { value: "Private question for my own agent" } });
    expect(privateInput.value).toBe("Private question for my own agent");

    // Open the File rooms side: NOW rooms load.
    fireEvent.click(roomsTab);
    const roomView = await screen.findByTestId("room-view");
    expect(standin.calls.some((c) => c.operation === "rooms.list")).toBe(true);
    expect(roomView).toHaveTextContent("Alpha planning");
    expect(roomView).toHaveTextContent("Shared room note on section 2.");

    // Switch updates to show current room readers; above the room text field stands who reads it.
    await waitFor(() => {
      expect(roomsTab).toHaveTextContent(/Ana.*Ben.*David/);
    });
    const roomComposerReaders = within(roomView).getByTestId("room-composer-readers");
    expect(roomComposerReaders).toHaveTextContent(/Ana, Ben, David/);
    expect(roomComposerReaders).toHaveTextContent(/not end-to-end encrypted/i);
    const roomInput = within(roomView).getByRole("textbox", {
      name: "Message",
    }) as HTMLTextAreaElement;
    expect(
      roomComposerReaders.compareDocumentPosition(roomInput) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // Room draft is completely empty (never shares the private draft!).
    expect(roomInput.value).toBe("");
    fireEvent.change(roomInput, { target: { value: "Shared thought for the room" } });

    // Switch back to Private chat: private draft is intact and does not contain room draft.
    fireEvent.click(privateTab);
    const privateInputAgain = (await screen.findByTestId(
      "companion-chat-input",
    )) as HTMLTextAreaElement;
    expect(privateInputAgain.value).toBe("Private question for my own agent");

    // Switch back to File rooms: room draft is intact and does not contain private draft.
    fireEvent.click(roomsTab);
    const roomInputAgain = (await screen.findByRole("textbox", {
      name: "Message",
    })) as HTMLTextAreaElement;
    expect(roomInputAgain.value).toBe("Shared thought for the room");
  });

  it("Case 1 (C6-REQ-16): Ana and Ben who may read the file and are in the room see one shared conversation", async () => {
    const standin = makeStandin();
    const { fallback } = makeCompanionFallback();

    // Ana opens the file and room, and posts a message.
    resetCoreClientForTest(standin.clientFor("ana", fallback));
    const anaView = render(
      <OpenFileWorkspace
        label={FILE_NAME}
        fileLink={FILE_LINK}
        domain={TARGET}
        entryId={FILE_ENTRY_ID}
        initialSide="rooms"
      >
        {() => <div data-testid="open-file-body">Plan body for Ana</div>}
      </OpenFileWorkspace>,
    );

    const anaRoom = await screen.findByTestId("room-view");
    expect(anaRoom).toHaveAttribute("data-room-id", ROOM_PRIMARY);
    expect(screen.getByTestId("open-file-body")).toBeInTheDocument();
    const anaInput = within(anaRoom).getByRole("textbox", { name: "Message" });
    fireEvent.change(anaInput, { target: { value: "Let us finalize milestone 2." } });
    fireEvent.click(within(anaRoom).getByRole("button", { name: "Send" }));
    await within(anaRoom).findByText("Let us finalize milestone 2.");
    anaView.unmount();

    // Ben opens the same file and room and sees the exact same conversation + Ana's message.
    resetCoreClientForTest(standin.clientFor("ben", fallback));
    render(
      <OpenFileWorkspace
        label={FILE_NAME}
        fileLink={FILE_LINK}
        domain={TARGET}
        entryId={FILE_ENTRY_ID}
        initialSide="rooms"
      >
        {() => <div data-testid="open-file-body">Plan body for Ben</div>}
      </OpenFileWorkspace>,
    );

    const benRoom = await screen.findByTestId("room-view");
    expect(benRoom).toHaveAttribute("data-room-id", ROOM_PRIMARY);
    expect(screen.getByTestId("open-file-body")).toBeInTheDocument();
    expect(benRoom).toHaveTextContent("Shared room note on section 2.");
    expect(benRoom).toHaveTextContent("Let us finalize milestone 2.");
  });

  it("tells a file reader who is not in any room honestly and lets them create one naming the file with unpressed reader proposals", async () => {
    const standin = makeStandin();
    const { fallback } = makeCompanionFallback();
    resetCoreClientForTest(standin.clientFor("clara", fallback));

    render(
      <OpenFileWorkspace
        label={FILE_NAME}
        fileLink={FILE_LINK}
        domain={TARGET}
        entryId={FILE_ENTRY_ID}
        initialSide="rooms"
      >
        {() => <div data-testid="open-file-body">Plan body for Clara</div>}
      </OpenFileWorkspace>,
    );

    // Clara is NOT in Alpha planning; keeper tells her honestly it cannot know of rooms she is not in.
    const empty = await screen.findByTestId("file-rooms-empty");
    expect(empty).toHaveTextContent(/cannot know/i);
    expect(empty).toHaveTextContent(/not in/i);
    expect(screen.queryByText("Alpha planning")).toBeNull();
    expect(screen.queryByText("Shared room note on section 2.")).toBeNull();

    // Start creating a room from here: names the file, proposes people from directory, NONE pre-selected.
    fireEvent.click(
      within(empty).getByRole("button", { name: /make a room|start a room|create/i }),
    );
    const form = await screen.findByTestId("create-room-form");
    expect(form).toHaveTextContent(FILE_NAME);
    const titleInput = within(form).getByRole("textbox", {
      name: "Room title",
    }) as HTMLInputElement;
    expect(titleInput.value).toContain(FILE_NAME);
    expect(form).toHaveTextContent("Everybody in the room sees its title");
    expect(form).toHaveTextContent(/who may read this file/);

    // Proposed people from the domain's directory are unpressed (none invited without a press).
    const anaBtn = within(form).getByRole("button", { name: /^Ana$/ });
    const benBtn = within(form).getByRole("button", { name: /^Ben$/ });
    expect(anaBtn).toHaveAttribute("aria-pressed", "false");
    expect(benBtn).toHaveAttribute("aria-pressed", "false");

    // Clara chooses Ben only (presses Ben), never Ana.
    fireEvent.click(benBtn);
    expect(benBtn).toHaveAttribute("aria-pressed", "true");
    expect(anaBtn).toHaveAttribute("aria-pressed", "false");

    fireEvent.click(within(form).getByRole("button", { name: "Create room" }));

    await screen.findByTestId("room-view");
    const createCall = standin.calls.find((c) => c.operation === "rooms.create");
    expect(createCall).toBeDefined();
    expect(createCall?.input).toMatchObject({
      target: TARGET,
      entry_id: FILE_ENTRY_ID,
      invite: ["ben"],
    });
  });

  it("says so when it does not know who may read the file", async () => {
    const standin = makeStandin();
    const { fallback } = makeCompanionFallback();
    const client = standin.clientFor("clara", fallback);
    const call = client.call.bind(client) as (
      operation: string,
      input: unknown,
    ) => Promise<unknown>;
    resetCoreClientForTest({
      ...client,
      call: ((operation: string, input: unknown) =>
        operation === "accounts.domains"
          ? Promise.reject(new Error("not here"))
          : call(operation, input)) as typeof client.call,
      watch: client.watch.bind(client),
      describe: client.describe.bind(client),
    });
    render(
      <OpenFileWorkspace
        label={FILE_NAME}
        fileLink={FILE_LINK}
        domain={TARGET}
        entryId={FILE_ENTRY_ID}
        initialSide="rooms"
      >
        {() => <div>Plan body for Clara</div>}
      </OpenFileWorkspace>,
    );
    const empty = await screen.findByTestId("file-rooms-empty");
    fireEvent.click(within(empty).getByRole("button", { name: /start a room/i }));
    const form = await screen.findByTestId("create-room-form");
    expect(form).toHaveTextContent("Keeper does not know who of them may read this file");
    expect(form).not.toHaveTextContent("who may read this file Choose");
  });

  it("C6-REQ-17: Ask privately opens the person's own chat with nothing of the room carried over, and only carries a passage or file link on explicit press", async () => {
    const standin = makeStandin();
    const { fallback, onSend } = makeCompanionFallback();
    resetCoreClientForTest(standin.clientFor("ana", fallback));

    render(
      <OpenFileWorkspace
        label={FILE_NAME}
        fileLink={FILE_LINK}
        domain={TARGET}
        entryId={FILE_ENTRY_ID}
        initialSide="rooms"
        readPinnedCompanion={async () => PINNED_PRIVATE}
      >
        {() => <div data-testid="open-file-body">Plan body</div>}
      </OpenFileWorkspace>,
    );

    const room = await screen.findByTestId("room-view");
    const roomInput = within(room).getByRole("textbox", { name: "Message" });
    fireEvent.change(roomInput, { target: { value: "Unsent room draft stays in room" } });

    const roomCallsBefore = standin.calls.filter((c) => c.operation === "rooms.send").length;

    // 1. Plain "Ask privately": opens private chat with NOTHING carried over from the room.
    fireEvent.click(screen.getByTestId("room-ask-privately"));
    const chat = await screen.findByTestId("companion-chat");
    const privateInput = within(chat).getByTestId("companion-chat-input") as HTMLTextAreaElement;
    expect(privateInput.value).toBe("");

    // Send a private message; nothing goes back into the room.
    fireEvent.change(privateInput, { target: { value: "Private question only for my agent" } });
    fireEvent.click(within(chat).getByTestId("companion-chat-send"));
    await waitFor(() => expect(onSend).toHaveBeenCalledTimes(1));
    expect(standin.calls.filter((c) => c.operation === "rooms.send").length).toBe(roomCallsBefore);

    // 2. Return to the room: room draft is untouched and room has no record of the private chat.
    fireEvent.click(screen.getByTestId("aside-tab-rooms"));
    const roomAgain = await screen.findByTestId("room-view");
    expect(
      (within(roomAgain).getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement).value,
    ).toBe("Unsent room draft stays in room");
    expect(roomAgain).not.toHaveTextContent("Private question only for my agent");

    // 3. Explicit press on a message's "Ask privately" carries ONLY that quoted passage + file link as an unsent draft.
    const msgAskPrivately = within(roomAgain).getByRole("button", {
      name: /Ask privately about message from Ana/i,
    });
    fireEvent.click(msgAskPrivately);
    const chatAfterQuote = await screen.findByTestId("companion-chat");
    const quotedInput = within(chatAfterQuote).getByTestId(
      "companion-chat-input",
    ) as HTMLTextAreaElement;
    expect(quotedInput.value).toContain("Shared room note on section 2.");
    expect(quotedInput.value).toContain(FILE_LINK);
    // 4. Return to room and press "Take file link privately": carries ONLY the file link as an unsent draft.
    fireEvent.click(screen.getByTestId("aside-tab-rooms"));
    await screen.findByTestId("room-view");
    fireEvent.click(screen.getByTestId("room-ask-privately-file-link"));
    const chatAfterFileLink = await screen.findByTestId("companion-chat");
    const fileLinkInput = within(chatAfterFileLink).getByTestId(
      "companion-chat-input",
    ) as HTMLTextAreaElement;
    expect(fileLinkInput.value).toContain(`File: ${FILE_LINK}`);
    expect(onSend).toHaveBeenCalledTimes(1);
    expect(standin.calls.filter((c) => c.operation === "rooms.send").length).toBe(roomCallsBefore);
  });

  it("matches catalogue/modules/rooms.json schemas for rooms.* operations in RoomsStandin", async () => {
    const snapshot = JSON.parse(
      readFileSync(resolve(process.cwd(), "catalogue/modules/rooms.json"), "utf8"),
    ) as {
      operations: Array<{
        id: string;
        output?: { required?: string[] };
      }>;
    };
    const byId = new Map(snapshot.operations.map((op) => [op.id, op]));

    const standin = makeStandin();
    const listOut = (await standin.callAs("ana", "rooms.list", {
      target: TARGET,
      entry_id: FILE_ENTRY_ID,
      include_archived: true,
    })) as Record<string, unknown>;
    for (const req of byId.get("rooms.list")?.output?.required ?? []) {
      expect(listOut).toHaveProperty(req);
    }

    const readOut = (await standin.callAs("ana", "rooms.read", {
      target: TARGET,
      room_id: ROOM_PRIMARY,
    })) as Record<string, unknown>;
    for (const req of byId.get("rooms.read")?.output?.required ?? []) {
      expect(readOut).toHaveProperty(req);
    }

    const previewOut = (await standin.callAs("ana", "rooms.preview_addressees", {
      target: TARGET,
      room_id: ROOM_PRIMARY,
      mentions: [],
    })) as Record<string, unknown>;
    for (const req of byId.get("rooms.preview_addressees")?.output?.required ?? []) {
      expect(previewOut).toHaveProperty(req);
    }

    const createOut = (await standin.callAs("clara", "rooms.create", {
      target: TARGET,
      title: "Contract check",
      entry_id: FILE_ENTRY_ID,
      invite: [],
    })) as Record<string, unknown>;
    for (const req of byId.get("rooms.create")?.output?.required ?? []) {
      expect(createOut).toHaveProperty(req);
    }

    const sendOut = (await standin.callAs("ana", "rooms.send", {
      target: TARGET,
      room_id: ROOM_PRIMARY,
      body: "Contract check msg",
      mentions: [],
    })) as Record<string, unknown>;
    for (const req of byId.get("rooms.send")?.output?.required ?? []) {
      expect(sendOut).toHaveProperty(req);
    }
  });

  it("Case 2: a room member who may not read the file sees the room without file name or content and is told so", async () => {
    const standin = makeStandin();
    resetCoreClientForTest(standin.clientFor("david"));

    render(<RoomView target={TARGET} roomId={ROOM_PRIMARY} />);

    const room = await screen.findByTestId("room-view");
    expect(room).toHaveTextContent("Alpha planning");
    expect(room).toHaveTextContent("Shared room note on section 2.");
    // Must NEVER show the file name, path, or content that the server did not share with David.
    expect(room).not.toHaveTextContent(FILE_NAME);
    expect(room).not.toHaveTextContent("notes/plan.md");
    expect(room).not.toHaveTextContent("Secret plan contents");
    // Must tell David plainly that he does not have access to the linked file.
    const unreadable = within(room).getByTestId("room-file-unreadable");
    expect(unreadable).toHaveTextContent(/cannot read|do not have access/i);
  });

  it("Case 3: when the right to the file ends, the file closes and the room stays open", async () => {
    const standin = makeStandin();
    const { fallback } = makeCompanionFallback();
    resetCoreClientForTest(standin.clientFor("ben", fallback));

    let triggerFileAccessLost: ((sentence?: string) => void) | undefined;

    render(
      <OpenFileWorkspace
        label={FILE_NAME}
        fileLink={FILE_LINK}
        domain={TARGET}
        entryId={FILE_ENTRY_ID}
        initialSide="rooms"
      >
        {({ onFileAccessLost }) => {
          triggerFileAccessLost = onFileAccessLost;
          return <div data-testid="open-file-body">Confidential plan body</div>;
        }}
      </OpenFileWorkspace>,
    );

    const room = await screen.findByTestId("room-view");
    expect(screen.getByTestId("open-file-body")).toBeInTheDocument();
    const roomInput = within(room).getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement;
    fireEvent.change(roomInput, { target: { value: "Still writing in the room" } });

    // Server revokes Ben's right to the file while the workspace is open.
    standin.revokeFileAccess("ben", FILE_ENTRY_ID);
    act(() => {
      triggerFileAccessLost?.("You no longer have access to this file.");
    });

    // The file closes (body and file title gone), while the room stays open with its draft.
    await waitFor(() => {
      expect(screen.queryByTestId("open-file-body")).toBeNull();
    });
    const stayedRoom = screen.getByTestId("room-view");
    expect(stayedRoom).toBeInTheDocument();
    expect(
      (within(stayedRoom).getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement).value,
    ).toBe("Still writing in the room");
    expect(screen.getByTestId("workspace-file-closed-notice")).toHaveTextContent(/file.*closed/i);
  });

  it("Case 4: when room membership ends, the room closes with its draft kept (6.3) and the file stays open", async () => {
    const standin = makeStandin();
    const { fallback } = makeCompanionFallback();
    resetCoreClientForTest(standin.clientFor("ben", fallback));

    render(
      <OpenFileWorkspace
        label={FILE_NAME}
        fileLink={FILE_LINK}
        domain={TARGET}
        entryId={FILE_ENTRY_ID}
        initialSide="rooms"
      >
        {() => <div data-testid="open-file-body">Plan stays open for Ben</div>}
      </OpenFileWorkspace>,
    );

    const room = await screen.findByTestId("room-view");
    const roomInput = within(room).getByRole("textbox", { name: "Message" });
    fireEvent.change(roomInput, { target: { value: "My unsent room draft before removal" } });

    // Ana removes Ben from the room while Ben is looking at file + room.
    act(() => {
      standin.removeMemberFromServer(ROOM_PRIMARY, "ben");
    });

    // Room closes with its draft kept (6.3), AND the file stays open!
    const removed = await screen.findByTestId("room-removed-state");
    expect(removed).toHaveTextContent(/removed from this room/i);
    expect(within(removed).getByLabelText("Kept unsent draft")).toHaveValue(
      "My unsent room draft before removal",
    );
    expect(readRoomDraft(roomDraftKey(TARGET, ROOM_PRIMARY))).toBe(
      "My unsent room draft before removal",
    );
    expect(screen.getByTestId("open-file-body")).toBeInTheDocument();
    expect(screen.queryByTestId("room-view")).toBeNull();
  });

  it("hands passage comments into the room's draft once, never sent automatically, with quote and file link", async () => {
    const standin = makeStandin();
    const { fallback } = makeCompanionFallback();
    resetCoreClientForTest(standin.clientFor("ana", fallback));

    const comment: PassageComment = {
      id: "c-room-1",
      fileLink: FILE_LINK,
      fileName: FILE_NAME,
      quote: "Deliver milestone 2 by Friday.",
      anchor: { kind: "line", line: 12, endLine: 12 },
      note: "Can we push this to Monday?",
    };
    const removed: string[] = [];

    render(
      <OpenFileWorkspace
        label={FILE_NAME}
        fileLink={FILE_LINK}
        domain={TARGET}
        entryId={FILE_ENTRY_ID}
        initialSide="rooms"
      >
        {({ onPutCommentsInChat, commentDestinationLabel }) => (
          <CommentsPanel
            fileLink={FILE_LINK}
            fileName={FILE_NAME}
            selection={null}
            composing={false}
            onComposingChange={() => {}}
            comments={[comment]}
            onAddComment={() => {}}
            onRemoveComment={(id) => removed.push(id)}
            onClearComments={() => {}}
            onPutInChat={onPutCommentsInChat ?? (async () => false)}
            submitLabel={commentDestinationLabel}
            onClose={() => {}}
          />
        )}
      </OpenFileWorkspace>,
    );

    const room = await screen.findByTestId("room-view");
    const roomInput = within(room).getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement;
    fireEvent.change(roomInput, { target: { value: "Existing room thought." } });

    const putBtn = screen.getByRole("button", { name: /Put in the room/i });
    fireEvent.click(putBtn);

    await waitFor(() => {
      expect(roomInput.value).toContain("Existing room thought.");
      expect(roomInput.value).toContain("Deliver milestone 2 by Friday.");
      expect(roomInput.value).toContain("Can we push this to Monday?");
      expect(roomInput.value).toContain(FILE_LINK);
      expect(removed).toEqual(["c-room-1"]);
    });

    // Never sent automatically!
    expect(standin.calls.filter((c) => c.operation === "rooms.send")).toEqual([]);
  });

  it("lists several rooms of one file by last activity and remembers the last one used per file on this device", async () => {
    const olderRoom: StandinRoom = {
      id: ROOM_SECONDARY,
      domain: DOMAIN,
      title: "Older design review",
      entryId: FILE_ENTRY_ID,
      archived: false,
      createdByActor: "ana",
      createdAtMs: T0 - 50_000,
      lastActivityMs: T0 + 5_000,
      members: [
        {
          actorId: "ana",
          role: "owner",
          addedByActor: "ana",
          addedAtMs: T0 - 50_000,
          readUntil: T0,
          present: false,
        },
        {
          actorId: "ben",
          role: "person",
          addedByActor: "ana",
          addedAtMs: T0 - 50_000,
          readUntil: T0,
          present: false,
        },
      ],
      messages: [],
    };
    const newestRoom: StandinRoom = {
      id: "dev-ana.3",
      domain: DOMAIN,
      title: "Newest launch check",
      entryId: FILE_ENTRY_ID,
      archived: false,
      createdByActor: "ana",
      createdAtMs: T0,
      lastActivityMs: T0 + 99_000,
      members: [
        {
          actorId: "ana",
          role: "owner",
          addedByActor: "ana",
          addedAtMs: T0,
          readUntil: T0,
          present: false,
        },
      ],
      messages: [],
    };

    const standin = makeStandin({ extraRooms: [olderRoom, newestRoom] });
    const { fallback } = makeCompanionFallback();
    resetCoreClientForTest(standin.clientFor("ana", fallback));

    const first = render(
      <OpenFileWorkspace
        label={FILE_NAME}
        fileLink={FILE_LINK}
        domain={TARGET}
        entryId={FILE_ENTRY_ID}
        initialSide="rooms"
      >
        {() => <div>File body</div>}
      </OpenFileWorkspace>,
    );

    // Lists all rooms of this file ordered by last activity descending.
    const list = await screen.findByTestId("file-rooms-list");
    const items = within(list).getAllByTestId("file-rooms-list-item");
    expect(items.map((el) => el.getAttribute("data-room-id"))).toEqual([
      "dev-ana.3",
      ROOM_PRIMARY,
      ROOM_SECONDARY,
    ]);

    // Pick the older room; it opens and is remembered for this file on this device.
    fireEvent.click(within(list).getByRole("button", { name: /Older design review/ }));
    const opened = await screen.findByTestId("room-view");
    expect(opened).toHaveAttribute("data-room-id", ROOM_SECONDARY);
    first.unmount();

    // Re-opening this file's rooms side opens the remembered room directly.
    render(
      <OpenFileWorkspace
        label={FILE_NAME}
        fileLink={FILE_LINK}
        domain={TARGET}
        entryId={FILE_ENTRY_ID}
        initialSide="rooms"
      >
        {() => <div>File body</div>}
      </OpenFileWorkspace>,
    );
    const remembered = await screen.findByTestId("room-view");
    expect(remembered).toHaveAttribute("data-room-id", ROOM_SECONDARY);
  });

  it("keeps agent silence notice and states that a room's agent is never the person's own private chat agent", async () => {
    const standin = makeStandin({ withAgent: true });
    const { fallback } = makeCompanionFallback();
    resetCoreClientForTest(standin.clientFor("ana", fallback));

    render(
      <OpenFileWorkspace
        label={FILE_NAME}
        fileLink={FILE_LINK}
        domain={TARGET}
        entryId={FILE_ENTRY_ID}
        initialSide="rooms"
      >
        {() => <div>File body</div>}
      </OpenFileWorkspace>,
    );

    const room = await screen.findByTestId("room-view");
    const silence = within(room).getByTestId("room-agent-silence");
    expect(silence).toHaveTextContent(AGENT_SILENCE_NOTICE);
    expect(within(room).getByTestId("room-agent-not-private")).toHaveTextContent(
      /not your.*private/i,
    );
    expect(within(room).getByTestId("room-privacy-banner")).toHaveTextContent(NOT_E2EE_NOTICE);
  });

  it("keeps the dock as today when the file has no domain or the server is older (no rooms.*)", async () => {
    const standin = makeStandin({ olderServer: true });
    const { fallback } = makeCompanionFallback();
    resetCoreClientForTest(standin.clientFor("ana", fallback));

    // 1. No domain: no rooms switch at all.
    const noDomain = render(
      <OpenFileWorkspace
        label="Local note"
        fileLink="keeper://local/note"
        readPinnedCompanion={async () => PINNED_PRIVATE}
      >
        {() => <div>Local file</div>}
      </OpenFileWorkspace>,
    );
    await screen.findByTestId("companion-chat");
    expect(screen.queryByTestId("workspace-aside-switch")).toBeNull();
    noDomain.unmount();

    // 2. Older server (rooms.list -> NOT_FOUND unknown_operation): falls back to today's private-only dock.
    render(
      <OpenFileWorkspace
        label={FILE_NAME}
        fileLink={FILE_LINK}
        domain={TARGET}
        entryId={FILE_ENTRY_ID}
        readPinnedCompanion={async () => PINNED_PRIVATE}
      >
        {() => <div>File body</div>}
      </OpenFileWorkspace>,
    );
    await screen.findByTestId("companion-chat");
    fireEvent.click(screen.getByTestId("aside-tab-rooms"));
    await waitFor(() => {
      expect(screen.queryByTestId("workspace-aside-switch")).toBeNull();
      expect(screen.getByTestId("companion-chat")).toBeInTheDocument();
    });
  });

  it("keeps narrow-window switching working at 700 px without losing room draft", async () => {
    const prevWidth = window.innerWidth;
    Object.defineProperty(window, "innerWidth", { value: 700, configurable: true });
    try {
      const standin = makeStandin();
      const { fallback } = makeCompanionFallback();
      resetCoreClientForTest(standin.clientFor("ana", fallback));

      render(
        <OpenFileWorkspace
          label={FILE_NAME}
          fileLink={FILE_LINK}
          domain={TARGET}
          entryId={FILE_ENTRY_ID}
          initialSide="rooms"
        >
          {() => <div data-testid="open-file-body">Narrow file body</div>}
        </OpenFileWorkspace>,
      );

      const ws = screen.getByTestId("file-workspace");
      expect(ws).toHaveAttribute("data-layout", "narrow");

      // Switch to the aside pane in narrow layout.
      const narrowBar = ws.querySelector('[data-slot="file-workspace-narrow-bar"]') as HTMLElement;
      fireEvent.click(within(narrowBar).getByRole("tab", { name: /Rooms|Chat/i }));

      const room = await screen.findByTestId("room-view");
      const input = within(room).getByRole("textbox", { name: "Message" }) as HTMLTextAreaElement;
      fireEvent.change(input, { target: { value: "Narrow draft stays" } });

      // Flip back to File and back to aside: draft is kept.
      fireEvent.click(within(narrowBar).getByRole("tab", { name: "File" }));
      fireEvent.click(within(narrowBar).getByRole("tab", { name: /Rooms|Chat/i }));
      expect(
        (
          within(screen.getByTestId("room-view")).getByRole("textbox", {
            name: "Message",
          }) as HTMLTextAreaElement
        ).value,
      ).toBe("Narrow draft stays");
    } finally {
      Object.defineProperty(window, "innerWidth", { value: prevWidth, configurable: true });
    }
  });
});
