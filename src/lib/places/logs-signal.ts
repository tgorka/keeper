/**
 * Which logs the person's devices have, as the feed of Logs hears it (graph-modules E05 S5, D-94): when this
 * device last wrote its own, and who sent one into the person's own drive, and when. No line of a log is read
 * here. A drive that is not the person's own is never asked about, and keeper would refuse it.
 */
import type { Live } from "@/components/graph-journey/places/contract";
import { logFailure } from "@/lib/failure";
import { logsList } from "@/lib/ipc/client";
import type { LogsVm } from "@/lib/ipc/gen/LogsVm";
import { ownDrivesSignal } from "./devices-signal";
import { polled, shared } from "./signals";

export const LOGS_EVERY_MS = 30_000;
const NOT_READ = "Which logs there are could not be read.";

export interface DriveLogs {
  domain: string;
  /** What was read last, however old. */
  logs: LogsVm | null;
  /** Why the last question brought none. */
  failed: string | null;
  /** How old `logs` is, once a question brought no newer. */
  oldMs: number | null;
}

export interface LogsRead {
  /** The person's own drives; `null` while nobody knows which those are. */
  drives: readonly DriveLogs[] | null;
  failed: string | null;
  /** When this was said, so an age is told without a clock of its own. */
  nowMs: number;
}

const NO_LOGS: LogsRead = { drives: null, failed: null, nowMs: 0 };

let readLogs: (() => Promise<void>) | null = null;

/** Read them again now: a log that was sent a moment ago is on the stone at once. */
export async function readLogsAgain(): Promise<void> {
  await readLogs?.();
}

export const logsSignal: Live<LogsRead> = shared<LogsRead>(NO_LOGS, (say) => {
  const last = new Map<string, { logs: LogsVm; atMs: number }>();
  let turn = 0;

  const logsOf = async (domain: string): Promise<DriveLogs> => {
    try {
      const logs = await logsList(domain);
      last.set(domain, { logs, atMs: Date.now() });
      return { domain, logs, failed: null, oldMs: null };
    } catch (raw: unknown) {
      logFailure("places.logs")(raw);
      const held = last.get(domain);
      const oldMs = held === undefined ? null : Date.now() - held.atMs;
      return { domain, logs: held?.logs ?? null, failed: NOT_READ, oldMs };
    }
  };
  const ask = async () => {
    turn += 1;
    const mine = turn;
    const { value, failed } = ownDrivesSignal.get();
    const drives = value === null ? null : await Promise.all(value.map(logsOf));
    if (mine === turn) say({ drives, failed, nowMs: Date.now() });
  };
  readLogs = ask;
  const leave = ownDrivesSignal.subscribe(() => void ask());
  const stop = polled(["logs", "activity"], LOGS_EVERY_MS, ask, () => {}, true);
  return () => {
    stop();
    leave();
    readLogs = null;
  };
});
