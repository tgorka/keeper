/**
 * Rooms place on the river map (CV/AD-10, story 6.3).
 *
 * Loaded lazily via `laterFeed` (`AFTER_MAP`) so only `ROOMS_SIGN` sits in the
 * map's first chunk (`check:journey-chunks`).
 */
import { useEffect, useRef, useState } from "react";
import type { PlaceReading, PlaceRow, PlaceVm } from "@/components/graph-journey/places/contract";
import { type CoreOutput, type CoreWatch, coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { ROOMS_SIGN } from "./later";
import { publishPlace } from "./published";
import { useSeen } from "./views-here";

type RoomSummary = CoreOutput<"rooms.list">["rooms"][number];

interface DomainTarget {
  server: string;
  domain: string;
}

interface DomainRooms {
  target: DomainTarget;
  rooms: RoomSummary[];
}

export interface RoomOpenPayload {
  kind: "room" | "new";
  server: string;
  domain: string;
  roomId?: string;
}

export function encodeRoomOpen(payload: RoomOpenPayload): string {
  return JSON.stringify(payload);
}

const ID = ROOMS_SIGN.id;

export function roomsPlaceVm(domains: readonly DomainRooms[], loading: boolean): PlaceVm | null {
  if (!loading && domains.length === 0) return null;

  const allRooms = domains.flatMap(({ target, rooms }) => rooms.map((room) => ({ target, room })));
  allRooms.sort(
    (a, b) => b.room.lastActivityMs - a.room.lastActivityMs || b.room.id.localeCompare(a.room.id),
  );

  const unreadCount = allRooms.filter(({ room }) => room.unread && !room.archived).length;
  const activeCount = allRooms.filter(({ room }) => !room.archived).length;

  const reading: PlaceReading = loading
    ? { tone: "quiet", text: "Checking", icon: ROOMS_SIGN.icon, unknown: "yet" }
    : unreadCount > 0
      ? {
          tone: "fresh",
          text: `${unreadCount} unread`,
          icon: ROOMS_SIGN.icon,
          onlyFresh: true,
        }
      : activeCount > 0
        ? {
            tone: "quiet",
            text: `${activeCount} ${activeCount === 1 ? "room" : "rooms"}`,
            icon: ROOMS_SIGN.icon,
          }
        : { tone: "quiet", text: "No rooms", icon: ROOMS_SIGN.icon };

  const firstDomain = domains[0]?.target;
  const rows: PlaceRow[] = [];

  if (firstDomain) {
    rows.push({
      id: "rooms:new",
      title: "New room",
      detail: "Start a room with people and agents of a domain",
      icon: "plus",
      target: {
        to: "open",
        what: {
          module: ID,
          id: encodeRoomOpen({
            kind: "new",
            server: firstDomain.server,
            domain: firstDomain.domain,
          }),
          title: "New room",
        },
      },
    });
  }

  for (const { target, room } of allRooms) {
    const parts: string[] = [];
    if (room.archived) parts.push("Archived");
    if (room.waiting) parts.push("Waiting to sync");
    parts.push(`${room.memberCount} ${room.memberCount === 1 ? "member" : "members"}`);
    if (room.presentCount > 0) parts.push(`${room.presentCount} here now`);
    if (room.fileLink != null) {
      parts.push(room.fileLink.name ? `File: ${room.fileLink.name}` : "Linked file (no access)");
    }
    rows.push({
      id: `room:${target.domain}/${room.id}`,
      title: room.title,
      detail: parts.join(" · "),
      icon: "mail",
      drive: { domain: target.domain, server: target.server },
      atMs: room.lastActivityMs,
      fresh: room.unread && !room.archived,
      tone: room.refusalSentence ? "warn" : room.unread && !room.archived ? "fresh" : undefined,
      target: {
        to: "open",
        what: {
          module: ID,
          id: encodeRoomOpen({
            kind: "room",
            server: target.server,
            domain: target.domain,
            roomId: room.id,
          }),
          title: room.title,
        },
      },
    });
  }

  return {
    ...ROOMS_SIGN,
    folders: [],
    reading,
    face: {
      lead: "Domain rooms for people and agents (not end-to-end encrypted).",
      acts: [],
      rows,
      empty: loading ? "Reading rooms…" : "No rooms yet.",
      links: [],
      note: "Rooms stay inside their own domain.",
    },
    ties: [],
  };
}

export function RoomsPlace() {
  const seen = useSeen(ID);
  const [domains, setDomains] = useState<DomainRooms[]>([]);
  const [loading, setLoading] = useState(true);
  const loaded = useRef(false);

  useEffect(() => {
    if (!seen && loaded.current) return;
    let active = true;
    const watches: CoreWatch[] = [];

    const loadAll = async () => {
      try {
        const { domains: held } = await coreClient().call("app.domains", {});
        const results = await Promise.all(
          held.map(async (target) => {
            try {
              const res = await coreClient().call("rooms.list", {
                target,
                include_archived: true,
              });
              return { target, rooms: res.rooms };
            } catch {
              return { target, rooms: [] };
            }
          }),
        );
        if (!active) return;
        loaded.current = true;
        setDomains(results);
        setLoading(false);

        if (seen && watches.length === 0) {
          for (const target of held) {
            watches.push(
              coreClient().watch(
                "rooms.follow",
                { target },
                {
                  onEvent() {
                    if (active) void loadAll();
                  },
                },
              ),
            );
          }
        }
      } catch (raw: unknown) {
        logFailure("places.rooms.load")(raw);
        if (active) {
          loaded.current = true;
          setLoading(false);
        }
      }
    };

    void loadAll();
    return () => {
      active = false;
      for (const watch of watches) watch.stop();
    };
  }, [seen]);

  useEffect(() => {
    publishPlace(ID, roomsPlaceVm(domains, loading));
  }, [domains, loading]);

  useEffect(() => () => publishPlace(ID, null), []);

  return null;
}
