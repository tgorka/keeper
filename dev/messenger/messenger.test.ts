/**
 * The rig says what Rust says (D-52): the contract's commands each have an answer, and a part that is
 * not built answers in the sentence its Rust half does. Nothing here changes when a story lands: its
 * own fixture file stops naming its commands as unbuilt.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import type { InboxRoomVm } from "@/lib/ipc/client";
import { roomsAtFake } from "./addresses";
import { messagesCall, messengerHandlers } from "./index";
import type { Unbuilt } from "./shape";

const CRATES = resolve(import.meta.dirname, "../../src-tauri/crates");
const rust = (path: string) => readFileSync(resolve(CRATES, path), "utf8");

/** What each story's file says is not built: a file that says nothing is built. */
const fixtures = import.meta.glob<{ unbuilt?: readonly Unbuilt[] }>("./*.ts", { eager: true });
const parts = Object.values(fixtures).flatMap(({ unbuilt }) => unbuilt ?? []);
const COMMANDS = [
  "messages_open",
  "conversation_room",
  "room_drafts_subscribe",
  "thread_subscribe",
  "room_create",
  "room_people",
  "room_person_remove",
  "room_rename",
  "people_rooms",
  "session_links_edit",
];

describe("the messenger in the browser rig", () => {
  it("answers every command of the contract", () => {
    expect(COMMANDS.filter((name) => !(name in messengerHandlers))).toEqual([]);
  });

  it("says of each part that is not built what Rust says", async () => {
    for (const { rust: file, sentence, commands } of parts) {
      expect(rust(file), file).toContain(`"${sentence}"`);
      for (const command of commands) {
        const answer = Promise.resolve(messengerHandlers[command]({}));
        await expect(answer, command).rejects.toMatchObject({
          code: "unsupported",
          message: sentence,
        });
      }
    }
  });

  it("refuses a program's own operation, and knows no other than the person's three", async () => {
    await expect(messagesCall("messages.draft", {})).rejects.toMatchObject({ code: "REFUSED" });
    for (const operation of ["messages.drafts", "messages.next", "messages.settle"]) {
      const asked = messagesCall(operation, {});
      expect(asked, operation).toBeDefined();
      await asked?.catch((error: { reason: string }) => {
        expect(rust("keeper-messages-api/src/lib.rs")).toContain(`"${error.reason}"`);
      });
    }
    expect(messagesCall("messages.nope", {})).toBeUndefined();
  });

  it("finds a room by its address as Rust writes it", () => {
    const room = { accountId: "a", roomId: "!x:h", displayName: "X", network: null } as InboxRoomVm;
    const [found, bare, none] = roomsAtFake([room], ["matrix:roomid/x:h", "!x:h", "#x:h"]);
    expect(found.uri).toBe("matrix:roomid/x:h");
    expect(bare).toEqual({ ...found, address: "!x:h" });
    expect(found.rooms.map(({ roomId }) => roomId)).toEqual(["!x:h"]);
    expect(none).toEqual({ address: "#x:h", uri: null, rooms: [] });
  });
});
