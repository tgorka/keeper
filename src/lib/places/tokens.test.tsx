import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const hidden = vi.hoisted(() => ({ views: [] as string[] }));
vi.mock("@/lib/stores/hidden-views", async (original) => ({
  ...(await original<typeof import("@/lib/stores/hidden-views")>()),
  useHiddenViews: () => hidden.views,
}));
vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: () => () => {},
}));

import type { PlaceVm } from "@/components/graph-journey/places/contract";
import RiverView from "@/components/graph-journey/river-view";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type { DomainKind, UsageAnswer } from "@/lib/core/gen/operations";
import { companionStore } from "@/lib/stores/companion";
import { NO_PINS, rig, river, shellWith } from "@/test/river-map-rig";
import { growRiver, TOPIC_DRIVES, topicRiver } from "../../../dev/river-fixture";
import { placesPort } from "../../../dev/river-places-fixture";
import { ActivityPlace } from "./activity";
import type { NodeAt } from "./module-nodes";
import { publishedPlaces, publishedStore, showPlaces } from "./published";
import { TokensPlace, tokensVm } from "./tokens";
import {
  DRIVES_NOT_READ,
  type DriveTokens,
  TOKENS_EVERY_MS,
  type TokensRead,
} from "./tokens-signal";

const SERVER = "https://hq.example";
const used = (prompt: number, completion: number, said: string, total: string) => ({
  prompt_tokens: prompt,
  completion_tokens: completion,
  said,
  total,
});
const NONE = used(0, 0, "none", "none");

const USAGE: UsageAnswer = {
  date: "2026-12-23",
  from: "2026-12-17",
  brief: "16.8k tokens today",
  today: { tokens: used(12_300, 4_500, "12.3k in, 4.5k out", "16.8k"), unrecorded: 1, missing: 0 },
  days: {
    tokens: used(1_116_300, 225_500, "1.1M in, 226k out", "1.3M"),
    unrecorded: 3,
    missing: 0,
  },
  sums: [
    {
      agent: "wren",
      agent_name: "Wren",
      model: "far/away/glm",
      today: NONE,
      days: used(1_000_000, 200_000, "1M in, 200k out", "1.2M"),
    },
    {
      agent: "nixi",
      agent_name: "Nixi",
      model: "opus",
      today: used(12_300, 4_500, "12.3k in, 4.5k out", "16.8k"),
      days: used(116_300, 25_500, "116k in, 25.5k out", "142k"),
    },
  ],
  held_from: "2026-12",
  connected: true,
};
const NOTHING: UsageAnswer = {
  ...USAGE,
  brief: "none today",
  today: { tokens: NONE, unrecorded: 0, missing: 0 },
  days: { tokens: NONE, unrecorded: 0, missing: 0 },
  sums: [],
  held_from: null,
};

const drive = (usage: UsageAnswer | null, over: Partial<DriveTokens> = {}): DriveTokens => ({
  domain: "alpha",
  server: SERVER,
  usage,
  failed: null,
  oldMs: null,
  ...over,
});
const readOf = (...drives: DriveTokens[]): TokensRead => ({ drives, several: false, failed: null });
const AT: readonly NodeAt[] = [
  { domain: "alpha", server: SERVER, node: "a-tokens" },
  { domain: "beta", server: SERVER, node: "b-tokens" },
];
const vmOf = (read: TokensRead, t3 = false, at: readonly NodeAt[] = []) =>
  tokensVm({ read, t3, at }) as PlaceVm;
const titles = (vm: Pick<PlaceVm, "face"> | null | undefined) =>
  vm?.face.rows.map(({ title }) => title);

describe("tokensVm", () => {
  it("says the sums by agent and model, for today and for seven days (E05-REQ-12)", () => {
    const vm = vmOf(readOf(drive(USAGE)));
    expect(vm.reading).toMatchObject({ tone: "quiet", text: "16.8k tokens today" });
    expect(vm.face.lead).toBe("Today 12.3k in, 4.5k out. In 7 days 1.1M in, 226k out.");
    expect(vm.face.rows.slice(0, 2).map(({ title, detail }) => [title, detail])).toEqual([
      ["Wren, far/away/glm", "Today none · 7 days 1M in, 200k out"],
      ["Nixi, opus", "Today 12.3k in, 4.5k out · 7 days 116k in, 25.5k out"],
    ]);
    const nameless = { ...USAGE, sums: [{ ...USAGE.sums[0], model: null }] };
    expect(titles(vmOf(readOf(drive(nameless))))?.[0]).toBe("Wren, model not named");
  });

  it("says how many answers recorded no tokens, and the month its conversations begin (E05-REQ-13)", () => {
    const said = titles(vmOf(readOf(drive(USAGE))))?.slice(2);
    expect(said).toEqual(["3 answers recorded no tokens", "Conversations from December 2026 on"]);
    const whole = { ...USAGE, days: { ...USAGE.days, unrecorded: 0 } };
    expect(titles(vmOf(readOf(drive(whole))))).toContain("0 answers recorded no tokens");
    // Where nobody answered there is nothing to count.
    const none = vmOf(readOf(drive(NOTHING)));
    expect(none.face).toMatchObject({ rows: [], empty: "No agent answered in the last 7 days." });
    expect(none.reading).toMatchObject({ text: "None today", unknown: undefined });
  });

  it("says that T3 Code's tokens are not read while the companion is on (E05-REQ-14)", () => {
    const line = "T3 Code's tokens are not read";
    expect(titles(vmOf(readOf(drive(USAGE)), true))?.pop()).toBe(line);
    const node = (t3: boolean) => vmOf(readOf(drive(USAGE)), t3, AT).within?.(["alpha"])?.face;
    expect(node(true)?.lead).toBe(`3 answers recorded no tokens. ${line}.`);
    expect(node(false)?.lead).toBe("3 answers recorded no tokens.");
    expect(titles(vmOf(readOf(drive(USAGE))))).not.toContain(line);
  });

  it("says what may be missing, and not known where nothing is counted for that", () => {
    const away: UsageAnswer = {
      ...USAGE,
      brief: "not known today",
      today: { tokens: used(0, 0, "not known", "not known"), unrecorded: 0, missing: 1 },
      days: { ...USAGE.days, missing: 2 },
      connected: false,
    };
    const vm = vmOf(readOf(drive(away)));
    expect(vm.reading).toMatchObject({ text: "Not known today", unknown: "now" });
    expect(titles(vm)).toContain("2 conversations not wholly here");
    expect(titles(vm)).toContain("Not connected to the server");
    // A strip has room for two sentences: the third stands first among its lines.
    const node = vm.within?.(["alpha"]);
    expect(node?.face.lead).toBe("3 answers recorded no tokens. 2 conversations not wholly here.");
    expect(titles(node)?.[0]).toBe("Not connected to the server.");
  });

  it("keeps the last sums with their age once a question failed (E05-REQ-06)", () => {
    const failed = "The tokens could not be read.";
    const old = vmOf(readOf(drive(USAGE, { failed, oldMs: 8 * 60_000 })));
    expect(old.reading.text).toBe("8 minutes ago: 16.8k tokens today");
    expect(old.face.lead).toBe(
      `${failed} 8 minutes ago: today 12.3k in, 4.5k out. In 7 days 1.1M in, 226k out.`,
    );
    const never = vmOf(readOf(drive(null, { failed })));
    expect(never.reading).toMatchObject({ text: "Not known", unknown: "now" });
    expect(never.face).toMatchObject({
      lead: failed,
      empty: "What your agents used is not known.",
    });
  });

  it("stands in the person's own drive, and leaves one of several people out", () => {
    const read = { ...readOf(drive(USAGE)), several: true };
    const vm = vmOf(read, false, AT);
    expect(vm.folders).toEqual(["keeper://d/alpha/node/a-tokens"]);
    expect(vm.face.note).toBe("What agents used in a drive of several people is not counted.");
    expect(vm.within?.(["beta"])).toBeNull();
    const here = vm.within?.(["alpha", "beta"]);
    expect(here?.reading.text).toBe("16.8k tokens today");
    // On the node the sums stand in the strip, each leading to all of them.
    const all = { to: "place", id: "tokens", own: true };
    for (const { part, target } of here?.face.rows ?? []) {
      expect(part).toBeDefined();
      expect(target).toEqual(all);
    }
    expect(
      tokensVm({ read: { drives: [], several: true, failed: null }, t3: true, at: AT }),
    ).toBeNull();
  });

  it("sums no two drives as one", () => {
    const other = drive({ ...NOTHING }, { domain: "gamma" });
    const vm = vmOf(readOf(drive(USAGE), other));
    expect(vm.reading.text).toBe("alpha: 16.8k tokens today; gamma: None today");
    expect(vm.within?.(["gamma"])?.reading.text).toBe("None today");
  });
});

/** By domain, whose it is and what it answers; an error is thrown. */
let domains: Record<string, { kind: DomainKind; usage?: UsageAnswer | Error }>;
let known: boolean;
let asked: { operation: string; input: unknown }[];

const answer = (operation: string, input: unknown): unknown => {
  asked.push({ operation, input });
  switch (operation) {
    case "app.domains":
      return { domains: Object.keys(domains).map((domain) => ({ domain, server: SERVER })) };
    case "accounts.domains":
      if (!known) throw new Error("no list");
      return {
        domains: Object.entries(domains).map(([name, { kind }]) => ({ name, kind })),
        left: [],
      };
    case "sessions.usage": {
      const { usage } = domains[(input as { target: { domain: string } }).target.domain];
      if (usage instanceof Error) throw usage;
      return usage;
    }
    default:
      return undefined;
  }
};
const asks = (operation: string) => asked.filter((one) => one.operation === operation);
const place = () => publishedStore.getState().places.find(({ id }) => id === "tokens");
const pass = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));

beforeEach(() => {
  domains = { alpha: { kind: "personal", usage: USAGE }, beta: { kind: "group", usage: USAGE } };
  known = true;
  asked = [];
  hidden.views = [];
  publishedStore.setState({ places: [] });
  companionStore.setState({ on: false });
});
afterEach(() => {
  resetCoreClientForTest();
  vi.useRealTimers();
});

describe("the feed of Tokens", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    const never = () => Promise.reject(new Error("nobody asks"));
    const call = async (operation: string, input: unknown) => answer(operation, input);
    resetCoreClientForTest(
      createCoreClient({ call, watch: never, cancel: never, describe: never }),
    );
    showPlaces([]);
  });

  it("asks once, then while somebody sees it or Activity, and only of the person's own drive (INV-1)", async () => {
    render(<TokensPlace at={AT} />);
    await pass(0);
    expect(place()?.reading.text).toBe("16.8k tokens today");
    await pass(4 * TOKENS_EVERY_MS);
    expect(asks("sessions.usage")).toHaveLength(1);
    act(() => showPlaces(["activity"]));
    await pass(2 * TOKENS_EVERY_MS);
    expect(asks("sessions.usage")).toHaveLength(4);
    const target = { server: SERVER, domain: "alpha" };
    for (const { input } of asks("sessions.usage")) expect(input).toEqual({ target, days: 7 });
    // Nothing else is asked, so nothing is written (INV-5).
    const operations = new Set(asked.map(({ operation }) => operation));
    expect([...operations].sort()).toEqual(["accounts.domains", "app.domains", "sessions.usage"]);
  });

  it("follows the companion's switch, and is not there where Agents is hidden", async () => {
    const view = render(<TokensPlace at={AT} />);
    await pass(0);
    const line = "T3 Code's tokens are not read";
    expect(titles(place())).not.toContain(line);
    act(() => companionStore.setState({ on: true }));
    expect(titles(place())).toContain(line);
    hidden.views = ["agents"];
    view.rerender(<TokensPlace at={[]} />);
    expect(place()).toBeUndefined();
  });

  it("says why it knows nothing, and keeps what it knew", async () => {
    const reason = { code: "UNAVAILABLE", reason: "not_here", message: "…", retryable: true };
    domains.alpha.usage = Object.assign(new Error("early"), reason);
    render(<TokensPlace at={[]} />);
    await pass(0);
    expect(place()?.reading.text).toBe("Not known");
    expect(place()?.face.lead).toBe("Your conversations with agents are not on this device yet.");

    domains.alpha.usage = USAGE;
    act(() => showPlaces(["tokens"]));
    await pass(0);
    domains.alpha.usage = new Error("the disk");
    await pass(5 * TOKENS_EVERY_MS);
    const old = "1 minute ago: 16.8k tokens today";
    expect(place()?.reading.text).toBe(old);
    expect(place()?.face.lead).toMatch(
      /^The tokens could not be read\. 1 minute ago: today 12\.3k/,
    );

    // Nor are they newer where the drives themselves cannot be told apart any more.
    domains.alpha.usage = USAGE;
    await pass(TOKENS_EVERY_MS);
    expect(place()?.reading.text).toBe("16.8k tokens today");
    known = false;
    await pass(5 * TOKENS_EVERY_MS);
    expect(place()?.reading.text).toBe(old);
    expect(place()?.face.lead).toContain(DRIVES_NOT_READ);
  });

  it("is nowhere without a drive of the person's own, and says so of drives it cannot tell apart", async () => {
    known = false;
    const view = render(<TokensPlace at={AT} />);
    await pass(0);
    expect(place()).toMatchObject({ folders: [], reading: { text: "Not known" } });
    expect(place()?.face.lead).toBe(DRIVES_NOT_READ);
    view.unmount();
    known = true;
    domains = { beta: { kind: "group", usage: USAGE } };
    render(<TokensPlace at={AT} />);
    await pass(0);
    expect(place()).toBeUndefined();
    expect(asks("sessions.usage")).toEqual([]);
  });
});

describe("Tokens on the map", () => {
  const strip = () => river().querySelector<HTMLElement>("[data-place-strip]");
  const open = async () => {
    topicRiver();
    for (const at of ["alpha", "beta"]) {
      growRiver.folder(`${at}-tokens`, "What they used", `${at[0]}-root`, {
        module: "tokens",
        priority: 1,
      });
    }
    rig({ domains: TOPIC_DRIVES, keep: true, answer });
    const port = { ...placesPort([], NO_PINS), feeds: publishedPlaces, showing: showPlaces };
    const at = TOPIC_DRIVES.map(({ domain, server }) => ({
      domain,
      server,
      node: `${domain}-tokens`,
    }));
    render(
      <>
        <RiverView shell={shellWith(port)} />
        <TokensPlace at={at} />
        <ActivityPlace at={[]} />
      </>,
    );
    await screen.findByRole("list", { name: "All drives entries" });
    await waitFor(() => expect(place()?.folders).toEqual(["keeper://d/alpha/node/alpha-tokens"]));
    const stone = () =>
      [...document.querySelectorAll<HTMLElement>('[data-place="right"]')].find(
        (one) => one.querySelector(".journey-title-text")?.textContent === "What they used",
      );
    await waitFor(() => expect(stone()).toBeDefined());
    fireEvent.click(stone()?.querySelector("[data-stone-button]") as HTMLElement);
    await waitFor(() => expect(strip()?.dataset.placeStrip).toBe("tokens"));
  };

  it("has the sums on the node of the person's own drive (E05-REQ-01)", async () => {
    await open();
    expect(strip()).toHaveTextContent("16.8k tokens today");
    const parts = [...(strip()?.querySelectorAll(".place-strip-part") ?? [])];
    expect(strip()).toHaveTextContent("3 answers recorded no tokens.");
    expect(parts.map(({ textContent }) => textContent)).toEqual([
      "Together16.8k today, 1.3M in 7 days",
      "Wren, glmnone today, 1.2M in 7 days",
      "Nixi, opus16.8k today, 142k in 7 days",
      "Conversations from December 2026 on",
    ]);
  });

  it("gives Activity its line (E05-REQ-03)", async () => {
    await open();
    const activity = publishedStore.getState().places.find(({ id }) => id === "activity");
    const line = activity?.face.rows.find(({ part }) => part === "tokens");
    expect(line).toMatchObject({ title: "Tokens", detail: "16.8k tokens today" });
    expect(activity?.within?.(["beta"])?.face.rows.map(({ part }) => part)).not.toContain("tokens");
  });

  it("reports more only when another personal drive exists and keeps a real empty sentence on nodeFace", () => {
    const emptyUsage = {
      ...USAGE,
      today: { input: 0, output: 0, total: 0, said: "none" },
      days: { input: 0, output: 0, total: 0, said: "none" },
      sums: [],
      unrecorded: 0,
      fromMs: null,
    };
    const one = tokensVm({
      read: {
        drives: [{ domain: "alpha", server: SERVER, usage: emptyUsage, failed: null, oldMs: 0 }],
        failed: null,
        several: false,
      },
      t3: true,
    });
    const inAlpha = one?.within?.(["alpha"]);
    expect(inAlpha?.more).toBe(false);
    expect(inAlpha?.face.empty).toBe("No agent answered in the last 7 days.");

    const two = tokensVm({
      read: {
        drives: [
          { domain: "alpha", server: SERVER, usage: USAGE, failed: null, oldMs: 0 },
          { domain: "gamma", server: SERVER, usage: USAGE, failed: null, oldMs: 0 },
        ],
        failed: null,
        several: false,
      },
      t3: false,
    });
    expect(two?.within?.(["alpha"])?.more).toBe(true);
    expect(two?.within?.(["alpha", "gamma"])?.more).toBe(false);
  });
});
