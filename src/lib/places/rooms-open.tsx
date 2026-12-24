/**
 * A room (or New room form) opened over the river map (`node/open/v1`,
 * story 6.3, CV/AD-10). Loaded lazily by `pressedFill` on click.
 */
import { useEffect, useState } from "react";
import { CreateRoomForm } from "@/components/rooms/create-room-form";
import { type RoomTarget, RoomView } from "@/components/rooms/room-view";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { openKeeperLink } from "@/lib/links/open-link";
import type { RoomOpenPayload } from "./rooms";

function parsePayload(raw: string | undefined): RoomOpenPayload | null {
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw) as Partial<RoomOpenPayload>;
    if (
      (parsed.kind === "room" || parsed.kind === "new") &&
      typeof parsed.server === "string" &&
      typeof parsed.domain === "string"
    ) {
      return {
        kind: parsed.kind,
        server: parsed.server,
        domain: parsed.domain,
        roomId: typeof parsed.roomId === "string" ? parsed.roomId : undefined,
      };
    }
  } catch {
    return null;
  }
  return null;
}

export function RoomsOpen({ opened }: NodeSlotProps) {
  const initial = parsePayload(opened?.id);
  const [activeRoom, setActiveRoom] = useState<{ target: RoomTarget; roomId: string } | null>(() =>
    initial?.kind === "room" && initial.roomId
      ? { target: { server: initial.server, domain: initial.domain }, roomId: initial.roomId }
      : null,
  );
  const [domains, setDomains] = useState<RoomTarget[]>(() =>
    initial ? [{ server: initial.server, domain: initial.domain }] : [],
  );

  useEffect(() => {
    if (activeRoom !== null) return;
    let live = true;
    void coreClient()
      .call("app.domains", {})
      .then(({ domains: held }) => {
        if (live && held.length > 0) setDomains(held);
      })
      .catch(logFailure("places.rooms.open.domains"));
    return () => {
      live = false;
    };
  }, [activeRoom]);

  if (activeRoom !== null) {
    return (
      <RoomView
        target={activeRoom.target}
        roomId={activeRoom.roomId}
        onOpenFile={(link) => void openKeeperLink(link)}
        className="h-full"
      />
    );
  }

  return (
    <CreateRoomForm
      domains={domains}
      initialTarget={initial ? { server: initial.server, domain: initial.domain } : undefined}
      onCreated={(target, roomId) => setActiveRoom({ target, roomId })}
    />
  );
}
