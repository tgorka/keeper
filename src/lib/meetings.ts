/**
 * Which meeting a recording is of (D-69): what each drive's calendar and graph say, asked a drive at a
 * time and joined here. {@link readMeetings} changes nothing, so whatever only shows a recording may ask
 * (E03-REQ-07); {@link tieByTime} has the recordings that are new to this device tied. The rule for that,
 * and every word of a day or a clock, is Rust's (`keeper-calendar`).
 */
import { coreClient, isCoreError } from "@/lib/core";
import type {
  CalendarEventAt,
  CalendarRecordingVm,
  CalendarTieVm,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { syncErrorMessage } from "@/lib/stores/sync";

/** A drive, as the operations name it. */
export interface DriveAt {
  domain: string;
  server: string;
}

/** A recording with its meeting, or with those it could be of, and the drive all of it is in. */
export interface RecordingOf extends CalendarRecordingVm {
  at: DriveAt;
}

/** What is tied to an event: the entry of a recording's folder, or a node. */
export type What = { entry: string } | { node: string };

const log = logFailure("calendar.meetings");

/** What `ask` answers of each drive here, or of `only` these; one that gives no answer leaves the others theirs. */
async function ofDrives<T>(
  ask: (at: DriveAt) => Promise<T>,
  only?: ReadonlySet<string>,
): Promise<T[]> {
  const { domains } = await coreClient().call("app.domains", {});
  const asked = domains
    .filter(({ domain }) => only === undefined || only.has(domain))
    .map(async ({ domain, server }): Promise<T[]> => {
      try {
        return [await ask({ domain, server })];
      } catch (raw) {
        // A keeper without calendars, as on a phone, has no meetings: that is no failure.
        if (!isCoreError(raw) || raw.code !== "NOT_FOUND") log(raw);
        return [];
      }
    });
  return (await Promise.all(asked)).flat();
}

/** What one drive answers: its recordings that are of a meeting or could be of one. */
export interface DriveMeetings {
  at: DriveAt;
  recordings: RecordingOf[];
}

/** What each of `only` these domains, or of all, answers; one that gives no answer is left out. */
export const readMeetings = (only?: ReadonlySet<string>): Promise<DriveMeetings[]> =>
  ofDrives(async (at) => {
    const { recordings } = await coreClient().call("calendar.meetings", { target: at });
    return { at, recordings: recordings.map((one) => ({ ...one, at })) };
  }, only);

type Look = (domain: string) => unknown;
/** Who shows what is tied in this window. */
const showing = new Set<Look>();

/** Have `look` called whenever the ties of a domain are others now, until it is stopped. */
export function onTied(look: Look): () => void {
  showing.add(look);
  return () => void showing.delete(look);
}
/** Whoever shows them has read them again when this is done. */
const tell = (domain: string) => Promise.allSettled([...showing].map((look) => look(domain)));

/**
 * Have the recordings that are new to this device tied to the one event each fits by time. It may change
 * the graph, so nothing that is only drawn, read or refreshed calls it (E03-REQ-07).
 */
export async function tieByTime(): Promise<void> {
  await ofDrives(async (at) => {
    const { tied, left } = await coreClient().call("calendar.tie_by_time", { target: at });
    if (tied + left > 0) await tell(at.domain);
  });
}

/** `answer`'s refusal as one sentence, or `null` when it is done or kept in `domain`. */
async function refusal(
  domain: string,
  answer: Promise<CalendarTieVm>,
  fallback: string,
): Promise<string | null> {
  try {
    const { ok, sentence } = await answer;
    if (ok) await tell(domain);
    return ok ? null : sentence;
  } catch (raw) {
    log(raw);
    return syncErrorMessage(raw, fallback);
  }
}

export const tieTo = (at: DriveAt, event: CalendarEventAt, what: What): Promise<string | null> =>
  refusal(
    at.domain,
    coreClient().call("calendar.tie", { target: at, event, ...what }),
    "keeper could not tie them.",
  );

export const untie = (at: DriveAt, edge: string): Promise<string | null> =>
  refusal(
    at.domain,
    coreClient().call("calendar.untie", { target: at, edge }),
    "keeper could not take this away.",
  );
