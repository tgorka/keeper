/**
 * A page through everything at once (KB/AD-9, KB/AD-11; INV-1): two devices with two windows each write, erase and
 * type on it while windows are closed and killed, apps end, connections go and come back, answers are lost and disks are
 * slow. Whatever a window said was saved, there or here, is on the drive at the end, once.
 *
 * Every run is its seed: a failure is found again by it.
 */
import { afterEach, expect, it, vi } from "vitest";
import { parsePage } from "../format";
import { randomFrom } from "../page-model-harness";
import { band, page, pid, stroke, words } from "./page-fixture";
import { type OpenedPage, TIMES } from "./page-session";
import { Device, pass, type Window, write } from "./windows";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const FOLDER = "wiki/notebooks/Work";
const RUNS = 40;
const STEPS = 60;

interface Seat {
  readonly device: Device;
  window: Window | null;
  session: OpenedPage | null;
  /** What was done here since somebody last said that all is safe. */
  open: Act[];
  /** Strokes made here of which nobody said yet that the others have them. */
  mine: string[];
}
interface Act {
  readonly what: "stroke" | "word" | "erase";
  readonly id: string;
}

afterEach(() => {
  vi.useRealTimers();
});

/** A word of its own for every number. Not `w1` and `w11`: the live text is merged by letters, which cuts such as these up. */
const wordOf = (n: number): string => {
  const [consonants, vowels] = ["bcdfghjklmnpqrstvwxz", "aeiou"];
  const [at, turn] = [n % 20, Math.floor(n / 20)];
  const letters = [at, (at * 7 + 3) % 20, (at * 3 + turn) % 20].map((one) => consonants[one]);
  return `${letters[0]}${vowels[n % 5]}${letters[1]}${vowels[turn % 5]}${letters[2]}`;
};

const wordsOf = (text: string): string[] => {
  const box = parsePage(text).elements.get(pid("t1"));
  return box?.type === "text" ? box.html.split(/\s+/) : [];
};

async function run(seed: number): Promise<void> {
  vi.useFakeTimers();
  const random = randomFrom(seed);
  const chance = (of: number) => random() < of;
  const pick = <T>(all: readonly T[]): T => all[Math.floor(random() * all.length)];
  const log: string[] = [];

  const one = new Device();
  for (const at of ["wiki", "wiki/notebooks", FOLDER]) one.drive.folders.add(at);
  one.drive.file(
    "p1",
    `${FOLDER}/One.page.html`,
    page([band("b1", stroke("s1"), words("t1", "red")), band("b2")]),
  );
  const devices = [one, one.twin()];
  const { files } = one.drive;
  const knowsLive = chance(0.75);
  const small = chance(0.3);
  for (const { drive } of devices) {
    drive.knowsLive = knowsLive;
    // Every third run with a core from before, which cannot say which acts its text holds.
    drive.knowsHolds = seed % 3 !== 0;
    if (small) drive.liveMax = page([]).length + 900;
  }
  const seats: Seat[] = devices.flatMap((device) =>
    [0, 1].map(() => ({ device, window: null, session: null, open: [], mine: [] })),
  );
  const strokes = new Set<string>();
  const typed = new Set<string>();
  const erased = new Set<string>();
  /** Erased by somebody, whether they were told that it is saved or not: it may be gone. */
  const tried = new Set<string>();
  /** Strokes whose writer heard that they are with the others. */
  const there = new Set<string>();
  /** Erased while somebody who could not hear it had it still to bring: see {@link mayComeBack}. */
  const back = new Set<string>();
  let made = 0;

  /** Somebody read on the lamp that it is safe: from here on it has to be. */
  const heard = (seat: Seat) => {
    const state = seat.session?.state;
    if (state?.save === "saved") for (const id of seat.mine.splice(0)) there.add(pid(id));
    if (state === undefined || (state.save !== "saved" && state.save !== "offline")) return;
    for (const { what, id } of seat.open.splice(0)) {
      if (what === "stroke") strokes.add(id);
      else if (what === "word") typed.add(id);
      else erased.add(id);
    }
  };
  const openIn = async (window: Window): Promise<OpenedPage | null> => {
    let session: OpenedPage | null | undefined;
    window.open().then(
      (opened) => {
        session = opened;
      },
      (error: unknown) => {
        log.push(`not open: ${String(error)}`);
        session = null;
      },
    );
    // A slow disk takes its time, and the clock is ours.
    while (session === undefined) await pass(10);
    return session;
  };
  const sit = async (seat: Seat) => {
    seat.window = await seat.device.window();
    const { window } = seat;
    const session = await openIn(window);
    if (seat.window !== window) return;
    seat.session = session;
    session?.subscribe(() => {
      if (seat.session === session) heard(seat);
    });
  };
  const leave = (seat: Seat) => {
    seat.open = [];
    seat.mine = [];
    seat.session = null;
    seat.window = null;
  };
  const steps: Record<string, (seat: Seat) => Promise<void> | void> = {
    stroke: ({ session, open, mine }) => {
      if (session === null) return;
      made += 1;
      const id = `m${made}x`;
      if (write(session, id, pick(["b1", "b2"])).length > 0) {
        open.push({ what: "stroke", id });
        mine.push(id);
      }
    },
    word: ({ session, open }) => {
      const box = session?.model.doc.elements.get(pid("t1"));
      if (session === null || box?.type !== "text") return;
      made += 1;
      const id = wordOf(made);
      const all = box.html.split(" ");
      all.splice(1 + Math.floor(random() * all.length), 0, id);
      session.model.apply({ kind: "text", id: box.id, html: all.join(" ") });
      open.push({ what: "word", id });
    },
    erase: ({ session, open, device }) => {
      const mine = [...(session?.model.doc.elements.keys() ?? [])].filter((id) => /^m\d/.test(id));
      if (session === null || mine.length === 0) return;
      const id = pick(mine);
      if (session.model.apply({ kind: "remove", ids: [id] }).length > 0) {
        // Of one whose writer never heard that it arrived nobody can tell later whether it was erased or never came: its
        // journal draws it again, since a stroke too many is erased and one too few is gone.
        if (there.has(id)) open.push({ what: "erase", id });
        // On a page that has grown over the live limit nobody live hears of it, and the file never had the stroke.
        if (knowsLive && session.model.text.length > device.drive.liveMax) back.add(id);
        tried.add(id);
      }
    },
    wait: () => pass(Math.floor(random() ** 3 * 20_000)).then(() => {}),
    moment: () => pass(Math.floor(random() * 40)).then(() => {}),
    offline: ({ device }) => {
      device.drive.offline = true;
      device.drive.follow("p1");
    },
    back: ({ device }) => device.drive.back(),
    slow: ({ device }) => {
      device.disk.slowMs = pick([0, 5, 50, 400]);
    },
    lag: ({ device }) => {
      // Where the live text ran ahead of the file, a copy that is behind cannot tell a stroke that is not saved
      // yet from one that was erased since: it stays.
      if (knowsLive) return;
      device.drive.lagging = !device.drive.lagging;
      if (!device.drive.lagging) device.drive.replicate();
    },
    lost: ({ device }) => {
      let left = 1 + Math.floor(random() * 3);
      device.drive.onAnswer = (operation) => {
        if (!/put|live_edit|checkpoint/.test(operation)) return;
        left -= 1;
        if (left <= 0) device.drive.onAnswer = null;
        throw { code: "UNAVAILABLE", reason: "unanswered", message: "", retryable: true };
      };
    },
    outbox: ({ device }) => {
      device.drive.outboxLag = Math.floor(random() * 4);
    },
    checkpoint: ({ device }) => {
      try {
        device.drive.checkpoint("p1");
      } catch (error: unknown) {
        log.push(`not saved: ${JSON.stringify(error)}`);
      }
    },
    close: async (seat) => {
      const { session, window } = seat;
      if (session === null || window === null) return;
      heard(seat);
      const left = session.close();
      await pass(5_000);
      await Promise.race([left, pass(1)]);
      // The window stays: what it could store nowhere it still has. Then it ends.
      window.kill();
      leave(seat);
    },
    kill: (seat) => {
      seat.window?.kill();
      leave(seat);
    },
    end: ({ device }) => {
      device.kill();
      for (const seat of seats) if (seat.device === device) leave(seat);
    },
  };
  /**
   * What a window that is no more, or hears nothing, has in its journal or on a page that ran ahead of the file: from there
   * a stroke that somebody erased meanwhile looks like one that never arrived, and it is drawn again.
   */
  const mayComeBack = () => {
    for (const { disk, locks, drive } of devices) {
      for (const { head, text, acts } of disk.kept) {
        if (locks.lives(head.writer) && !drive.offline) continue;
        const has = new Set<string>();
        for (const { act } of acts) {
          for (const { id, after } of act.elements) {
            if (after === null) has.delete(id);
            else has.add(id);
          }
        }
        for (const id of tried) {
          if (id in head.erased || id in (text?.erased ?? {})) continue;
          if (has.has(id) || (text?.ahead === true && text.text.includes(id))) back.add(id);
        }
      }
    }
  };
  /** The same for a window on a live text that the server does not get to the file any more: it hears nothing either. */
  const besideTheFile = () => {
    const [row, file] = [one.drive.live.get("p1"), files.get("p1")];
    if (row === undefined || file === undefined || row.base.revision === file.revision) return;
    for (const { session } of seats) {
      if (session?.state.live !== true) continue;
      for (const id of tried) {
        if (session.model.doc.elements.has(id) && !file.text.includes(id)) back.add(id);
      }
    }
  };
  const often = [
    ...Array<string>(10).fill("stroke"),
    ...Array<string>(6).fill("word"),
    ...Array<string>(3).fill("erase"),
    ...Array<string>(8).fill("wait"),
    ...Array<string>(6).fill("moment"),
    ..."offline back back slow lag lost outbox checkpoint close kill kill end".split(" "),
  ];
  for (let step = 0; step < STEPS; step += 1) {
    const at = Math.floor(random() * seats.length);
    const seat = seats[at];
    const name = pick(often);
    if (seat.window === null) {
      if (chance(0.6)) await sit(seat);
      continue;
    }
    log.push(`${at}:${name}`);
    await steps[name](seat);
    mayComeBack();
    besideTheFile();
  }

  // Everything ends, then both devices are there, well and connected, for as long as it takes.
  for (const device of devices) {
    device.kill();
    device.disk.slowMs = 0;
    device.drive.lagging = false;
    device.drive.onAnswer = null;
    device.drive.outboxLag = 0;
    device.drive.back();
  }
  // One after another: two windows that are made at once would be one.
  mayComeBack();
  const last: OpenedPage[] = [];
  for (const device of devices) {
    const session = await openIn(await device.window());
    if (session === null) throw new Error(`not open at the end, seed ${seed}`);
    last.push(session);
  }
  await pass(TIMES.look * 4);
  steps.checkpoint(seats[0]);
  await pass(TIMES.look * 2);
  for (const session of last) void session.close();
  await pass(5_000);

  for (const { drive } of devices) if (drive.failures.length > 0) throw drive.failures[0];
  const text = files.get("p1")?.text ?? "";
  const { elements } = parsePage(text);
  const said = wordsOf(text);
  const why = `seed ${seed}: ${log.join(" ")}`;
  for (const id of strokes) {
    if (!tried.has(pid(id))) expect(elements.has(pid(id)), `${id} is lost, ${why}`).toBe(true);
  }
  for (const id of typed) {
    expect(
      said.filter((word) => word === id),
      `${id}, ${why}`,
    ).toHaveLength(1);
  }
  for (const id of erased)
    if (!back.has(id)) expect(elements.has(id), `${id} came back, ${why}`).toBe(false);
  for (const id of elements.keys()) {
    expect(text.split(` id="${id}"`).length, `${id} stands twice, ${why}`).toBe(2);
  }
  for (const [at, device] of devices.entries()) {
    expect(last[at].model.text, `device ${at} shows something else, ${why}`).toBe(text);
    expect(device.disk.work, `left on device ${at}, ${why}`).toBe(0);
  }
}

const seeds = process.env.KB_SEED?.split(",").map(Number);
/** Each of these found a fault once. */
const HARD = [
  75, 331, 387, 416, 492, 549, 629, 641, 1098, 2053, 3066, 5075, 5099, 332, 1151, 1279, 1571,
];
it.each(seeds ?? [...Array.from({ length: RUNS }, (_, at) => at + 1), ...HARD])(
  "seed %i: what was said to be safe is there, once",
  run,
);
