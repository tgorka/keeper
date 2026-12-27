/** Which views stand in a room, and the size a person chose for each, as this device keeps it. */
import { afterEach, describe, expect, it } from "vitest";
import { RIVER_VIEW } from "@/lib/stores/primary-view";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import {
  chooseRoomSize,
  isRoomView,
  ROOM_SIZE_COOKIE,
  ROOMS,
  readRoomSizesForTest,
  roomSizeStore,
} from "./rooms";

afterEach(() => {
  // biome-ignore lint/suspicious/noDocumentCookie: clearing cookie state is this test's subject
  document.cookie = `${ROOM_SIZE_COOKIE}=; path=/; max-age=0`;
  readRoomSizesForTest();
});

describe("the views that stand in a room", () => {
  it("knows its own by their ids, and nothing an object has by itself", () => {
    for (const id of [
      "inbox",
      "archive",
      "agents",
      "files",
      "notes",
      "graph",
      "sync",
      "settings",
    ]) {
      expect(isRoomView(id)).toBe(true);
    }
    expect(ROOMS.settings).toEqual({ width: 640, prefer: 721, height: 320 });
    for (const id of ["journey", "companion", "keeperbook", "toString", "constructor"]) {
      expect(isRoomView(id)).toBe(false);
    }
  });
});

it("names views the shell has", () => {
  const views = shellRegistryStore.getState().registry?.views ?? [];
  expect(views.some(({ id }) => id === RIVER_VIEW)).toBe(true);
  for (const id of Object.keys(ROOMS)) {
    const view = views.find((candidate) => candidate.id === id);
    expect(view).toBeDefined();
    expect([id, null]).toContain(view?.component);
  }
});

describe("the size a person chose", () => {
  it("is the stone at first, and is kept by the view's id alone", () => {
    expect(roomSizeStore.getState().full.sync).toBe(false);
    chooseRoomSize("sync", true);
    expect(decodeURIComponent(document.cookie)).toContain("sync:1");
    roomSizeStore.setState({ full: { ...roomSizeStore.getState().full, sync: false } });
    readRoomSizesForTest();
    expect(roomSizeStore.getState().full.sync).toBe(true);
  });

  it("passes over what it cannot read", () => {
    // biome-ignore lint/suspicious/noDocumentCookie: a jar of other people's bytes is this test's subject
    document.cookie = `${ROOM_SIZE_COOKIE}=gone:1|sync:maybe; path=/`;
    readRoomSizesForTest();
    expect(roomSizeStore.getState().full.sync).toBe(false);
  });
});
