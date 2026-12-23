import { afterEach, describe, expect, it, vi } from "vitest";

const pending = vi.hoisted(() => ({
  resolves: [] as ((value: { domains: unknown[] }) => void)[],
  rejects: [] as ((error: Error) => void)[],
}));

vi.mock("@/lib/ipc/client", () => ({
  wireSettingsGet: vi.fn(
    () =>
      new Promise((resolve, reject) => {
        pending.resolves.push(resolve);
        pending.rejects.push(reject);
      }),
  ),
}));

import { wireSettingsGet } from "@/lib/ipc/client";
import { readWireReach, wireReachChanged } from "@/lib/stores/wire-reach";

const listed = [
  { server: "https://hq.example", domain: "tgdrive", listed: true, group: false, reason: null },
];

afterEach(() => {
  pending.resolves.length = 0;
  pending.rejects.length = 0;
  vi.mocked(wireSettingsGet).mockClear();
});

describe("readWireReach (Neon re-check, finding 3)", () => {
  it("shares one wire_settings_get between overlapping reads", async () => {
    const reads = Array.from({ length: 50 }, () => readWireReach());
    expect(wireSettingsGet).toHaveBeenCalledTimes(1);
    pending.resolves[0]?.({ domains: listed });
    for (const read of await Promise.all(reads)) expect(read).toEqual(listed);
  });

  it("keeps no settled answer or failure: the next read asks again", async () => {
    const first = readWireReach();
    pending.rejects[0]?.(new Error("busy"));
    await expect(first).rejects.toThrow("busy");
    const second = readWireReach();
    expect(wireSettingsGet).toHaveBeenCalledTimes(2);
    pending.resolves[1]?.({ domains: listed });
    await expect(second).resolves.toEqual(listed);
    const third = readWireReach();
    expect(wireSettingsGet).toHaveBeenCalledTimes(3);
    pending.resolves[2]?.({ domains: [] });
    await expect(third).resolves.toEqual([]);
  });

  it("never joins a read begun before the settings changed", async () => {
    const before = readWireReach();
    wireReachChanged();
    const after = readWireReach();
    expect(wireSettingsGet).toHaveBeenCalledTimes(2);
    // The old read settles first, while the new one is pending: it must not clear the new one's
    // slot, so a read now joins the new one.
    pending.resolves[0]?.({ domains: listed });
    await expect(before).resolves.toEqual(listed);
    const joined = readWireReach();
    expect(wireSettingsGet).toHaveBeenCalledTimes(2);
    pending.resolves[1]?.({ domains: [] });
    await expect(after).resolves.toEqual([]);
    await expect(joined).resolves.toEqual([]);
  });
});
