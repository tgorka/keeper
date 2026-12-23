/**
 * The meeting under a recording in the list of them (D-69, E10-REQ-14, E10-REQ-15): the event it is of,
 * with the way to it and *Not this meeting* where nobody but keeper said so, or the events it could be
 * of, for a person to say which.
 */
import type { PlaceRow } from "@/components/graph-journey/places/contract";
import type { CalendarMeetingVm } from "@/lib/core/gen/operations";
import { nodeLink } from "@/lib/links/keeper-link";
import type { RecordingOf } from "@/lib/meetings";
import { openEvent } from "./calendar-open";

/** The most events a recording is asked about: more say that nobody knows. */
const ASKED = 3;

export interface MeetingGo {
  /** A sentence is a refusal. */
  tie(of: RecordingOf, meeting: CalendarMeetingVm): Promise<string | null>;
  untie(of: RecordingOf, edge: string): Promise<string | null>;
}

/** What stands under the recording `of`. */
export function meetingRows(of: RecordingOf, go: MeetingGo): PlaceRow[] {
  const { at, entry, meeting = null, offered } = of;
  const row = (one: CalendarMeetingVm, says: string, parts: Partial<PlaceRow>): PlaceRow => ({
    // The relation is in it, so that another one is another row.
    id: `meeting:${at.domain}/${entry}/${one.edge ?? `${one.at?.folder}/${one.at?.id}`}`,
    title: one.title,
    detail: says,
    icon: "clock",
    inset: true,
    drive: at,
    target:
      one.at != null
        ? {
            to: "place",
            id: "calendar",
            own: true,
            first: () => one.at != null && openEvent({ at, event: one.at }),
          }
        : one.node != null
          ? // The calendar has it no more: its node is what is left of it.
            { to: "node", link: nodeLink(at.domain, one.node) }
          : undefined,
    ...parts,
  });
  if (meeting !== null) {
    const { when, by_time, waiting, edge } = meeting;
    // That nobody but keeper said so comes first: a narrow stone cuts the end off.
    const says = [
      by_time ? "Its meeting by time" : "Its meeting",
      waiting ? "waiting to sync" : null,
      when,
    ];
    return [
      row(meeting, says.filter((part) => part != null).join(", "), {
        acts:
          by_time && edge != null
            ? [
                {
                  id: "untie",
                  label: "Not this meeting",
                  icon: "conflict",
                  off: waiting ? "This is not on the server yet: wait for it to sync." : null,
                  run: () => go.untie(of, edge),
                },
              ]
            : [],
      }),
    ];
  }
  return offered.slice(0, ASKED).map((one) =>
    row(one, `This meeting? ${one.when ?? ""}`.trim(), {
      acts: [{ id: "tie", label: "This meeting", icon: "check", run: () => go.tie(of, one) }],
    }),
  );
}
