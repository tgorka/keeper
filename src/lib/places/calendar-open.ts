/**
 * Which event the calendar's stone shows in place of its days (D-69): the calendar opens one, and so
 * does a recording that leads to its meeting. Of this window, and no more than a place to look at.
 */
import { createStore } from "zustand/vanilla";
import type { CalendarEventAt } from "@/lib/core/gen/operations";
import type { DriveAt } from "@/lib/meetings";

export interface EventHere {
  at: DriveAt;
  event: CalendarEventAt;
}

export const openedEventStore = createStore<{ of: EventHere | null }>(() => ({ of: null }));

export const openEvent = (of: EventHere | null): void => openedEventStore.setState({ of });
