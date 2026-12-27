/**
 * Pure window place value for D-118 lock (`place-of-window.ts`): id-only serialization, stripping
 * of titles/drafts/secrets, strictly in-memory store (zero storage or console access), and restore
 * fallback when a room or map node no longer exists.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  clearWindowPlace,
  EMPTY_WINDOW_PLACE,
  planWindowPlaceRestore,
  readWindowPlace,
  registerWindowTopsReader,
  sanitizeRoomPlace,
  sanitizeWindowPlace,
  setWindowMapPlace,
  setWindowRoom,
  setWindowRoomPlace,
  type WindowPlace,
  windowPlaceStore,
} from "./place-of-window";

afterEach(() => {
  clearWindowPlace();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("sanitizeRoomPlace & sanitizeWindowPlace", () => {
  it("round-trips a valid id-only WindowPlace through JSON serialization", () => {
    const place: WindowPlace = {
      version: 1,
      focus: "node-42",
      stand: { at: "place", id: "messages", onlyFresh: true },
      openFile: { domain: "harbor", node: "leaf-7" },
      tops: { entries: 180, matches: 42 },
      bankOffset: 3,
      room: {
        view: "files",
        place: {
          profileId: "p-1",
          folderId: "f-9",
          panelIds: ["a", "b"],
          scrollTop: 240,
          compact: true,
          selectedId: null,
        },
      },
    };
    const roundTripped = sanitizeWindowPlace(JSON.parse(JSON.stringify(place)));
    expect(roundTripped).toEqual(place);
  });

  it("strips titles, drafts, search queries, secrets, and extraneous properties everywhere", () => {
    const fakeApiKey = ["sk", "1234567890abcdef"].join("-");
    const fakeMatrixToken = ["syt", "x".repeat(24)].join("_");
    const fakePem = ["-".repeat(5), "BEGIN PRIVATE KEY", "-".repeat(5)].join("");
    const raw = {
      version: 1,
      title: "Private journal title",
      draft: "Unsaved paragraph",
      secret: fakeApiKey,
      focus: "node-1",
      stand: { at: "answer", savedId: "saved-9", text: "confidential query", title: "Search" },
      openFile: {
        domain: "harbor",
        node: "leaf-1",
        title: "Board minutes.md",
        content: "top secret",
      },
      tops: { entries: 120, matches: -15, extra: "leak" },
      bankOffset: Number.NaN,
      room: {
        view: "inbox",
        title: "Chats",
        place: {
          threadId: "t-12",
          section: "unread",
          scrollTop: 88,
          title: "CEO DM",
          draft: "half written reply",
          body: "message body",
          text: "some text",
          password: "hunter2",
          token: fakeMatrixToken,
          secretKey: fakeApiKey,
          email: "person@example.org",
          key: "raw-key",
          name: "Room Name",
          note: "note content",
          // Safe key name holding a multiline draft or secret prefix is also rejected.
          roomId: "line1\nline2",
          itemId: fakeApiKey,
          otherId: fakeMatrixToken,
          pemId: fakePem,
          nested: { deeply: "ignored" },
          ids: ["ok-1", fakeMatrixToken, "bad\nline", "ok-2"],
        },
      },
    };

    const clean = sanitizeWindowPlace(raw);
    expect(clean).toEqual({
      version: 1,
      focus: "node-1",
      stand: { at: "answer", savedId: "saved-9" },
      openFile: { domain: "harbor", node: "leaf-1" },
      tops: { entries: 120, matches: 0 },
      bankOffset: 0,
      room: {
        view: "inbox",
        place: {
          threadId: "t-12",
          section: "unread",
          scrollTop: 88,
          ids: ["ok-1", "ok-2"],
        },
      },
    });
    const serialized = JSON.stringify(clean);
    expect(serialized).not.toContain("Private journal");
    expect(serialized).not.toContain("Unsaved");
    expect(serialized).not.toContain("confidential");
    expect(serialized).not.toContain("Board minutes");
    expect(serialized).not.toContain("CEO DM");
    expect(serialized).not.toContain("hunter2");
    expect(serialized).not.toContain(fakeApiKey);
    expect(serialized).not.toContain(fakeMatrixToken);
  });

  it("drops invalid versions, non-room views, and malformed room places", () => {
    expect(sanitizeWindowPlace(null)).toBeNull();
    expect(sanitizeWindowPlace("bad")).toBeNull();
    expect(sanitizeWindowPlace({ version: 2 })).toBeNull();
    expect(sanitizeRoomPlace(null)).toBeUndefined();
    expect(sanitizeRoomPlace(["a"])).toBeUndefined();
    expect(sanitizeRoomPlace({ title: "only sensitive keys" })).toBeUndefined();

    const withNonRoom = sanitizeWindowPlace({
      version: 1,
      focus: null,
      stand: { at: "map" },
      openFile: null,
      tops: { entries: 0, matches: 0 },
      bankOffset: 0,
      room: { view: "keeperbook", place: { section: "sync" } },
    });
    expect(withNonRoom?.room).toBeNull();

    const withSettingsRoom = sanitizeWindowPlace({
      version: 1,
      focus: null,
      stand: { at: "map" },
      openFile: null,
      tops: { entries: 0, matches: 0 },
      bankOffset: 0,
      room: { view: "settings", place: { section: "sync" } },
    });
    expect(withSettingsRoom?.room).toEqual({ view: "settings", place: { section: "sync" } });
  });

  it("rejects Object.prototype keys, compound *Name keys, leading-space secrets, and lowercase bearer tokens", () => {
    const leadingSecret = `  ${["sk", "1234567890abcdef"].join("-")}`;
    const lowerBearer = `  ${["bearer", "eyJhbGciOiJIUzI1NiJ9.payload.sig"].join(" ")}`;
    const payload = JSON.parse(
      JSON.stringify({
        folderId: "f-ok",
        constructor: "polluted",
        prototype: "polluted",
        toString: "polluted",
        valueOf: "polluted",
        hasOwnProperty: "polluted",
        fileName: "Private plan.md",
        folderName: "Board",
        chatName: "Founders",
        displayName: "Someone",
        user_name: "someone",
        paddedSecretId: leadingSecret,
        bearerId: lowerBearer,
      }),
    );
    const cleaned = sanitizeRoomPlace(payload);
    expect(cleaned).toEqual({ folderId: "f-ok" });
    expect(Object.keys(cleaned ?? {})).toEqual(["folderId"]);
  });
});

describe("windowPlaceStore (in-memory only)", () => {
  it("never touches localStorage, sessionStorage, or console across its full lifecycle", () => {
    const boom = () => {
      throw new Error("storage must never be touched by place-of-window");
    };
    const forbiddenStorage = new Proxy(
      {},
      {
        get: boom,
        set: boom,
      },
    );
    vi.stubGlobal("localStorage", forbiddenStorage);
    vi.stubGlobal("sessionStorage", forbiddenStorage);
    const logSpy = vi.spyOn(console, "log").mockImplementation(() => {});
    const infoSpy = vi.spyOn(console, "info").mockImplementation(() => {});
    const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    const debugSpy = vi.spyOn(console, "debug").mockImplementation(() => {});

    setWindowMapPlace({
      focus: "n-notes",
      stand: { at: "map" },
      openFile: { domain: "harbor", node: "n-leaf" },
      tops: { entries: 320, matches: 0 },
      bankOffset: 2,
    });
    setWindowRoom("files", { folderId: "f-1", title: "Should be stripped" });
    setWindowRoomPlace("files", { folderId: "f-2", draft: "Should be stripped" });

    expect(readWindowPlace()).toEqual({
      version: 1,
      focus: "n-notes",
      stand: { at: "map" },
      openFile: { domain: "harbor", node: "n-leaf" },
      tops: { entries: 320, matches: 0 },
      bankOffset: 2,
      room: { view: "files", place: { folderId: "f-2" } },
    });

    clearWindowPlace();
    expect(windowPlaceStore.getState().place).toEqual(EMPTY_WINDOW_PLACE);
    expect(logSpy).not.toHaveBeenCalled();
    expect(infoSpy).not.toHaveBeenCalled();
    expect(warnSpy).not.toHaveBeenCalled();
    expect(errorSpy).not.toHaveBeenCalled();
    expect(debugSpy).not.toHaveBeenCalled();
  });

  it("merges live scroll offsets from registerWindowTopsReader on readWindowPlace() and detaches on clearWindowPlace()", () => {
    let liveTops = { entries: 42, matches: 7 };
    setWindowMapPlace({
      focus: "n-1",
      stand: { at: "map" },
      openFile: null,
      tops: { entries: 0, matches: 0 },
      bankOffset: 1,
    });
    registerWindowTopsReader(() => liveTops);
    expect(readWindowPlace().tops).toEqual({ entries: 42, matches: 7 });

    // Scrolling updates the ref without touching store state; readWindowPlace sees the live values.
    liveTops = { entries: 512, matches: -9 };
    expect(readWindowPlace().tops).toEqual({ entries: 512, matches: 0 });

    clearWindowPlace();
    expect(readWindowPlace()).toEqual(EMPTY_WINDOW_PLACE);
  });
});

describe("planWindowPlaceRestore", () => {
  const sample: WindowPlace = {
    version: 1,
    focus: "node-notes",
    stand: { at: "place", id: "messages" },
    openFile: { domain: "harbor", node: "leaf-1" },
    tops: { entries: 210, matches: 10 },
    bankOffset: 4,
    room: { view: "files", place: { folderId: "f-3" } },
  };

  it("restores room and map place when both exist for the same person", () => {
    const plan = planWindowPlaceRestore(sample, {
      samePerson: true,
      isRoomHere: (v) => v === "files",
      nodeExists: () => true,
      placeExists: () => true,
    });
    expect(plan).toEqual({
      fallbackToStart: false,
      view: "files",
      focus: "node-notes",
      stand: { at: "place", id: "messages" },
      openFile: { domain: "harbor", node: "leaf-1" },
      tops: { entries: 210, matches: 10 },
      bankOffset: 4,
      roomPlace: { folderId: "f-3" },
    });
  });

  it("falls back to the map's start when the target room is no longer available", () => {
    const plan = planWindowPlaceRestore(sample, {
      isRoomHere: () => false,
      nodeExists: () => true,
    });
    expect(plan).toEqual({
      fallbackToStart: true,
      view: "journey",
      focus: null,
      stand: { at: "map" },
      openFile: null,
      tops: { entries: 0, matches: 0 },
      bankOffset: 0,
    });
  });

  it("falls back to the map's start when the target map node no longer exists", () => {
    const mapOnly: WindowPlace = { ...sample, room: null };
    const plan = planWindowPlaceRestore(mapOnly, {
      isRoomHere: () => true,
      nodeExists: () => false,
    });
    expect(plan).toEqual({
      fallbackToStart: true,
      view: "journey",
      focus: null,
      stand: { at: "map" },
      openFile: null,
      tops: { entries: 0, matches: 0 },
      bankOffset: 0,
    });
  });

  it("keeps an available room over the map's start when only the underlying map node was deleted", () => {
    const plan = planWindowPlaceRestore(sample, {
      isRoomHere: (v) => v === "files",
      nodeExists: () => false,
    });
    expect(plan).toEqual({
      fallbackToStart: false,
      view: "files",
      focus: null,
      stand: { at: "map" },
      openFile: null,
      tops: { entries: 0, matches: 0 },
      bankOffset: 0,
      roomPlace: { folderId: "f-3" },
    });
  });

  it("clears a gone open file or gone feature place while preserving a still-valid folder focus", () => {
    const mapOnly: WindowPlace = { ...sample, room: null };
    const plan = planWindowPlaceRestore(mapOnly, {
      isRoomHere: () => true,
      nodeExists: (id) => id === "node-notes",
      fileExists: () => false,
      placeExists: () => false,
    });
    expect(plan).toEqual({
      fallbackToStart: false,
      view: "journey",
      focus: "node-notes",
      stand: { at: "map" },
      openFile: null,
      tops: { entries: 210, matches: 10 },
      bankOffset: 4,
    });
  });

  it("falls back to the map's start when unlocking as a different person or with corrupt data", () => {
    expect(
      planWindowPlaceRestore(sample, {
        samePerson: false,
        isRoomHere: () => true,
        nodeExists: () => true,
      }).fallbackToStart,
    ).toBe(true);
    expect(
      planWindowPlaceRestore(
        { corrupted: true },
        { isRoomHere: () => true, nodeExists: () => true },
      ).fallbackToStart,
    ).toBe(true);
  });

  it("normalizes an unsaved answer stand (savedId: null) or deleted saved search to map stand", () => {
    const unsavedAnswer: WindowPlace = {
      ...sample,
      room: null,
      stand: { at: "answer", savedId: null },
    };
    const planUnsaved = planWindowPlaceRestore(unsavedAnswer, {
      isRoomHere: () => true,
      nodeExists: () => true,
    });
    expect(planUnsaved.fallbackToStart).toBe(false);
    expect(planUnsaved.stand).toEqual({ at: "map" });

    const deletedSaved: WindowPlace = {
      ...sample,
      room: null,
      stand: { at: "answer", savedId: "saved-gone" },
    };
    const planDeleted = planWindowPlaceRestore(deletedSaved, {
      isRoomHere: () => true,
      nodeExists: () => true,
      savedSearchExists: () => false,
    });
    expect(planDeleted.stand).toEqual({ at: "map" });

    const liveSaved: WindowPlace = {
      ...sample,
      room: null,
      stand: { at: "answer", savedId: "saved-live" },
    };
    const planLive = planWindowPlaceRestore(liveSaved, {
      isRoomHere: () => true,
      nodeExists: () => true,
      savedSearchExists: (id) => id === "saved-live",
    });
    expect(planLive.stand).toEqual({ at: "answer", savedId: "saved-live" });
  });
});
