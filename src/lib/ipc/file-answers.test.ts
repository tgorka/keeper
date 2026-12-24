/** What a file answers reaches Rust under the names `ipc.rs` reads (D-53; Companion E05 S3). */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => vi.fn((..._args: unknown[]) => Promise.resolve()));
vi.mock("@tauri-apps/api/core", async (original) => ({
  ...(await original<typeof import("@tauri-apps/api/core")>()),
  invoke,
}));

import { type FileAnswers, sendAttachmentBytes, sendAttachmentPath } from "@/lib/ipc/client";

const IPC = readFileSync(
  resolve(import.meta.dirname, "../../../src-tauri/crates/keeper/src/ipc/matrix_chat.rs"),
  "utf8",
);

beforeEach(() => invoke.mockClear());

describe("the message a file answers", () => {
  it.each<[FileAnswers | undefined, string | null, string | null]>([
    [{ key: "v4-1" }, "v4-1", null],
    [{ eventId: "$ź:h", more: false }, null, "$ź:h"],
    [{ eventId: "$ź:h", more: true }, null, "$ź:h"],
    [undefined, null, null],
  ])("goes with a path and with bytes: %o", async (answers, key, event) => {
    const more = answers !== undefined && "eventId" in answers && answers.more;
    await sendAttachmentPath("a", "!r:h", 4, "/f.png", "c", answers);
    expect(invoke.mock.calls[0]).toEqual([
      "send_attachment_path",
      expect.objectContaining({ replyToKey: key, replyToEvent: event, replyMore: more }),
    ]);

    await sendAttachmentBytes(
      "a",
      "!r:h",
      4,
      new ArrayBuffer(1),
      "f.png",
      "image/png",
      "c",
      answers,
    );
    const { headers } = invoke.mock.calls[1][2] as { headers: Record<string, string> };
    const said = (name: string) => (name in headers ? decodeURIComponent(headers[name]) : null);
    expect([said("x-reply-to-key"), said("x-reply-to-event")]).toEqual([key, event]);
    expect("x-reply-more" in headers).toBe(more);
  });

  it("is read by Rust under the same names", () => {
    for (const name of [
      "reply_to_key: Option<String>",
      "reply_to_event: Option<String>",
      "reply_more: Option<bool>",
    ]) {
      expect(IPC).toContain(name);
    }
    for (const name of ["x-reply-to-key", "x-reply-to-event", "x-reply-more"]) {
      expect(IPC).toContain(`decode_header(headers, "${name}")`);
    }
  });
});
