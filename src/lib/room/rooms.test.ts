/** Which views stand in a room, and the size a person chose for each, as this device keeps it. */
import { afterEach, describe, expect, it } from "vitest";
import {
  chooseRoomSize,
  isRoomView,
  ROOM_SIZE_COOKIE,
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
    expect(isRoomView("sync")).toBe(true);
    for (const id of ["inbox", "journey", "companion", "toString", "constructor"]) {
      expect(isRoomView(id)).toBe(false);
    }
  });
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
