/**
 * Random sessions of typing on agents' panels, against the stand-in store, with calls that run late, are
 * answered late or whose answers are lost. After every step the promises of Story 1.4 are checked.
 *
 * Every text is told apart from every other one: it says who typed it, in which of the store's spans of
 * one person, and its number. A session that fails prints its seed and its steps; `A2UI_SEED=<n>` with
 * `A2UI_KIND=<kind>` runs that one alone.
 */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { createA2uiMirror } from "@/lib/stores/a2ui-mirror";
import type { A2uiSubscribeBatchMeta, A2uiTransport } from "@/lib/stores/a2ui-transport";
import { draftToTyped } from "./typed-draft";

const PANELS = ["panel_one", "panel_two", "panel_three"] as const;
const FIELDS = ["a", "b", "rows/0", "rows/1", "pin"] as const;
/** Never typed into: where it is seen, the panel was read. */
const MARK = "/draft/mark";
const PEOPLE = ["ana", "ben", "cleo"] as const;
type Panel = (typeof PANELS)[number];
type Field = (typeof FIELDS)[number];

/** `calm`: one person, nothing doubted. `kind`: one person, with locks and doubts. `wild`: everything. */
const KINDS = ["calm", "kind", "wild"] as const;
type Kind = (typeof KINDS)[number];

const env = (globalThis as { process?: { env: Record<string, string | undefined> } }).process?.env;
const SESSIONS = Number(env?.A2UI_SESSIONS ?? 120);
const STEPS = 45;

/** Small, fast and the same everywhere (mulberry32). */
function random(seed: number) {
  let a = seed;
  const next = () => {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  const below = (n: number) => Math.floor(next() * n);
  return {
    below,
    chance: (p: number) => next() < p,
    pick: <T>(from: readonly T[]): T => from[below(from.length)] as T,
  };
}

const form = (secretPin: boolean): Record<string, unknown>[] => [
  { id: "root", component: "Column", children: ["mark", ...FIELDS.map((_, i) => `f${i}`), "send"] },
  { id: "mark", component: "TextField", label: "Mark", value: { "@path": MARK } },
  ...FIELDS.map((field, i) => ({
    id: `f${i}`,
    component: "TextField",
    label: field,
    ...(field === "pin" && secretPin ? { secret: true } : {}),
    value: { "@path": `/draft/${field}` },
  })),
  {
    id: "send",
    component: "Button",
    label: "Send",
    action: {
      event: {
        name: "send",
        context: { a: { "@path": "/draft/a" }, rows: { "@path": "/draft/rows" } },
      },
    },
  },
];
const EMPTY_PANEL = [{ id: "root", component: "Text", text: "Nothing to fill in" }];

async function session(kind: Kind, seed: number): Promise<void> {
  const dice = random(seed * 7919 + KINDS.indexOf(kind));
  const steps: string[] = [];
  /** The first promise broken. What throws inside a call or a listener is caught there, so it is kept. */
  let broken: Error | null = null;
  const breaks = (what: string): Error => {
    broken ??= new Error(
      `${kind} seed ${seed}: ${what}\n${steps.map((s, i) => `${i}. ${s}`).join("\n")}`,
    );
    return broken;
  };
  const fail = (what: string): never => {
    throw breaks(what);
  };
  const check = () => {
    if (broken !== null) throw broken;
  };

  const store = createMemoryA2uiTransport();
  /**
   * The spans of one person at the store, and the newest one this page can have heard of: from a turn
   * other than the panel had, from a lock, or because it was told so. A panel's first turn says nothing.
   */
  const spans: string[] = ["ana"];
  let heard = 0;
  const turnOf = new Map<string, number>();
  /** How often the page let a panel go: what was asked before that is about another one. */
  const gone = new Map<string, number>();
  const person = () => spans[spans.length - 1] as string;
  const unknownFirst = kind === "wild" && dice.chance(0.2);
  store.setOwner("ana");
  if (unknownFirst) store.setOwnerUnknownYet();
  let known = !unknownFirst;

  /** The panels whose pin the page ever had as a secret field. */
  const everSecret = new Set<Panel>();
  const secretNow = new Map<Panel, boolean>();
  const seedDisk = (panel: Panel) => {
    for (const who of PEOPLE) store.seedTyped(panel, { [MARK]: `${who}@0#mark` }, who);
  };
  const draw = (panel: Panel, components = form(secretNow.get(panel) ?? false)) => {
    store.agent.upsert(panel, { components });
  };

  let calls = 0;
  const inFlight = new Map<string, number>();
  const hears = (span: number) => {
    heard = Math.max(heard, span);
  };
  const hearsTurn = (panel: string, turn: number | undefined, span: number) => {
    const had = turnOf.get(panel);
    if (turn !== undefined && had !== undefined && had !== turn) hears(span);
  };
  let quiet = false;
  /** Fields the page was told are taken over: what it typed there is gone from it by right. */
  const accepted = new Set<string>();
  const wait = (share: number) =>
    !quiet && dice.chance(share)
      ? new Promise<void>((go) => setTimeout(go, dice.pick([1, 5, 40, 300, 2_500])))
      : undefined;
  const transport: A2uiTransport = {
    async call(operation, input) {
      const panel = (input as { surface_id: string }).surface_id;
      const typed = operation === "a2ui.typed_get" || operation === "a2ui.typed_keep";
      const texts = JSON.stringify(input);
      const document = gone.get(panel);
      calls += 1;
      if (calls > STEPS * 40) {
        steps.push(`${calls} calls, the last one ${operation} of ${panel}`);
        breaks("it asks without end");
        // Nothing comes back, so that the loop ends here and not the run.
        return new Promise<never>(() => undefined);
      }
      if (operation === "a2ui.typed_keep") {
        if (texts.includes("secret")) fail(`a secret text was sent to be kept: ${texts}`);
        if (everSecret.has(panel as Panel) && texts.includes("/draft/pin"))
          fail(`a field that was secret was sent to be kept: ${texts}`);
      }
      if (typed) {
        inFlight.set(panel, (inFlight.get(panel) ?? 0) + 1);
        if (kind === "calm" && (inFlight.get(panel) as number) > 1)
          fail(`two requests of ${panel}`);
      }
      await wait(0.5);
      const lost = !quiet && dice.chance(0.12);
      let span = spans.length - 1;
      try {
        if (lost && dice.chance(0.5)) throw new Error("it never ran");
        const answer = await store.transport.call(operation, input);
        span = spans.length - 1;
        await wait(0.5);
        if (lost) throw new Error("its answer was lost");
        if (operation === "a2ui.action_emit") {
          for (const text of texts.match(/\w+@\d+#\w+/g) ?? []) accepted.add(text);
        }
        const { turn } = answer as { turn?: number };
        if (typed && gone.get(panel) === document) {
          hearsTurn(panel, turn, span);
          if (turn !== undefined && span >= heard) turnOf.set(panel, turn);
        }
        return answer;
      } catch (error) {
        // What a refused save says of a lock hides nothing: the person sees their own words on.
        const { code } = error as { code?: string };
        const shut = code === "UNAVAILABLE" && operation !== "a2ui.typed_keep";
        // A turn that was over already, as the page knows, is refused with no news in it.
        const isOver =
          code === "CONFLICT" && (input as { turn?: number }).turn === turnOf.get(panel);
        if (gone.get(panel) === document && (shut || isOver)) hears(span);
        throw error;
      } finally {
        if (typed) inFlight.set(panel, (inFlight.get(panel) as number) - 1);
      }
    },
    subscribe(onBatch, ...rest) {
      const told = (batch: Parameters<typeof onBatch>[0], meta?: A2uiSubscribeBatchMeta) => {
        const { turn, surfaceId } = batch;
        hearsTurn(surfaceId, turn, spans.length - 1);
        onBatch(batch, meta);
        if (turn !== undefined && mirror.store.getState().surfaces[surfaceId] !== undefined)
          turnOf.set(surfaceId, turn);
      };
      return store.transport.subscribe(told, ...rest);
    },
  };

  let losses = 0;
  const mirror = createA2uiMirror(transport, {
    report: (source, error) => {
      if (/@\d+#/.test(`${source}${error.message}`)) fail("a text was reported");
    },
    onPaint: () => undefined,
    onTypedLost: () => {
      losses += 1;
      if (kind !== "wild") fail("text of the same person was lost");
    },
  });

  mirror.store.subscribe(({ surfaces }, { surfaces: before }) => {
    for (const panel of PANELS) {
      if (surfaces[panel] === undefined && before[panel] !== undefined) {
        turnOf.delete(panel);
        gone.set(panel, (gone.get(panel) ?? 0) + 1);
        everSecret.delete(panel);
      }
      if (surfaces[panel]?.components.some(({ secret }) => secret === true)) everSecret.add(panel);
    }
  });

  /** What each field has to hold in the end, where one person is there all the time. */
  const model = new Map<Panel, Map<Field, string>>(PANELS.map((panel) => [panel, new Map()]));
  let number = 0;
  /** Everything typed, with how much was said to be lost by then. */
  const words: {
    panel: Panel;
    field: Field;
    text: string;
    who: string;
    /** What stood in the field for whoever typed over it. */
    over: unknown;
    losses: number;
  }[] = [];
  const shown = (panel: Panel) => draftToTyped(mirror.draft(panel), new Set());
  const isRead = (panel: Panel) => shown(panel)[MARK] !== undefined;
  /** Whether the page has the form, and not only an empty panel. */
  const isDrawn = (panel: Panel) =>
    mirror.store.getState().surfaces[panel]?.components.some(({ id }) => id === "send") === true;

  /** Nobody sees what a former person typed, once the page can know that they are gone. */
  const checkScreens = () => {
    const since = spans.slice(heard);
    for (const panel of PANELS) {
      for (const text of Object.values(shown(panel))) {
        if (known && !since.includes(String(text).split("@")[0] as string))
          fail(`${panel} shows ${String(text)} while ${since.join(", then ")} is there`);
      }
    }
  };
  /** Nobody has another one's text on the disk, and nothing secret is there. */
  const checkDisk = () => {
    for (const panel of PANELS) {
      for (const who of ["local", ...PEOPLE]) {
        const texts = [store.peekTyped(panel, who), ...store.peekKeptTyped(panel, who)];
        for (const text of texts.flatMap((typed) => Object.values(typed ?? {}))) {
          if (!String(text).startsWith(`${who}@`)) fail(`${who} has ${String(text)} on ${panel}`);
          if (String(text).includes("secret")) fail(`${who} has a secret text on the disk`);
        }
      }
    }
  };
  const settle = async (ms: number) => {
    await vi.advanceTimersByTimeAsync(ms);
    check();
    checkScreens();
    checkDisk();
  };

  const type = (panel: Panel) => {
    if (!isDrawn(panel)) return;
    // Whoever is there all the time writes on where they see what they wrote.
    if (kind !== "wild" && !isRead(panel)) return;
    const field = dice.pick(FIELDS);
    if (kind === "calm" && field === "pin") return;
    const secret = field === "pin" && everSecret.has(panel);
    const empties = dice.chance(0.25);
    number += 1;
    const text = empties
      ? ""
      : `${person()}@${spans.length - 1}#${secret ? "secret" : ""}${number}`;
    steps.push(`type ${panel} ${field} = "${text}"`);
    const over = shown(panel)[`/draft/${field}`];
    const draft = (mirror.draft(panel) ?? {}) as Record<string, unknown>;
    const [container, index] = field.split("/");
    if (index === undefined) {
      draft[field] = text;
    } else {
      const rows = [...((draft[container as string] as unknown[]) ?? [])];
      rows[Number(index)] = text;
      draft[container as string] = rows;
    }
    mirror.rememberDraft(panel, draft, mirror.draftGeneration(panel));
    if (secret) return;
    words.push({ panel, field, text, who: person(), over, losses });
    if (empties) model.get(panel)?.delete(field);
    else model.get(panel)?.set(field, text);
  };

  const click = (panel: Panel) => {
    if (!isDrawn(panel)) return;
    const draft = (mirror.draft(panel) ?? {}) as Record<string, unknown>;
    const context = { a: draft.a, rows: draft.rows };
    steps.push(`click ${panel} ${JSON.stringify(context)}`);
    mirror.emitAction(panel, { sourceComponentId: "send", event: "send", context });
  };

  /** Whether whoever typed `text` has it at `pointer`, on the panel or in its kept states. */
  const isKept = (panel: Panel, pointer: string, text: unknown) => {
    const who = String(text).split("@")[0] as string;
    const texts = [store.peekTyped(panel, who), ...store.peekKeptTyped(panel, who)];
    return texts.some((typed) => typed?.[pointer] === text);
  };
  const flushed: Promise<void>[] = [];
  const flush = (panel: Panel) => {
    const had = shown(panel);
    const typedAt = number;
    const span = spans.length;
    steps.push(`flush ${panel}`);
    const told = mirror.flushTyped(panel).then((all) => {
      // It says that all is kept: then it is, unless something was typed or somebody came since.
      if (!all || number !== typedAt || span !== spans.length) return;
      for (const [pointer, text] of Object.entries(had)) {
        const free = pointer === "/draft/pin" && everSecret.has(panel);
        if (!free && !accepted.has(String(text)) && !isKept(panel, pointer, text))
          fail(`a flush of ${panel} said that all is kept, and ${String(text)} is not`);
      }
    });
    // It is thrown at the next step (`check`).
    flushed.push(told.catch(() => undefined));
  };

  const reopen = () => {
    steps.push("the stream opens again");
    stop();
    stop = mirror.start();
  };

  const turns: [number, () => void][] = [
    [40, () => type(dice.pick(PANELS))],
    [8, () => click(dice.pick(PANELS))],
    [7, () => flush(dice.pick(PANELS))],
    [6, () => store.agent.patch(dice.pick(PANELS), [{ path: "/state/n", value: number }])],
    [6, () => draw(dice.pick(PANELS))],
  ];
  if (kind !== "calm") {
    turns.push(
      [
        6,
        () => {
          const locked = dice.chance(0.5);
          steps.push(locked ? "lock" : "unlock");
          store.setLocked(locked);
          store.agent.patch(dice.pick(PANELS), [{ path: "/state/l", value: number }]);
        },
      ],
      [
        4,
        () => {
          steps.push("it may be another person");
          mirror.invalidateAccount();
        },
      ],
      [4, reopen],
      [
        4,
        () => {
          const panel = dice.pick(PANELS);
          steps.push(`${panel} has no field for a while`);
          draw(panel, EMPTY_PANEL);
        },
      ],
      [
        3,
        () => {
          const panel = dice.pick(PANELS);
          steps.push(`a batch of ${panel} is lost`);
          store.dropNextBatch();
          store.agent.patch(panel, [{ path: "/state/gap", value: number }]);
          store.agent.patch(panel, [{ path: "/state/gap", value: number + 1 }]);
        },
      ],
      [
        3,
        () => {
          const panel = dice.pick(PANELS);
          secretNow.set(panel, !secretNow.get(panel));
          steps.push(`the pin of ${panel} is ${secretNow.get(panel) ? "secret" : "public"}`);
          draw(panel);
        },
      ],
    );
  }
  if (kind === "wild") {
    turns.push(
      [
        7,
        () => {
          const who = known ? dice.pick(PEOPLE.filter((one) => one !== person())) : "ana";
          steps.push(`${who} is there`);
          if (known) spans.push(who);
          known = true;
          store.setOwner(who);
          if (dice.chance(0.6)) {
            hears(spans.length - 1);
            mirror.invalidateAccount();
          }
        },
      ],
      [
        3,
        () => {
          const panel = dice.pick(PANELS);
          // Rust goes on above the revisions the former one had; the stand-in begins at one again, which
          // a page that missed a batch would take for something old.
          const drawn = mirror.store.getState().surfaces[panel];
          if (drawn?.resyncing || drawn?.revision !== store.agent.peek(panel)?.revision) return;
          steps.push(`${panel} is another document`);
          const missed = dice.chance(0.5);
          if (missed) store.dropNextBatch();
          store.agent.remove(panel);
          seedDisk(panel);
          draw(panel);
          if (missed) reopen();
        },
      ],
    );
  }
  const total = turns.reduce((sum, [weight]) => sum + weight, 0);
  const step = () => {
    let at = dice.below(total);
    for (const [weight, take] of turns) {
      at -= weight;
      if (at < 0) {
        take();
        return;
      }
    }
  };

  for (const panel of PANELS) {
    draw(panel);
    seedDisk(panel);
  }
  let stop = mirror.start();
  for (let i = 0; i < STEPS; i += 1) {
    step();
    // In the very moment, and once some time has passed.
    checkScreens();
    await settle(dice.pick([0, 0, 1, 10, 200, 2_100]));
  }

  // Everything comes to rest: nobody locks any more, every field is there, and every answer comes.
  steps.push("rest");
  quiet = true;
  store.setLocked(false);
  if (!known) {
    known = true;
    store.setOwner("ana");
  }
  for (const panel of PANELS) draw(panel);
  await settle(6_000);
  // Once more, for a page whose question for a lost batch was lost as well.
  for (const panel of PANELS) draw(panel);
  if (kind !== "calm") {
    hears(spans.length - 1);
    mirror.invalidateAccount();
  }
  await settle(12_000);
  if (!(await mirror.flushTyped())) fail("the last flush did not keep everything");
  await Promise.all(flushed);
  check();
  const before = calls;
  await settle(60_000);
  if (calls !== before) fail("it does not come to rest");

  // Text may go, with another person or its panel, and never without a word.
  for (const [i, { panel, field, text, who, losses: before }] of words.entries()) {
    const later = words
      .slice(i + 1)
      .some((w) => w.panel === panel && w.field === field && (w.who === who || w.over === text));
    const free =
      text === "" || later || accepted.has(text) || (field === "pin" && everSecret.has(panel));
    if (!free && losses === before && !isKept(panel, `/draft/${field}`, text))
      fail(`${text} is gone from ${panel}, and nobody was told`);
  }

  for (const panel of PANELS) {
    const disk = { ...store.peekTyped(panel, person()) };
    // Rust takes a field that became secret from the disk itself; the stand-in does not.
    if (everSecret.has(panel)) delete disk["/draft/pin"];
    const seen = shown(panel);
    // The first person known may have saved over it: then it went to the kept states (D-125).
    const drawn = mirror.store.getState().surfaces[panel];
    if (drawn === undefined) fail(`${panel} is not on the page in the end`);
    if (drawn?.pendingActionId !== null) fail(`a button of ${panel} rests for good`);
    if (seen[MARK] === undefined && !isKept(panel, MARK, `${person()}@0#mark`))
      fail(`${panel} does not show in the end what is on the disk`);
    for (const [pointer, text] of Object.entries(disk)) {
      if (seen[pointer] !== text) fail(`${panel} does not show ${pointer} of the disk`);
    }
    if (kind === "wild") continue;
    const wanted: Record<string, string> = { [MARK]: "ana@0#mark" };
    for (const [field, text] of model.get(panel) ?? []) {
      const gone = accepted.has(text) || (field === "pin" && everSecret.has(panel));
      if (!gone) wanted[`/draft/${field}`] = text;
    }
    if (
      JSON.stringify(Object.entries(disk).sort()) !== JSON.stringify(Object.entries(wanted).sort())
    )
      fail(`${panel} has ${JSON.stringify(disk)} and not ${JSON.stringify(wanted)}`);
  }
  if (kind !== "wild" && losses > 0) fail("something was lost");
  mirror.dispose();
}

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

const only = env?.A2UI_SEED;
it.each(
  KINDS.filter((kind) => env?.A2UI_KIND === undefined || env.A2UI_KIND === kind),
)("keeps its promises in random sessions: %s", { timeout: 120_000 }, async (kind) => {
  const seeds = only === undefined ? Array.from({ length: SESSIONS }, (_, i) => i) : [Number(only)];
  for (const seed of seeds) await session(kind, seed);
  expect(seeds.length).toBeGreaterThan(0);
});
