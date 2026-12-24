/** Which drives take the address of a place in a program, by what their server says (E07-REQ-16, D-93). */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import { oneTakesPrograms, takesPrograms, WEB_ALONE } from "./takes";

vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: () => () => {},
}));

const drive = (domain: string) => ({ server: "https://hq.example", domain });
const client = (answer: (input: unknown) => unknown) => {
  const call = vi.fn(async (_: string, input: unknown) => answer(input));
  return { call, client: { call } as unknown as Pick<CoreClient, "call"> };
};

describe("a drive that takes a program's address", () => {
  it("is one whose entry says so, and no other", async () => {
    const domains = [
      { name: "tgdrive", programLocators: true },
      { name: "crew" },
      { name: "team", programLocators: false },
    ];
    const asked = client(() => ({ domains }));
    expect(await takesPrograms(asked.client, drive("tgdrive"))).toBe(true);
    expect(asked.call).toHaveBeenCalledExactlyOnceWith("accounts.domains", {
      target: drive("tgdrive"),
    });
    for (const name of ["crew", "team", "elsewhere"]) {
      expect(await takesPrograms(asked.client, drive(name)), name).toBe(false);
    }
    expect(await oneTakesPrograms(asked.client, [drive("crew"), drive("tgdrive")])).toBe(true);
    expect(await oneTakesPrograms(asked.client, [drive("crew")])).toBe(false);
    expect(await oneTakesPrograms(asked.client, [])).toBe(false);
  });

  it("is not said to be one or none where that could not be read", async () => {
    const asked = client(() => {
      throw new Error("no view");
    });
    expect(await takesPrograms(asked.client, drive("tgdrive"))).toBeNull();
    expect(await oneTakesPrograms(asked.client, [drive("tgdrive")])).toBe(false);
  });

  it("is said not to be one in the words of Rust", () => {
    const rust = readFileSync(
      join(process.cwd(), "src-tauri/crates/keeper-graph/src/source_edits.rs"),
      "utf8",
    );
    expect(rust).toContain(`WEB_ALONE: &str = "${WEB_ALONE}"`);
  });
});
