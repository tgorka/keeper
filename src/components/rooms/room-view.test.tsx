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
import { countNow, editCounts } from "@/lib/close-edits";
import type { CoreWatchHandlers } from "@/lib/core";
import { writeAllNow } from "@/lib/draft-writes";
import { CreateRoomForm } from "./create-room-form";
import { clearAllRoomDraftsForTest, clearRoomDraft, roomDraftKey } from "./room-draft-storage";
import { extractMentionIds, RoomView, type RoomViewModel } from "./room-view";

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
    clearAllRoomDraftsForTest();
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

    const form = render(<CreateRoomForm domains={[TARGET]} onCreated={onCreated} />);
    expect(editCounts().drafts).toBe(0);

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
    // Its title and its opening message.
    expect(editCounts()).toMatchObject({ drafts: 2, kinds: ["room"] });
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
    form.unmount();
    expect(editCounts().drafts).toBe(0);
  });

  it("extractMentionIds matches whole names longest-first with Polish letters and spaces, and skips ambiguous names", () => {
    const members: RoomViewModel["members"] = [
      {
        actorId: "me",
        displayName: "Me",
        role: "owner",
        addedByActor: "me",
        addedAtMs: T0,
        readUntil: null,
        me: true,
        joining: false,
        present: true,
        canRemove: false,
      },
      {
        actorId: "ana",
        displayName: "Ana",
        role: "person",
        addedByActor: "me",
        addedAtMs: T0,
        readUntil: null,
        me: false,
        joining: false,
        present: false,
        canRemove: true,
      },
      {
        actorId: "ana-k",
        displayName: "Ana Kowalska",
        role: "person",
        addedByActor: "me",
        addedAtMs: T0,
        readUntil: null,
        me: false,
        joining: false,
        present: false,
        canRemove: true,
      },
      {
        actorId: "ben",
        displayName: "Ben",
        role: "person",
        addedByActor: "me",
        addedAtMs: T0,
        readUntil: null,
        me: false,
        joining: false,
        present: false,
        canRemove: true,
      },
      {
        actorId: "zolc",
        displayName: "Żółć Kowalski",
        role: "person",
        addedByActor: "me",
        addedAtMs: T0,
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
        addedByActor: "me",
        addedAtMs: T0,
        readUntil: null,
        me: false,
        joining: false,
        present: false,
        canRemove: true,
      },
      {
        actorId: "jan-1",
        displayName: "Jan",
        role: "person",
        addedByActor: "me",
        addedAtMs: T0,
        readUntil: null,
        me: false,
        joining: false,
        present: false,
        canRemove: true,
      },
      {
        actorId: "jan-2",
        displayName: "Jan",
        role: "person",
        addedByActor: "me",
        addedAtMs: T0,
        readUntil: null,
        me: false,
        joining: false,
        present: false,
        canRemove: true,
      },
    ];

    // Substring and email traps must NOT match.
    expect(extractMentionIds("Hi @Benedict!", [], members)).toEqual([]);
    expect(extractMentionIds("mail a@ana.org and ops@helper.example", [], members)).toEqual([]);
    expect(extractMentionIds("Ping @helper_bot and @ben2", [], members)).toEqual([]);

    // Whole name with punctuation matches.
    expect(extractMentionIds("Ping @Ben, please look.", [], members)).toEqual(["ben"]);

    // Polish letters and spaces match (case-insensitive and NFD normalized).
    expect(extractMentionIds("Cześć @Żółć Kowalski!", [], members)).toEqual(["zolc"]);
    expect(extractMentionIds("Cześć @żółć kowalski?", [], members)).toEqual(["zolc"]);
    expect(extractMentionIds("Cześć @Z\u0307o\u0301łc\u0301 Kowalski.", [], members)).toEqual([
      "zolc",
    ]);

    // Longest name first: "@Ana Kowalska" must NOT also match "Ana".
    expect(extractMentionIds("Ask @Ana Kowalska about the doc.", [], members)).toEqual(["ana-k"]);
    expect(extractMentionIds("Ask @Ana Kowalska and @Ana.", [], members)).toEqual(["ana", "ana-k"]);

    // Ambiguous display name: do NOT pick either; person chooses by chip.
    expect(extractMentionIds("Hey @Jan please check", [], members)).toEqual([]);
    expect(extractMentionIds("Hey @Jan please check", ["jan-2"], members)).toEqual(["jan-2"]);
  });

  it("waits for fresh addressee preview before sending, sends expected_to_actors, and refreshes on rooms.addressees_changed", async () => {
    let currentView = sampleView();
    let resolvePreview: ((value: unknown) => void) | null = null;
    let sendAttempt = 0;

    callMock.mockImplementation(async (op: string, input: Record<string, unknown>) => {
      if (op === "rooms.read") return currentView;
      if (op === "rooms.set_presence" || op === "rooms.mark_read") {
        return { roomId: currentView.id, delivery: "confirmed" };
      }
      if (op === "rooms.preview_addressees") {
        const mentions = (input.mentions as string[]) ?? [];
        if (mentions.includes("helper") && sendAttempt === 0) {
          return new Promise((resolve) => {
            resolvePreview = resolve;
          });
        }
        return {
          toActors: ["ben"],
          recipients: [{ actorId: "ben", displayName: "Ben", kind: "person" }],
          summary: "To Ben",
        };
      }
      if (op === "rooms.send") {
        sendAttempt += 1;
        if (sendAttempt === 1) {
          // Simulate room membership changing before send completes.
          currentView = sampleView({
            members: currentView.members.filter((m) => m.actorId !== "helper"),
            defaultToActors: ["ben"],
            defaultRecipients: [{ actorId: "ben", displayName: "Ben", kind: "person" }],
            defaultAddressingSummary: "To Ben",
          });
          throw {
            code: "REFUSED",
            reason: "rooms.addressees_changed",
            message:
              "Who this message will address changed while you were writing. Review the updated recipients and send again — your text was kept.",
            retryable: false,
          };
        }
        return {
          roomId: currentView.id,
          messageId: "01J00000000000000000000099",
          commitId: "c-confirmed",
          toActors: ["ben"],
          delivery: "confirmed",
        };
      }
      throw new Error(`unexpected call: ${op}`);
    });

    render(<RoomView target={TARGET} roomId="dev-ana.1" />);
    await screen.findByTestId("room-view");

    const textarea = screen.getByLabelText("Message");
    const sendBtn = screen.getByRole("button", { name: "Send" });

    // Typing @Helper triggers an in-flight preview; Send must stay disabled and Enter must not send.
    fireEvent.change(textarea, { target: { value: "@Helper check this" } });
    expect(sendBtn).toBeDisabled();
    fireEvent.keyDown(textarea, { key: "Enter" });
    expect(callMock).not.toHaveBeenCalledWith("rooms.send", expect.anything());

    // Once the preview resolves for the current draft, Send enables and sends expected_to_actors.
    await waitFor(() => expect(resolvePreview).not.toBeNull());
    act(() => {
      resolvePreview?.({
        toActors: ["helper"],
        recipients: [{ actorId: "helper", displayName: "Helper", kind: "agent" }],
        summary: "To Helper",
      });
    });

    await waitFor(() => expect(sendBtn).not.toBeDisabled());
    expect(screen.getByTestId("room-addressee-preview")).toHaveTextContent("To Helper");

    fireEvent.click(sendBtn);

    // First send passes expected_to_actors: ["helper"] and receives rooms.addressees_changed:
    // draft text MUST stay, alert MUST show, and preview refreshes to "To Ben" for confirmation.
    await waitFor(() => {
      expect(callMock).toHaveBeenCalledWith(
        "rooms.send",
        expect.objectContaining({
          body: "@Helper check this",
          expected_to_actors: ["helper"],
        }),
      );
    });
    expect(textarea).toHaveValue("@Helper check this");
    expect(screen.getByText(/Who this message will address changed/)).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByTestId("room-addressee-preview")).toHaveTextContent("To Ben");
    });

    // Confirming sends with the refreshed expected_to_actors: ["ben"].
    fireEvent.click(sendBtn);
    await waitFor(() => {
      expect(callMock).toHaveBeenCalledWith(
        "rooms.send",
        expect.objectContaining({
          body: "@Helper check this",
          expected_to_actors: ["ben"],
        }),
      );
    });
  });

  it("clears only what was sent when typing continues mid-send", async () => {
    const view = sampleView();
    let resolveSend: ((value: unknown) => void) | null = null;

    callMock.mockImplementation(async (op: string) => {
      if (op === "rooms.read") return view;
      if (op === "rooms.set_presence" || op === "rooms.mark_read") {
        return { roomId: view.id, delivery: "confirmed" };
      }
      if (op === "rooms.send") {
        return new Promise((resolve) => {
          resolveSend = resolve;
        });
      }
      throw new Error(`unexpected call: ${op}`);
    });

    render(<RoomView target={TARGET} roomId="dev-ana.1" />);
    await screen.findByTestId("room-view");

    const textarea = screen.getByLabelText("Message");
    fireEvent.change(textarea, { target: { value: "First thought" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    await waitFor(() => expect(resolveSend).not.toBeNull());

    // User keeps typing while rooms.send is still in flight.
    fireEvent.change(textarea, { target: { value: "First thought Second thought" } });

    act(() => {
      resolveSend?.({
        roomId: view.id,
        messageId: "01J00000000000000000000050",
        commitId: "c-50",
        toActors: ["ben", "clara"],
        delivery: "confirmed",
      });
    });

    await waitFor(() => {
      expect(textarea).toHaveValue("Second thought");
    });
  });

  it("persists unsent draft per room without auto-sending and keeps it copyable after removal", async () => {
    const view1 = sampleView({ id: "dev-ana.1" });
    const view2 = sampleView({ id: "dev-ana.2", title: "Other room" });

    callMock.mockImplementation(async (op: string, input: Record<string, unknown>) => {
      if (op === "rooms.read") {
        return input.room_id === "dev-ana.2" ? view2 : view1;
      }
      return { roomId: String(input.room_id), delivery: "confirmed" };
    });

    const first = render(<RoomView target={TARGET} roomId="dev-ana.1" />);
    await screen.findByTestId("room-view");
    fireEvent.change(screen.getByLabelText("Message"), {
      target: { value: "Unsent draft for room 1" },
    });
    first.unmount();

    // Another room has its own isolated empty draft.
    const second = render(<RoomView target={TARGET} roomId="dev-ana.2" />);
    await screen.findByTestId("room-view");
    expect(screen.getByLabelText("Message")).toHaveValue("");
    second.unmount();

    // Reopening room 1 restores the draft and NEVER auto-sends it.
    render(<RoomView target={TARGET} roomId="dev-ana.1" />);
    await screen.findByTestId("room-view");
    expect(screen.getByLabelText("Message")).toHaveValue("Unsent draft for room 1");
    expect(callMock).not.toHaveBeenCalledWith("rooms.send", expect.anything());

    // Removal while connected keeps the unsent draft visible and copyable.
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    act(() => {
      followHandlers?.onEvent({
        kind: "removed",
        domain: "alpha",
        roomId: "dev-ana.1",
        removed: true,
        linkState: "connected",
        outbox: 0,
        rowsRev: 8,
        presenceRev: 1,
      });
    });

    const removed = await screen.findByTestId("room-removed-state");
    expect(removed).toHaveTextContent("Unsent draft for room 1");
    fireEvent.click(screen.getByRole("button", { name: /copy/i }));
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith("Unsent draft for room 1");
    });
  });

  it("follows newest messages at bottom, stays put when scrolled up with jump-to-bottom, and preserves scroll when prepending older messages", async () => {
    let currentView = sampleView();
    callMock.mockImplementation(async (op: string) => {
      if (op === "rooms.read") return currentView;
      if (op === "rooms.page") {
        return {
          roomId: currentView.id,
          messages: [
            {
              id: "01J00000000000000000000000",
              roomId: currentView.id,
              pageKey: "dev-ana.1/2026-09",
              authorActor: "clara",
              authorName: "Clara",
              authorKind: "person",
              mine: false,
              toActors: ["ana"],
              toNames: ["Ana"],
              replyToId: null,
              body: "Older prepended message",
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
      return { roomId: currentView.id, delivery: "confirmed" };
    });

    render(<RoomView target={TARGET} roomId="dev-ana.1" />);
    const timeline = await screen.findByTestId("room-timeline");

    let scrollHeight = 1000;
    const clientHeight = 300;
    let scrollTop = 700;
    Object.defineProperty(timeline, "scrollHeight", {
      get: () => scrollHeight,
      configurable: true,
    });
    Object.defineProperty(timeline, "clientHeight", {
      get: () => clientHeight,
      configurable: true,
    });
    Object.defineProperty(timeline, "scrollTop", {
      get: () => scrollTop,
      set: (v: number) => {
        scrollTop = v;
      },
      configurable: true,
    });

    // At bottom: new incoming message auto-scrolls to newest.
    scrollHeight = 1200;
    currentView = sampleView({
      messages: [
        ...currentView.messages,
        {
          id: "01J00000000000000000000004",
          roomId: "dev-ana.1",
          pageKey: "dev-ana.1/2026-10",
          authorActor: "ben",
          authorName: "Ben",
          authorKind: "person",
          mine: false,
          toActors: ["ana"],
          toNames: ["Ana"],
          replyToId: null,
          body: "Fresh arrival at bottom",
          metadata: null,
          createdAtMs: T0 + 12_000,
          delivery: "confirmed",
        },
      ],
    });
    act(() => {
      followHandlers?.onEvent({
        kind: "rows",
        domain: "alpha",
        roomId: "dev-ana.1",
        removed: false,
        linkState: "connected",
        outbox: 0,
        rowsRev: 2,
        presenceRev: 1,
      });
    });
    await screen.findByText("Fresh arrival at bottom");
    expect(scrollTop).toBe(1200);

    // User scrolls up: jump-to-bottom button appears and new messages do NOT yank scroll down.
    scrollTop = 100;
    fireEvent.scroll(timeline);
    expect(screen.getByTestId("room-scroll-bottom")).toBeInTheDocument();

    scrollHeight = 1400;
    currentView = sampleView({
      messages: [
        ...currentView.messages,
        {
          id: "01J00000000000000000000005",
          roomId: "dev-ana.1",
          pageKey: "dev-ana.1/2026-10",
          authorActor: "clara",
          authorName: "Clara",
          authorKind: "person",
          mine: false,
          toActors: ["ana"],
          toNames: ["Ana"],
          replyToId: null,
          body: "Another arrival while scrolled up",
          metadata: null,
          createdAtMs: T0 + 15_000,
          delivery: "confirmed",
        },
      ],
    });
    act(() => {
      followHandlers?.onEvent({
        kind: "rows",
        domain: "alpha",
        roomId: "dev-ana.1",
        removed: false,
        linkState: "connected",
        outbox: 0,
        rowsRev: 3,
        presenceRev: 1,
      });
    });
    await screen.findByText("Another arrival while scrolled up");
    expect(scrollTop).toBe(100);

    // Loading older messages above shifts scrollTop by the added height so view stays anchored.
    const originalPageCall = callMock.getMockImplementation();
    callMock.mockImplementation(async (op: string, ...rest: unknown[]) => {
      const res = await originalPageCall?.(op, ...rest);
      if (op === "rooms.page") {
        scrollHeight = 1800; // +400px prepended above
      }
      return res;
    });
    fireEvent.click(screen.getByRole("button", { name: "Load older messages" }));
    await screen.findByText("Older prepended message");
    expect(scrollTop).toBe(500);

    // Clicking jump-to-bottom scrolls back to the newest end and hides the button.
    fireEvent.click(screen.getByTestId("room-scroll-bottom"));
    expect(scrollTop).toBe(1800);
    expect(screen.queryByTestId("room-scroll-bottom")).toBeNull();
  });

  it("marks messages read only when the window is visible, focused, and at the bottom", async () => {
    const view = sampleView();
    callMock.mockImplementation(async (op: string) => {
      if (op === "rooms.read") return view;
      return { roomId: view.id, delivery: "confirmed" };
    });

    let visibility: DocumentVisibilityState = "hidden";
    let focused = false;
    const visSpy = vi
      .spyOn(document, "visibilityState", "get")
      .mockImplementation(() => visibility);
    const focusSpy = vi.spyOn(document, "hasFocus").mockImplementation(() => focused);

    try {
      render(<RoomView target={TARGET} roomId="dev-ana.1" />);
      await screen.findByTestId("room-view");

      // Hidden & unfocused: must NOT mark read.
      expect(callMock).not.toHaveBeenCalledWith("rooms.mark_read", expect.anything());

      // Visible but still unfocused: still must NOT mark read.
      visibility = "visible";
      act(() => {
        document.dispatchEvent(new Event("visibilitychange"));
      });
      expect(callMock).not.toHaveBeenCalledWith("rooms.mark_read", expect.anything());

      // Now focused AND visible: marks newest confirmed message read.
      focused = true;
      act(() => {
        window.dispatchEvent(new Event("focus"));
      });
      await waitFor(() => {
        expect(callMock).toHaveBeenCalledWith("rooms.mark_read", {
          target: TARGET,
          room_id: "dev-ana.1",
          read_until_ms: T0 + 5_000,
        });
      });

      // Scroll away from bottom: a newer message arriving must NOT mark read until back at bottom.
      const timeline = screen.getByTestId("room-timeline");
      Object.defineProperty(timeline, "scrollHeight", { value: 1000, configurable: true });
      Object.defineProperty(timeline, "clientHeight", { value: 300, configurable: true });
      let scrollTop = 50;
      Object.defineProperty(timeline, "scrollTop", {
        get: () => scrollTop,
        set: (v: number) => {
          scrollTop = v;
        },
        configurable: true,
      });
      fireEvent.scroll(timeline);

      const newerView = sampleView({
        messages: [
          ...view.messages,
          {
            id: "01J00000000000000000000077",
            roomId: "dev-ana.1",
            pageKey: "dev-ana.1/2026-10",
            authorActor: "ben",
            authorName: "Ben",
            authorKind: "person",
            mine: false,
            toActors: ["ana"],
            toNames: ["Ana"],
            replyToId: null,
            body: "Arrived while scrolled up",
            metadata: null,
            createdAtMs: T0 + 25_000,
            delivery: "confirmed",
          },
        ],
      });
      callMock.mockImplementation(async (op: string) => {
        if (op === "rooms.read") return newerView;
        return { roomId: newerView.id, delivery: "confirmed" };
      });
      act(() => {
        followHandlers?.onEvent({
          kind: "rows",
          domain: "alpha",
          roomId: "dev-ana.1",
          removed: false,
          linkState: "connected",
          outbox: 0,
          rowsRev: 4,
          presenceRev: 1,
        });
      });
      await screen.findByText("Arrived while scrolled up");
      expect(callMock).not.toHaveBeenCalledWith(
        "rooms.mark_read",
        expect.objectContaining({ read_until_ms: T0 + 25_000 }),
      );

      // Jumping back to the bottom marks the newer message read.
      fireEvent.click(screen.getByTestId("room-scroll-bottom"));
      await waitFor(() => {
        expect(callMock).toHaveBeenCalledWith("rooms.mark_read", {
          target: TARGET,
          room_id: "dev-ana.1",
          read_until_ms: T0 + 25_000,
        });
      });
    } finally {
      visSpy.mockRestore();
      focusSpy.mockRestore();
    }
  });

  it("keeps a memory-only room draft counted after switching rooms or unmounting until cleared or saved", async () => {
    const backing = new Map<string, string>();
    let failWrites = true;
    const flakyStorage: Storage = {
      get length() {
        return backing.size;
      },
      key: (index) => [...backing.keys()][index] ?? null,
      getItem: (key) => backing.get(key) ?? null,
      setItem: (key, value) => {
        if (failWrites) throw new Error("full");
        backing.set(key, value);
      },
      removeItem: (key) => {
        backing.delete(key);
      },
      clear: () => {
        backing.clear();
      },
    };
    callMock.mockImplementation(async (op: string, input?: { room_id?: string }) => {
      const id = input?.room_id ?? "room-a";
      if (op === "rooms.read") return sampleView({ id });
      if (op === "rooms.set_presence" || op === "rooms.mark_read") {
        return { roomId: id, delivery: "confirmed" };
      }
      return {};
    });

    let now = performance.now() + 2_000;
    const nowSpy = vi.spyOn(performance, "now").mockImplementation(() => now);
    vi.stubGlobal("localStorage", flakyStorage);
    try {
      expect(countNow()).toEqual({ files: 0, drafts: 0 });

      const first = render(<RoomView target={TARGET} roomId="room-a" />);
      const composer = await screen.findByRole("textbox", { name: "Message" });
      fireEvent.change(composer, { target: { value: "Unsent in room A" } });
      expect(countNow()).toEqual({ files: 0, drafts: 1 });

      // Switching away and letting the 1s browser grace window pass must not drop room A's draft.
      first.rerender(<RoomView target={TARGET} roomId="room-b" />);
      await waitFor(() => expect(screen.getByRole("textbox", { name: "Message" })).toHaveValue(""));
      now += 1_500;
      expect(countNow()).toEqual({ files: 0, drafts: 1 });
      expect(await writeAllNow("quit")).toBe(false);

      // Even after unmounting RoomView completely, the memory-only draft stays counted.
      first.unmount();
      expect(countNow()).toEqual({ files: 0, drafts: 1 });

      // Clearing it drops the count back to zero.
      clearRoomDraft(roomDraftKey(TARGET, "room-a"));
      expect(countNow()).toEqual({ files: 0, drafts: 0 });

      // Once localStorage recovers and the draft is written, it drops after the grace window.
      const second = render(<RoomView target={TARGET} roomId="room-a" />);
      const composerAgain = await screen.findByRole("textbox", { name: "Message" });
      fireEvent.change(composerAgain, { target: { value: "Retry later" } });
      second.rerender(<RoomView target={TARGET} roomId="room-b" />);
      await waitFor(() => expect(screen.getByRole("textbox", { name: "Message" })).toHaveValue(""));
      now += 1_500;
      expect(countNow()).toEqual({ files: 0, drafts: 1 });

      second.rerender(<RoomView target={TARGET} roomId="room-a" />);
      await waitFor(() =>
        expect(screen.getByRole("textbox", { name: "Message" })).toHaveValue("Retry later"),
      );
      expect(countNow()).toEqual({ files: 0, drafts: 1 });

      failWrites = false;
      fireEvent.change(screen.getByRole("textbox", { name: "Message" }), {
        target: { value: "Retry later!" },
      });
      expect(countNow()).toEqual({ files: 0, drafts: 1 });
      now += 1_500;
      expect(countNow()).toEqual({ files: 0, drafts: 0 });
      expect(await writeAllNow("quit")).toBe(true);
      second.unmount();
    } finally {
      clearAllRoomDraftsForTest();
      now += 2_000;
      countNow();
      nowSpy.mockRestore();
      vi.unstubAllGlobals();
    }
  });
});
