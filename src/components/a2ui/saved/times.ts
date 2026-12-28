/** Times of saved states as the person's own settings write them. */

const clock = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" });
const day = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short" });
const dayOfYear = new Intl.DateTimeFormat(undefined, {
  day: "numeric",
  month: "short",
  year: "numeric",
});
const whole = new Intl.DateTimeFormat(undefined, { dateStyle: "long", timeStyle: "short" });

/** In a list: the day and the clock, the year where it is another. */
export function listTime(at: Date, now: Date = new Date()): string {
  const date = (at.getFullYear() === now.getFullYear() ? day : dayOfYear).format(at);
  return `${date} · ${clock.format(at)}`;
}

/** In full: over an open state, and for a screen reader. */
export const fullTime = (at: Date): string => whole.format(at);

/** The clock alone, for what is told apart by it. */
export const clockTime = (at: Date): string => clock.format(at);
