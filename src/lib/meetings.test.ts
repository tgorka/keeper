/** What the calendars say of the recordings, asked a drive at a time (D-69). */
import { afterEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import { onTied, readMeetings, tieByTime, tieTo, untie } from "./meetings";

const failures = vi.hoisted(() => ({ said: [] as unknown[] }));
vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: () => (raw: unknown) => void failures.said.push(raw),
}));

const SERVER = "https://hq.example";
const DOMAINS = ["alpha", "beta"].map((domain) => ({ domain, server: SERVER }));
const [ALPHA, BETA] = DOMAINS;
const refused = (code: string, message = "no") => ({
  code,
  reason: "r",
  message,
  retryable: false,
});

/** A core that answers with `answer`; the calls it got. */
function core(answer: (operation: string, input: unknown) => unknown) {
  const calls: [string, unknown][] = [];
  const call = async (operation: string, input: unknown) => {
    if (operation === "app.domains") return { domains: DOMAINS };
    calls.push([operation, input]);
    return answer(operation, input);
  };
  resetCoreClientForTest(createCoreClient({ call, watch: vi.fn(), cancel: vi.fn() } as never));
  return calls;
}
afterEach(() => {
  resetCoreClientForTest();
  failures.said = [];
});

describe("the meetings of the recordings", () => {
  const talk = { entry: "talk", folder: "media/talk", meeting: null, offered: [] };

  it("asks each drive by itself, and says whose each recording is (INV-1)", async () => {
    const calls = core((_, input) => ({
      recordings: (input as { target: typeof ALPHA }).target.domain === "beta" ? [talk] : [],
    }));
    expect(await readMeetings()).toEqual([
      { at: ALPHA, recordings: [] },
      { at: BETA, recordings: [{ ...talk, at: BETA }] },
    ]);
    expect(calls).toEqual(DOMAINS.map((target) => ["calendar.meetings", { target }]));
    calls.length = 0;
    await readMeetings(new Set(["alpha"]));
    expect(calls).toEqual([["calendar.meetings", { target: ALPHA }]]);
  });

  it("goes on without a drive that does not answer, and calls no missing calendar a failure", async () => {
    core((_, input) => {
      const { domain } = (input as { target: typeof ALPHA }).target;
      throw refused(domain === "alpha" ? "NOT_FOUND" : "UNAVAILABLE");
    });
    expect(await readMeetings()).toEqual([]);
    expect(failures.said).toHaveLength(1);
  });

  it("has each drive's new recordings tied by time, and says so to whoever shows them", async () => {
    const looks: string[] = [];
    const stop = onTied((domain) => looks.push(domain));
    const calls = core((_, input) => {
      const { domain } = (input as { target: typeof ALPHA }).target;
      return domain === "alpha" ? { tied: 0, left: 0 } : { tied: 1, left: 0 };
    });
    await tieByTime();
    expect(calls).toEqual(DOMAINS.map((target) => ["calendar.tie_by_time", { target }]));
    // Of a drive where nothing is another nobody reads again.
    expect(looks).toEqual(["beta"]);
    core(() => {
      throw refused("NOT_FOUND");
    });
    await tieByTime();
    expect([looks, failures.said]).toEqual([["beta"], []]);
    stop();
  });

  it("is done with a tie once whoever shows it has read it again, and says nothing of a refused one", async () => {
    const event = { folder: "work", calendar: "primary", id: "plan", on: "2026-12-23" };
    const looks: string[] = [];
    const stop = onTied(async (domain) => {
      await Promise.resolve();
      looks.push(domain);
    });
    core(() => ({ ok: true, sentence: "Saved." }));
    await tieTo(BETA, event, { entry: "talk" });
    expect(looks).toEqual(["beta"]);
    core(() => ({ ok: false, sentence: "no" }));
    await untie(BETA, "tie-1");
    expect(looks).toEqual(["beta"]);
    stop();
    core(() => ({ ok: true, sentence: "Saved." }));
    await untie(BETA, "tie-1");
    expect(looks).toEqual(["beta"]);
  });

  it("says what a tie came to, by the graph's word or by the failure's", async () => {
    const event = { folder: "work", calendar: "primary", id: "plan", on: "2026-12-23" };
    const calls = core(() => ({ ok: true, sentence: "Saved." }));
    expect(await tieTo(BETA, event, { entry: "talk" })).toBeNull();
    expect(await untie(BETA, "tie-1")).toBeNull();
    expect(calls).toEqual([
      ["calendar.tie", { target: BETA, event, entry: "talk" }],
      ["calendar.untie", { target: BETA, edge: "tie-1" }],
    ]);
    core(() => ({ ok: false, sentence: "It is in another drive." }));
    expect(await tieTo(BETA, event, { node: "n" })).toBe("It is in another drive.");
    core(() => {
      throw refused("UNAVAILABLE", "The drive is not open.");
    });
    expect(await untie(BETA, "tie-1")).toBe("The drive is not open.");
  });
});
