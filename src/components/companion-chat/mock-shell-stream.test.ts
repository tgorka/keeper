import { describe, expect, it } from "vitest";
import type { CompanionTranscriptVm } from "@/lib/ipc/gen/CompanionTranscriptVm";
import { companionFake } from "../../../dev/companion-fixture";

describe("companionFake streaming fixture (dev/companion-fixture.ts)", () => {
  it("streams live chunks for t-berths, deduplicates companion.send by commandId, and supports companion.stop", async () => {
    const fake = companionFake("on");

    const opening = (await fake.call("companion.transcript", {
      threadId: "t-berths",
    })) as CompanionTranscriptVm;
    expect(opening.reset).toBe(true);
    expect(opening.threadId).toBe("t-berths");
    expect(opening.items.length).toBeGreaterThanOrEqual(1);

    // Wait for the next streamed chunk (tool call or text delta).
    const next = (await fake.call("companion.transcript", {
      threadId: "t-berths",
      afterSequence: opening.sequence,
    })) as CompanionTranscriptVm;
    expect(next.reset).toBe(false);
    expect(next.sequence).toBeGreaterThan(opening.sequence);
    expect(next.events.length).toBeGreaterThan(0);

    // Stop the active turn.
    const stopped = (await fake.call("companion.stop", {
      threadId: "t-berths",
      commandId: "stop-1",
    })) as { sequence: number };
    expect(stopped.sequence).toBeGreaterThan(next.sequence);

    // Send with one commandId; retrying returns the exact same sequence.
    const sent1 = (await fake.call("companion.send", {
      threadId: "t-berths",
      text: "Check the east wall too",
      commandId: "cmd-idempotent-1",
      messageId: "msg-idempotent-1",
    })) as { commandId: string; messageId: string; sequence: number };
    const sent2 = (await fake.call("companion.send", {
      threadId: "t-berths",
      text: "Check the east wall too",
      commandId: "cmd-idempotent-1",
      messageId: "msg-idempotent-1",
    })) as { commandId: string; messageId: string; sequence: number };
    expect(sent2).toEqual(sent1);

    // Clean up scheduled reply timers.
    await fake.call("companion.stop", { threadId: "t-berths", commandId: "stop-2" });

    // Pending approval thread exposes a pending approval without auto-approving.
    const dates = (await fake.call("companion.transcript", {
      threadId: "t-dates",
    })) as CompanionTranscriptVm;
    expect(dates.pending?.kind).toBe("approval");
  });
});
