/** The one thing the line says, the gravest first, and only while it is so (all-in-river E04-REQ-02). */
import { describe, expect, it } from "vitest";
import type { PlaceReading, PlaceVm } from "@/components/graph-journey/places/contract";
import { domainFixture, driveFixture, overviewFixture } from "@/test/drives-sync-fixture";
import { placesFixture } from "../../../dev/river-places-fixture";
import { needOf } from "./needs-the-person";
import { NOT_READ, type SyncRead, syncReading } from "./sync-state";

const place = placesFixture(0)[0];
const recordings = (reading: PlaceReading): PlaceVm => ({ ...place, reading });
const RUNS = recordings({
  tone: "live",
  text: "Recording, 3 minutes",
  clock: { baseMs: 0, sinceMs: 5 },
});
const read = (vm: SyncRead["vm"], over: Partial<SyncRead> = {}): SyncRead => ({
  ...NOT_READ,
  vm,
  ...over,
});
const fine = read(overviewFixture(domainFixture("garden", { drives: [driveFixture("main")] })));
const offline = (since: Record<string, number>) =>
  read(
    overviewFixture(domainFixture("garden", { link: "offline", drives: [driveFixture("main")] })),
    {
      offline: since,
    },
  );

describe("what needs the person", () => {
  it("is nothing on an ordinary day", () => {
    const saved = recordings({ tone: "quiet", text: "10 saved" });
    expect(needOf({ sync: NOT_READ, incognito: false })).toBeNull();
    expect(needOf({ recordings: saved, sync: fine, incognito: false })).toBeNull();
  });

  it("is a recording before a sync in trouble, and that before incognito", () => {
    const all = { recordings: RUNS, sync: offline({ garden: 1 }), incognito: true };
    expect(needOf(all)).toMatchObject({ what: "recording", text: "Recording" });
    expect(needOf({ ...all, recordings: undefined })).toEqual({
      what: "sync",
      text: "Sync: offline",
    });
    expect(needOf({ ...all, recordings: undefined, sync: fine })).toEqual({
      what: "incognito",
      text: "Incognito",
    });
  });

  it.each<[string, PlaceReading, string, string, boolean]>([
    ["runs", RUNS.reading, "recording", "Recording", true],
    [
      "was paused",
      { tone: "live", text: "Paused, 1 minute", clock: { baseMs: 60_000, sinceMs: null } },
      "recording",
      "Recording paused",
      true,
    ],
    ["begins", { tone: "live", text: "Starting" }, "recording", "Recording: starting", false],
    ["is being saved", { tone: "live", text: "Saving" }, "recording", "Recording: saving", false],
    [
      "runs and hears nothing",
      { tone: "warn", text: "Microphone silent", clock: { baseMs: 1, sinceMs: 1 } },
      "silent",
      "Microphone silent",
      true,
    ],
    [
      "stands by itself",
      { tone: "warn", text: "Paused by itself", clock: { baseMs: 1, sinceMs: null } },
      "stands",
      "Recording paused by itself",
      false,
    ],
  ])("says of a recording that %s", (_, reading, what, text, stops) => {
    const need = needOf({ recordings: recordings(reading), sync: fine, incognito: false });
    expect(need).toMatchObject({ what, text });
    expect(need?.stop !== undefined).toBe(stops);
    // Beside a loss there is no time either: the words are what counts.
    if (what === "silent") expect(need?.clock).toBeUndefined();
    // Whoever hears it is not told the time.
    expect(need?.text).not.toMatch(/\d/);
  });

  it("leaves a recording that failed to its notice: it has ended", () => {
    const failed = recordings({ tone: "warn", text: "Not saved" });
    expect(needOf({ recordings: failed, sync: fine, incognito: false })).toBeNull();
  });

  it("says a drive is offline only once it was so for long, and its other troubles at once", () => {
    expect(needOf({ sync: offline({}), incognito: false })).toBeNull();
    expect(needOf({ sync: offline({ garden: 1 }), incognito: false })?.what).toBe("sync");
    const copy = "notes/plan.sync-conflict-20261227-101112-ABCDEFG.md";
    const conflicts = read(
      overviewFixture(
        domainFixture("garden", {
          link: "offline",
          drives: [driveFixture("main", { conflicts: [copy] })],
        }),
      ),
    );
    expect(needOf({ sync: conflicts, incognito: false })).toBeNull();
    expect(needOf({ sync: read(null, { failed: "No answer." }), incognito: false })?.text).toBe(
      "Sync: not checked",
    );
  });

  it("says nothing of a file in two versions, which may lie there for weeks, and still what stands behind it", () => {
    const copy = "notes/plan.sync-conflict-20261224-101112-ABCDEFG.md";
    const drives = (more: Parameters<typeof driveFixture>[1], domain = {}) =>
      read(
        overviewFixture(
          domainFixture("garden", { ...domain, drives: [driveFixture("main", more)] }),
        ),
      );
    const need = (sync: SyncRead) => needOf({ sync, incognito: false })?.text ?? null;
    const twice = drives({ conflicts: [copy] });
    expect(syncReading(twice)).toMatchObject({ tone: "warn", text: "1 conflict" });
    expect(need(twice)).toBeNull();
    expect(needOf({ sync: twice, incognito: true })?.text).toBe("Incognito");
    const problems = [
      { path: "a.txt", escaped: null, problem: "failed" as const, sentence: "Not sent." },
    ];
    expect(need(drives({ conflicts: [copy], problems }))).toBe("Sync: 1 file not sent");
    expect(need(drives({ conflicts: [copy] }, { error: "It could not be read." }))).toBe(
      "Sync: not checked",
    );
  });
});
