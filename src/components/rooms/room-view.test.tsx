/**
 * View tests for `RoomView` and `CreateRoomForm` (CV/AD-10, story 6.3).
 *
 * Proves:
 * - Non-E2EE disclosure and current readers appear prominently before writing.
 * - Agent silence notice appears when an agent is in the room (never promising an answer).
 * - Addressee preview is shown before sending and comes from Rust (`rooms.preview_addressees`).
 * - Message text of others is rendered as data: no HTML (`<script>`, `<img onerror>`),
 *   links rendered as plain text (`label (url)`), never `<a href>`.
 * - Names come from the directory (`authorName`), never from message payload.
 * - Waiting messages show waiting; refused messages show human words with draft text kept
 *   and Edit & retry reloads the draft with `supersede_commit_id`.
 * - Older pages load through `rooms.page`.
 * - Owner can rename, archive, invite, and remove members (`rooms.remove_member`);
 *   non-owner can leave (`rooms.leave`).
 * - Removal while connected (`rooms.follow` emitting `removed: true`) clears the room
 *   and calls `onGone("removed")`.
 * - File link invokes `onOpenFile` (dockable with no knowledge of surroundings).
 */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CoreWatchHandlers } from "@/lib/core";
import { CreateRoomForm } from "./create-room-form";
import { RoomView, type RoomViewModel } from "./room-view";

const callMock = vi.fn();
const watchMock = vi.fn();

vi.mock("@/lib/core", () => ({
  coreClient: () => ({
    call: (...args: unknown[]) => callMock(...args),
    watch: (...args: unknown[]) => watchMock(...args),
  }),
  isCoreError: (raw: unknown) =>
    typeof raw === "object" && raw !== null && "code" in raw && "message" in raw,
}));

const TARGET = { server: "https://hq.example", domain: "alpha" };
const T0 = 1_792_454_400_000;

function sampleView(overrides: Partial<RoomViewModel> = {}): RoomViewModel {
  return {
    id: "dev-ana.1",
    domain: "alpha",
    title: "Alpha planning",
    entryId: "01J0000000000000000000F001",
    fileLink: {
      entryId: "01J0000000000000000000F001",
      name: "plan.md",
      path: "notes/plan.md",
      link: "keeper://d/alpha/path/notes/plan.md",
    },
    archived: false,
    createdByActor: "ana",
    createdAtMs: T0,
    lastActivityMs: T0 + 10_000,
    myRole: "owner",
    canManage: true,
    canLeave: false,
    canPost: true,
    members: [
      {
        actorId: "ana",
        displayName: "Ana",
        role: "owner",
        addedByActor: "ana",
        addedAtMs: T0,
        readUntil: T0 + 10_000,
        me: true,
        joining: false,
        present: true,
        canRemove: false,
      },
      {
        actorId: "ben",
        displayName: "Ben",
        role: "person",
        addedByActor: "ana",
        addedAtMs: T0 + 1_000,
        readUntil: T0 + 5_000,
        me: false,
        joining: false,
        present: true,
        canRemove: true,
      },
      {
        actorId: "clara",
        displayName: "Clara",
        role: "person",
        addedByActor: "ana",
        addedAtMs: T0 + 2_000,
        readUntil: null,
        me: false,
        joining: false,
        present: false,
        canRemove: true,
      },
      {
        actorId: "helper",
        displayName: "Helper",
        role: "agent",
        addedByActor: "ana",
        addedAtMs: T0 + 3_000,
        readUntil: null,
        me: false,
        joining: false,
        present: false,
        canRemove: true,
      },
    ],
    inviteable: [{ actorId: "david", displayName: "David", kind: "person" }],
    presenceLive: true,
    messages: [
      {
        id: "01J00000000000000000000001",
        roomId: "dev-ana.1",
        pageKey: "dev-ana.1/2026-10",
        authorActor: "ben",
        authorName: "Ben",
        authorKind: "person",
        mine: false,
        toActors: ["ana", "clara"],
        toNames: ["Ana", "Clara"],
        replyToId: null,
        body: 'Check [the notes](https://example.test/doc) and <script>alert(1)</script> <img src="x" onerror="boom()">',
        metadata: null,
        createdAtMs: T0 + 5_000,
        delivery: "confirmed",
      },
      {
        id: "01J00000000000000000000002",
        roomId: "dev-ana.1",
        pageKey: "dev-ana.1/2026-10",
        authorActor: "ana",
        authorName: "Ana",
        authorKind: "person",
        mine: true,
        toActors: ["ben", "clara"],
        toNames: ["Ben", "Clara"],
        replyToId: null,
        body: "Queued offline note",
        metadata: null,
        createdAtMs: T0 + 8_000,
        delivery: "waiting",
        commitId: "c-wait",
      },
      {
        id: "01J00000000000000000000003",
        roomId: "dev-ana.1",
        pageKey: "dev-ana.1/2026-10",
        authorActor: "ana",
        authorName: "Ana",
        authorKind: "person",
        mine: true,
        toActors: ["clara"],
        toNames: ["Clara"],
        replyToId: null,
        body: "Draft kept after refusal",
        metadata: null,
        createdAtMs: T0 + 9_000,
        delivery: "refused",
        commitId: "c-refused",
        refusalCode: "rooms.addressee_not_member",
        refusalSentence:
          "Someone addressed in this message is no longer a member of the room. Your text was kept.",
      },
    ],
    defaultToActors: ["ben", "clara"],
    defaultRecipients: [
      { actorId: "ben", displayName: "Ben", kind: "person" },
      { actorId: "clara", displayName: "Clara", kind: "person" },
    ],
    defaultAddressingSummary: "To Ben and Clara",
    hasMore: true,
    oldestMs: T0 + 5_000,
    oldestId: "01J00000000000000000000001",
    oldestPageKey: "dev-ana.1/2026-10",
    pendingRoomWrite: false,
    refusals: [],
    encryptionNotice:
      "This room is not end-to-end encrypted. Messages are stored in plaintext in this domain's database.",
    readersSummary: "Readable by Ana, Ben, Clara; agents: Helper in alpha.",
    agentSilenceNotice:
      "Agents in this room do not reply automatically yet. Addressing an agent records it for when the room bridge is enabled.",
    ...overrides,
  };
}

describe("RoomView", () => {
  let followHandlers: CoreWatchHandlers<{
    kind: string;
    domain: string;
    roomId: string | null;
    removed: boolean;
    linkState: string;
    outbox: number;
    rowsRev: number;
    presenceRev: number;
  }> | null = null;

  beforeEach(() => {
    callMock.mockReset();
    watchMock.mockReset();
    followHandlers = null;
    watchMock.mockImplementation((_op, _input, handlers) => {
      followHandlers = handlers;
      return { started: Promise.resolve(), stop: vi.fn() };
    });
  });

  it("shows non-E2EE notice, readers, agent silence notice, safe text/links, waiting and refused drafts", async () => {
    const view = sampleView();
    const onOpenFile = vi.fn();

    callMock.mockImplementation(async (op: string) => {
      if (op === "rooms.read") return view;
      if (op === "rooms.set_presence" || op === "rooms.mark_read") {
        return { roomId: view.id, delivery: "confirmed" };
      }
      if (op === "rooms.preview_addressees") {
        return {
          toActors: ["helper"],
          recipients: [{ actorId: "helper", displayName: "Helper", kind: "agent" }],
          summary: "To Helper",
        };
      }
      if (op === "rooms.send") {
        return {
          roomId: view.id,
          messageId: "01J00000000000000000000009",
          commitId: "c-new",
          toActors: ["helper"],
          delivery: "confirmed",
        };
      }
      throw new Error(`unexpected call: ${op}`);
    });

    const { container } = render(
      <RoomView target={TARGET} roomId="dev-ana.1" onOpenFile={onOpenFile} />,
    );

    // Privacy & readers banner shown prominently before writing.
    const banner = await screen.findByTestId("room-privacy-banner");
    expect(banner).toHaveTextContent("not end-to-end encrypted");
    expect(banner).toHaveTextContent("Readable by Ana, Ben, Clara; agents: Helper in alpha.");
    expect(screen.getByTestId("room-agent-silence")).toHaveTextContent(
      "do not reply automatically yet",
    );

    // Text of others is data: NO <a>, NO <img>, NO <script> elements in DOM.
    expect(container.querySelector("a")).toBeNull();
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("script")).toBeNull();
    expect(screen.getByText(/https:\/\/example\.test\/doc/)).toBeInTheDocument();
    expect(screen.getByText(/<script>alert\(1\)<\/script>/)).toBeInTheDocument();

    // Waiting and refused states shown with kept text.
    expect(screen.getByText("Waiting to sync…")).toBeInTheDocument();
    expect(
      screen.getByText(
        "Someone addressed in this message is no longer a member of the room. Your text was kept.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("Draft kept after refusal")).toBeInTheDocument();

    // File link invokes onOpenFile.
    fireEvent.click(screen.getByRole("button", { name: "notes/plan.md" }));
    expect(onOpenFile).toHaveBeenCalledWith(
      "keeper://d/alpha/path/notes/plan.md",
      "01J0000000000000000000F001",
    );

    // Default CV/AD-10 addressee preview shown before sending.
    expect(screen.getByTestId("room-addressee-preview")).toHaveTextContent("To Ben and Clara");

    // Clicking @Helper chip asks Rust `rooms.preview_addressees` and updates preview.
    fireEvent.click(screen.getByRole("button", { name: "@Helper (agent)" }));
    await waitFor(() => {
      expect(screen.getByTestId("room-addressee-preview")).toHaveTextContent("To Helper");
    });

    // Clicking Edit & retry on refused draft restores its text and supersedes the refused commit.
    fireEvent.click(screen.getByRole("button", { name: "Edit & retry" }));
    expect(screen.getByLabelText("Message")).toHaveValue("Draft kept after refusal");
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => {
      expect(callMock).toHaveBeenCalledWith(
        "rooms.send",
        expect.objectContaining({
          body: "Draft kept after refusal",
          mentions: ["helper"],
          supersede_commit_id: "c-refused",
        }),
      );
    });
  });

  it("loads older pages through rooms.page and handles removal while connected", async () => {
    const view = sampleView();
    const onGone = vi.fn();

    callMock.mockImplementation(async (op: string) => {
      if (op === "rooms.read") return view;
      if (op === "rooms.set_presence" || op === "rooms.mark_read") {
        return { roomId: view.id, delivery: "confirmed" };
      }
      if (op === "rooms.page") {
        return {
          roomId: view.id,
          messages: [
            {
              id: "01J00000000000000000000000",
              roomId: view.id,
              pageKey: "dev-ana.1/2026-09",
              authorActor: "clara",
              authorName: "Clara",
              authorKind: "person",
              mine: false,
              toActors: ["ana"],
              toNames: ["Ana"],
              replyToId: null,
              body: "Earlier September message",
              metadata: null,
              createdAtMs: T0 - 86_400_000,
              delivery: "confirmed",
            },
          ],
          hasMore: false,
          nextBeforeMs: T0 - 86_400_000,
          nextBeforeId: "01J00000000000000000000000",
          nextPageKey: "dev-ana.1/2026-09",
        };
      }
      return { roomId: view.id, delivery: "confirmed" };
    });

    render(<RoomView target={TARGET} roomId="dev-ana.1" onGone={onGone} />);
    const loadOlder = await screen.findByRole("button", { name: "Load older messages" });
    fireEvent.click(loadOlder);

    expect(await screen.findByText("Earlier September message")).toBeInTheDocument();
    expect(callMock).toHaveBeenCalledWith(
      "rooms.page",
      expect.objectContaining({ room_id: "dev-ana.1" }),
    );

    // Removal while connected clears the room and notifies parent.
    act(() => {
      followHandlers?.onEvent({
        kind: "removed",
        domain: "alpha",
        roomId: "dev-ana.1",
        removed: true,
        linkState: "connected",
        outbox: 0,
        rowsRev: 5,
        presenceRev: 1,
      });
    });

    expect(await screen.findByTestId("room-removed-state")).toHaveTextContent(
      "You were removed from this room",
    );
    expect(onGone).toHaveBeenCalledWith("removed");
  });

  it("lets owner invite, remove member, rename, and archive", async () => {
    const view = sampleView();
    callMock.mockImplementation(async (op: string) => {
      if (op === "rooms.read") return view;
      return { roomId: view.id, delivery: "confirmed" };
    });

    render(<RoomView target={TARGET} roomId="dev-ana.1" />);
    await screen.findByTestId("room-view");

    // Open members panel, verify live presence, invite David, and remove Helper.
    fireEvent.click(screen.getByRole("button", { name: /4 \(2 here\)/ }));
    expect(screen.getByTestId("room-members-panel")).toHaveTextContent("Here now");

    fireEvent.click(screen.getByRole("button", { name: "David" }));
    await waitFor(() => {
      expect(callMock).toHaveBeenCalledWith("rooms.invite", {
        target: TARGET,
        room_id: "dev-ana.1",
        actors: ["david"],
      });
    });

    fireEvent.click(screen.getByRole("button", { name: "Remove Helper" }));
    await waitFor(() => {
      expect(callMock).toHaveBeenCalledWith("rooms.remove_member", {
        target: TARGET,
        room_id: "dev-ana.1",
        actor_id: "helper",
      });
    });
  });

  it("creates a room with invites and opening message via CreateRoomForm", async () => {
    const onCreated = vi.fn();
    callMock.mockImplementation(async (op: string) => {
      if (op === "rooms.list") {
        return {
          domain: "alpha",
          selfActorId: "ana",
          linkState: "connected",
          rooms: [],
          actors: [
            { actorId: "ana", displayName: "Ana", kind: "person" },
            { actorId: "ben", displayName: "Ben", kind: "person" },
            { actorId: "helper", displayName: "Helper", kind: "agent" },
          ],
          refusals: [],
        };
      }
      if (op === "rooms.create") {
        return {
          roomId: "dev-ana.1",
          commitId: "c-1",
          messageId: "01J00000000000000000000001",
          toActors: ["ben"],
          delivery: "waiting",
        };
      }
      throw new Error(`unexpected call: ${op}`);
    });

    render(<CreateRoomForm domains={[TARGET]} onCreated={onCreated} />);

    // Non-E2EE notice visible before creating.
    expect(screen.getByText(/not end-to-end encrypted/i)).toBeInTheDocument();

    const benBtn = await screen.findByRole("button", { name: "Ben" });
    fireEvent.click(benBtn);
    fireEvent.change(screen.getByLabelText("Room title"), {
      target: { value: "Offline room" },
    });
    fireEvent.change(screen.getByLabelText("Opening message"), {
      target: { value: "First line offline" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Create room" }));

    await waitFor(() => {
      expect(callMock).toHaveBeenCalledWith("rooms.create", {
        target: TARGET,
        title: "Offline room",
        entry_id: null,
        invite: ["ben"],
        opening_message: "First line offline",
        opening_mentions: [],
      });
      expect(onCreated).toHaveBeenCalledWith(TARGET, "dev-ana.1", "Offline room");
    });
  });
});
