import { expect, it, vi } from "vitest";
import { createMemoryA2uiTransport } from "./a2ui-memory-transport";
import { createA2uiMirror } from "./a2ui-mirror";

const { logSink } = vi.hoisted(() => ({ logSink: vi.fn().mockResolvedValue(undefined) }));
vi.mock("@/lib/ipc/client", () => ({ frontendErrorReport: logSink }));

it("never forwards draft content thrown by a hydration listener to frontendErrorReport IPC (M3)", async () => {
  const fake = createMemoryA2uiTransport();
  const id = "diag_panel";
  const marker = "SYNTHETIC-DRAFT-IPC-MARKER-20559012";
  fake.agent.upsert(id, {
    components: [
      { id: "root", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
    ],
  });
  fake.seedTyped(id, { "/draft/a": marker });

  const mirror = createA2uiMirror(fake.transport);
  mirror.onDraftHydrated(id, (draft) => {
    throw new Error(`Invalid field value ${JSON.stringify(draft)}`);
  });
  mirror.start();
  await new Promise<void>((resolve) => setTimeout(resolve, 0));
  mirror.dispose();

  expect(logSink).toHaveBeenCalledTimes(1);
  expect(logSink.mock.calls[0]?.[0]).toBe("a2ui.listener_failed");
  expect(JSON.stringify(logSink.mock.calls)).not.toContain(marker);
});
