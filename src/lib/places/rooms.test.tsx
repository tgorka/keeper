import { act, render, waitFor } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { publishedStore, showPlaces } from "./published";
import { encodeRoomOpen, RoomsPlace, roomsPlaceVm } from "./rooms";

const TARGET = { server: "https://hq.example", domain: "alpha" };

describe("roomsPlaceVm", () => {
  it("publishes rooms with unread count, presence, file link, and new-room entry", () => {
    const vm = roomsPlaceVm(
      [
        {
          target: TARGET,
          rooms: [
            {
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
              createdAtMs: 1_792_454_400_000,
              lastActivityMs: 1_792_454_410_000,
              myRole: "owner",
              readUntil: null,
              unread: true,
              memberCount: 4,
              agentCount: 1,
              presentCount: 2,
              waiting: false,
            },
          ],
        },
      ],
      false,
    );

    expect(vm).not.toBeNull();
    expect(vm?.reading.text).toBe("1 unread");
    expect(vm?.face.lead).toContain("not end-to-end encrypted");
    expect(vm?.face.rows).toHaveLength(2);
    expect(vm?.face.rows[0]?.title).toBe("New room");
    expect(vm?.face.rows[1]?.title).toBe("Alpha planning");
    expect(vm?.face.rows[1]?.detail).toContain("4 members");
    expect(vm?.face.rows[1]?.detail).toContain("2 here now");
    expect(vm?.face.rows[1]?.detail).toContain("File: plan.md");
    expect(vm?.face.rows[1]?.target).toEqual({
      to: "open",
      what: {
        module: "rooms",
        id: encodeRoomOpen({
          kind: "room",
          server: TARGET.server,
          domain: TARGET.domain,
          roomId: "dev-ana.1",
        }),
        title: "Alpha planning",
      },
    });
  });

  it("does not expose an entry id when the member cannot read the linked file", () => {
    const vm = roomsPlaceVm(
      [
        {
          target: TARGET,
          rooms: [
            {
              id: "dev-ana.2",
              domain: "alpha",
              title: "Shared review",
              entryId: "01J0000000000000000000F001",
              fileLink: {
                entryId: "01J0000000000000000000F001",
                name: null,
                path: null,
                link: null,
              },
              archived: false,
              createdByActor: "ana",
              createdAtMs: 1_792_454_400_000,
              lastActivityMs: 1_792_454_410_000,
              myRole: "person",
              readUntil: null,
              unread: false,
              memberCount: 2,
              agentCount: 0,
              presentCount: 1,
              waiting: false,
            },
          ],
        },
      ],
      false,
    );
    expect(vm?.face.rows[1]?.detail).toContain("Linked file (no access)");
    expect(vm?.face.rows[1]?.detail).not.toContain("01J0000000000000000000F001");
  });

  it("returns null when no domains exist and not loading", () => {
    expect(roomsPlaceVm([], false)).toBeNull();
  });
});

describe("RoomsPlace", () => {
  afterEach(() => {
    resetCoreClientForTest();
    showPlaces([]);
    window.dispatchEvent(new Event("focus"));
  });

  it("finishes initial discovery under StrictMode when unseen and does not refetch on blur after load", async () => {
    const calls: string[] = [];
    const watchStops = vi.fn();
    resetCoreClientForTest({
      call: vi.fn(async (op: string) => {
        calls.push(op);
        if (op === "app.domains") return { domains: [TARGET] };
        if (op === "rooms.list") return { rooms: [] };
        throw new Error(`unexpected op ${op}`);
      }),
      watch: vi.fn(() => ({ stop: watchStops })),
    } as never);

    showPlaces([]);
    const view = render(
      <StrictMode>
        <RoomsPlace />
      </StrictMode>,
    );

    await waitFor(() => {
      const published = publishedStore.getState().places.find((p) => p.id === "rooms");
      expect(published?.reading.text).toBe("No rooms");
    });

    // Making Rooms visible starts watches; blurring tears down watches without re-fetching.
    const callsBeforeSeen = calls.length;
    act(() => {
      showPlaces(["rooms"]);
    });
    await waitFor(() => {
      expect(calls.length).toBeGreaterThan(callsBeforeSeen);
    });
    const callsBeforeBlur = calls.length;
    act(() => {
      window.dispatchEvent(new Event("blur"));
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(calls.length).toBe(callsBeforeBlur);
    expect(watchStops).toHaveBeenCalled();

    view.unmount();
  });
});
