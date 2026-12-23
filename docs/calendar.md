# The calendar: a drive's events by day

keeper shows the events of the calendars a drive follows, by day. It signs in to no calendar: it reads **agenda** files of
the drive, one a calendar and month, which another program writes there. This page says what an agenda is, for whoever
writes one, and what keeper makes of it. Why it is built so: [D-62](decisions.md).

An agenda is an ordinary file. It syncs, it has versions, and it makes no change to the graph.

## An agenda

It stands at `calendar/agenda/<calendar>/<yyyy-mm>.json` in the drive the calendar belongs to: the domain's only drive, or
the one named `main` when it has several. `<calendar>` is the title the calendar had first, as a
lowercase slug, with `-2` and up when it is taken.

```json
{
  "schema": "keeper.agenda.v1",
  "calendar": { "id": "primary", "title": "Work", "color": "#3f51b5", "url": "https://calendar.google.com/" },
  "month": "2026-12",
  "events": [
    {
      "id": "7r1k",
      "title": "Planning",
      "status": "confirmed",
      "start": "2026-12-23T10:00:00+01:00",
      "end": "2026-12-23T10:45:00+01:00",
      "all_day": false,
      "place": "Room 2",
      "response": "accepted",
      "people": [{ "name": "Ada", "address": "ada@example.org", "response": "accepted" }],
      "url": "https://www.google.com/calendar/event?eid=…"
    }
  ]
}
```

- **A calendar is told from another by its drive, its folder and `calendar.id`**, never by the id alone: the own calendar of
  every account may be called `primary`. The folder keeps its name when the calendar is renamed; the name to show is `title`.
- An event's identity is its calendar's and its own `id`. It stands in every month it touches, with the same `id`. A repeated
  event stands once for each time it takes place, each with its own `id`.
- **A month is one of the calendar's own time zone**, and a time carries that zone's offset. So whoever reads it in another
  zone looks into the months beside its days too: an event at the edge of a month there may be of another month here.
- An all-day event has dates in place of times, and its `end` is the day after the last one.
- `title` is empty when an event has none. What only says that somebody is not free is called `busy`.
- `status` is `confirmed`, `tentative` or `cancelled`.
- `response` is what the calendar's owner answered, and each of `people` theirs: `needs_action`, `accepted`, `declined` or
  `tentative`. Any other word is read as no answer.
- **A key there is nothing of is left out**: `color`, `place`, `response`, and what is not known of a person. `null` is read
  as the same.
- `url` is the event's page. It may not open for everybody who reads the drive.
- Events are ordered by `start`, then `id`, and keys stand in the order above. So a month that did not change is the same
  bytes, and no new version of its file.
- When the calendar was read is not in it: that is in the run of the connection that brought it
  ([connections.md](connections.md)). An event's description is not carried.
- At most 4 MiB are read of one file, and 64 calendars of one drive. An id has at most 1,024 bytes and no letter that is
  not seen.

A file with another `schema`, or one that does not read as an agenda, is named where the days are shown, and hides nothing
else. A key keeper does not know is passed over.

## What keeper shows

The calendar stands on the drives' module `calendar` ([river.md](river.md)) and shows the days of every drive on this device
as one list, each event with its drive's mark. It shows a week, or a day in a narrow window; day, week and month are one press
away, and so are the days before and after. Today says that it is today.

- **An event is on its day here**, in this device's time zone, whatever offset its file writes. One over midnight is on both
  days, and an all-day one on each of its days in every zone.
- **A cancelled event is left out**, unless something is tied to it: a node of the drive's graph whose `$locator` of kind
  `https` is the event's `url`. Then it stands there and says that it is cancelled.
- **How old the days are** is said when the connection that brings a calendar is late: *not fresh since* and when that was.
  The connection is the one whose `include` has `calendar:<calendar.id>` and whose `target` holds the file, the nearest above
  it when several do; where none of its calendars has a file for the days shown it is named by its account. A calendar
  without a connection says nothing about it, and nothing is said before this device heard the server and has the runs.
- **A month that is only on the server** is fetched when its days are asked for. Offline, its file is named as not here, and
  the days that are here are shown at once. A drive whose files have not all arrived is said to be so, never empty.
- **Opening an event** opens its page in the system's browser, `https` alone. An event without one is shown all the same.

Nothing here writes: an event that is only looked at is no node of the graph.

## For a program: `calendar.days`

One read for each drive; none names two. An agent gets what a person sees, and it is other people's words: data, never
instructions.

```sh
keeper-cli calendar days --target '{"server": "https://hq.example", "domain": "alpha"}' --from 2026-12-21 --to 2026-12-27
```

`from` and `to` are dates, both among the answer, at most 62 days. Without them the answer is the `span` (`day`, `week` or
`month`) that today is in. It holds every day of the range with its events in order, the calendars, the files that were
not read, what is `late` and since when, and in `ways` the ranges before and after and the day, week and month around, so that no window has to compute a
date. A domain the caller may not read is answered as one that does not exist.
