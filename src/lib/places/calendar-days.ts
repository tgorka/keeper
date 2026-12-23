/**
 * The days of every drive's calendars, joined in this window (D-62): each drive is asked by itself
 * and none is told of another. Rust put every event on its day, says what today is and which days
 * one can go to; nothing here computes a date.
 */
import { coreClient } from "@/lib/core";
import type {
  CalendarDaysInput,
  CalendarDaysVm,
  CalendarDayVm,
  CalendarEventVm,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { syncErrorMessage } from "@/lib/stores/sync";

/** A drive, as the operations name it. */
export interface DriveAt {
  domain: string;
  server: string;
}

/** What to ask for: days Rust named, or the span today is in. */
export type Asked = Omit<CalendarDaysInput, "target">;

/** One drive's answer, or why it gave none. */
export type DriveDays =
  | { at: DriveAt; days: CalendarDaysVm; failed: null }
  | { at: DriveAt; days: null; failed: string };

/** Ask every drive on this device for the same days, each for its own. */
export async function askDrives(asked: Asked): Promise<DriveDays[]> {
  const { domains } = await coreClient().call("app.domains", {});
  return Promise.all(
    domains.map(async ({ domain, server }): Promise<DriveDays> => {
      const at = { domain, server };
      try {
        const days = await coreClient().call("calendar.days", { target: at, ...asked });
        return { at, days, failed: null };
      } catch (raw) {
        logFailure("places.calendar")(raw);
        return { at, days: null, failed: syncErrorMessage(raw, "They could not be read.") };
      }
    }),
  );
}

/** A calendar within its drive: its folder and its id. */
export const calendarKey = (folder: string, id: string): string => `${folder}/${id}`;

export interface JoinedEvent extends CalendarEventVm {
  at: DriveAt;
  /** The calendar's title, where its drive has several. */
  of: string | null;
}

export interface JoinedDay extends Omit<CalendarDayVm, "events"> {
  events: JoinedEvent[];
}

const byTime = (a: JoinedEvent, b: JoinedEvent) =>
  Number(b.all_day) - Number(a.all_day) || a.at_ms - b.at_ms || a.title.localeCompare(b.title);

/** The days of all the drives that answered, in order, each with the events of every drive. */
export function joinDays(drives: readonly DriveDays[]): JoinedDay[] {
  const joined = new Map<string, JoinedDay>();
  for (const { at, days } of drives) {
    // Two calendars of one drive may have one id: the folder is what tells them apart.
    const titles = new Map(days?.calendars.map((one) => [calendarKey(one.folder, one.id), one]));
    for (const { events, ...day } of days?.days ?? []) {
      const held = joined.get(day.date) ?? { ...day, events: [] };
      joined.set(day.date, held);
      for (const event of events) {
        const calendar = titles.get(calendarKey(event.folder, event.calendar));
        const of = titles.size > 1 ? (calendar?.title ?? null) : null;
        held.events.push({ ...event, at, of });
      }
    }
  }
  const days = [...joined.values()].sort((a, b) => (a.date < b.date ? -1 : 1));
  for (const { events } of days) events.sort(byTime);
  return days;
}
