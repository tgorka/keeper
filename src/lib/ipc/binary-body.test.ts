/** A pasted file and a photo reach Rust in a shape it reads, on Android too. */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => vi.fn((..._args: unknown[]) => Promise.resolve("handle")));
vi.mock("@tauri-apps/api/core", async (original) => ({
  ...(await original<typeof import("@tauri-apps/api/core")>()),
  invoke,
}));
const platform = vi.hoisted(() => ({ android: null as object | null }));
vi.mock("@/lib/stores/platform", async (original) => ({
  ...(await original<typeof import("@/lib/stores/platform")>()),
  get ANDROID_FACTS() {
    return platform.android;
  },
}));

import { agentAttachBytes, sendAttachmentBytes } from "@/lib/ipc/client";

/** Every value of a byte, and more than one piece of the text is made of. */
const BYTES = Uint8Array.from({ length: 0x8000 + 257 }, (_, at) => at % 256).buffer;

const HEADERS = {
  send_attachment_bytes: {
    "x-account-id": "a",
    "x-room-id": "!r:h",
    "x-view": "4",
    "x-filename": "%C5%BC.png",
    "x-mime": "image/png",
  },
  agent_attach_bytes: {
    "x-database": "alpha",
    "x-session-id": "s",
    "x-filename": "%C5%BC.png",
    "x-mime": "image/png",
  },
};
const send: [keyof typeof HEADERS, (bytes: ArrayBuffer) => Promise<unknown>][] = [
  [
    "send_attachment_bytes",
    (bytes) => sendAttachmentBytes("a", "!r:h", 4, bytes, "ż.png", "image/png"),
  ],
  [
    "agent_attach_bytes",
    (bytes) => agentAttachBytes({ database: "alpha", sessionId: "s" }, bytes, "ż.png", "image/png"),
  ],
];

beforeEach(() => {
  invoke.mockClear();
  platform.android = null;
});

describe.each(send)("%s", (command, call) => {
  it("hands the bytes over as they are", async () => {
    await call(BYTES);
    expect(invoke.mock.calls[0][0]).toBe(command);
    expect(invoke.mock.calls[0][1]).toBe(BYTES);
    expect(invoke.mock.calls[0][2]).toEqual({ headers: HEADERS[command] });
  });

  it("hands them over as base64 on Android, with the same headers", async () => {
    platform.android = {};
    await call(BYTES);
    const [[, body, options]] = invoke.mock.calls;
    expect(Object.keys(body as object)).toEqual(["base64"]);
    const { base64 } = body as { base64: string };
    expect(Buffer.from(base64, "base64").equals(Buffer.from(BYTES))).toBe(true);
    expect(options).toEqual({ headers: HEADERS[command] });
  });
});

it("is read by Rust under the same name", () => {
  const rust = resolve(
    import.meta.dirname,
    "../../../src-tauri/crates/keeper/src/ipc/binary_body.rs",
  );
  expect(readFileSync(rust, "utf8")).toContain('json.get("base64")');
});
