import { describe, expect, it, vi } from "vitest";
import { coreClient, resetCoreClientForTest } from "./index";
import { type CoreTauriIpc, createTauriCoreTransport } from "./tauri-transport";

function ipc(): CoreTauriIpc {
  return {
    coreCall: vi.fn(async () => ({ ok: true })),
    coreWatch: vi.fn(async () => 4),
    coreCancel: vi.fn(async () => undefined),
    coreDescribe: vi.fn(async () => ({
      appVersion: "1",
      catalogueDigest: "d",
      moduleDigests: {},
      operations: [],
    })),
  };
}

describe("the Core API over the shell's commands (E01-REQ-04, E01-REQ-05, E01-REQ-06)", () => {
  it("forwards each verb, naming this document on a watch", async () => {
    const shell = ipc();
    const transport = createTauriCoreTransport("doc-1", shell);
    await expect(transport.call("app.version", {})).resolves.toEqual({ ok: true });
    expect(shell.coreCall).toHaveBeenCalledWith("app.version", {});
    const onFrame = vi.fn();
    await expect(transport.watch("a2ui.state_watch", {}, onFrame)).resolves.toBe(4);
    expect(shell.coreWatch).toHaveBeenCalledWith("a2ui.state_watch", {}, "doc-1", onFrame);
    await transport.cancel(4);
    expect(shell.coreCancel).toHaveBeenCalledWith(4);
    await expect(transport.describe()).resolves.toMatchObject({ catalogueDigest: "d" });
  });

  it("keeps one client per document", () => {
    resetCoreClientForTest();
    expect(coreClient()).toBe(coreClient());
    resetCoreClientForTest();
  });
});
