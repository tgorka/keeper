/**
 * Create-room form (CV/AD-10, story 6.3): lets a person create a room with a
 * title, invite people and agents of that domain, and write an opening message
 * — working online or offline via pre-granted room ids.
 */
import { ShieldAlert } from "lucide-react";
import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { type CoreOutput, coreClient, isCoreError } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { cn } from "@/lib/utils";
import type { RoomTarget } from "./room-view";

type RoomActor = CoreOutput<"rooms.list">["actors"][number];

const NOT_E2EE =
  "This room is not end-to-end encrypted. Messages are stored in plaintext in this domain's database.";

export interface CreateRoomFormProps {
  /** Domains available on this device. */
  domains: readonly RoomTarget[];
  /** Optional initial domain. */
  initialTarget?: RoomTarget;
  /** Optional file entry ULID when starting a room for a file. */
  entryId?: string | null;
  /** Called once the room is created (locally or confirmed). */
  onCreated(target: RoomTarget, roomId: string, title: string): void;
  className?: string;
}

export function CreateRoomForm({
  domains,
  initialTarget,
  entryId = null,
  onCreated,
  className,
}: CreateRoomFormProps) {
  const [selectedIndex, setSelectedIndex] = useState(() => {
    if (!initialTarget) return 0;
    const idx = domains.findIndex(
      (d) => d.server === initialTarget.server && d.domain === initialTarget.domain,
    );
    return idx >= 0 ? idx : 0;
  });
  const target = domains[selectedIndex] ?? initialTarget ?? null;

  const [actors, setActors] = useState<RoomActor[]>([]);
  const [selfActorId, setSelfActorId] = useState<string>("");
  const [title, setTitle] = useState("");
  const [selectedInvites, setSelectedInvites] = useState<string[]>([]);
  const [openingMessage, setOpeningMessage] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const targetKey = target ? `${target.server}\u0000${target.domain}` : "";
  // biome-ignore lint/correctness/useExhaustiveDependencies: targetKey tracks server+domain.
  useEffect(() => {
    if (!target) return;
    let live = true;
    setSelectedInvites([]);
    void coreClient()
      .call("rooms.list", { target, include_archived: false })
      .then((res) => {
        if (!live) return;
        setActors(res.actors);
        setSelfActorId(res.selfActorId);
      })
      .catch(logFailure("rooms.create.loadActors"));
    return () => {
      live = false;
    };
  }, [targetKey]);

  const toggleInvite = (actorId: string) => {
    setSelectedInvites((prev) =>
      prev.includes(actorId) ? prev.filter((id) => id !== actorId) : [...prev, actorId],
    );
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!target || submitting) return;
    const trimmedTitle = title.trim();
    if (trimmedTitle === "") {
      setError("Enter a title for the room.");
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      const opening = openingMessage.trim() === "" ? null : openingMessage;
      const created = await coreClient().call("rooms.create", {
        target,
        title: trimmedTitle,
        entry_id: entryId,
        invite: selectedInvites,
        opening_message: opening,
        opening_mentions: [],
      });
      onCreated(target, created.roomId, trimmedTitle);
    } catch (raw: unknown) {
      const msg = isCoreError(raw)
        ? raw.message
        : raw instanceof Error
          ? raw.message
          : "keeper could not create this room.";
      setError(msg);
    } finally {
      setSubmitting(false);
    }
  };

  if (target === null) {
    return (
      <section className={cn("p-4 text-muted-foreground text-sm", className)}>
        <p>No synced domain is connected on this device yet.</p>
      </section>
    );
  }

  const inviteable = actors.filter((a) => a.actorId !== selfActorId);

  return (
    <form
      onSubmit={(e) => void handleSubmit(e)}
      className={cn("flex h-full min-h-0 flex-col gap-3 overflow-y-auto p-4 text-sm", className)}
      data-testid="create-room-form"
    >
      <div className="flex items-start gap-2 rounded-md border border-border bg-muted/40 p-2.5 text-xs">
        <ShieldAlert
          className="mt-0.5 size-4 shrink-0 text-amber-600 dark:text-amber-400"
          aria-hidden
        />
        <p>{NOT_E2EE}</p>
      </div>

      {domains.length > 1 && (
        <label className="flex flex-col gap-1">
          <span className="font-medium text-xs">Domain</span>
          <select
            aria-label="Domain"
            value={selectedIndex}
            onChange={(e) => setSelectedIndex(Number(e.target.value))}
            className="rounded-md border border-input bg-background px-2.5 py-1.5 text-sm"
          >
            {domains.map((d, idx) => (
              <option key={`${d.server}/${d.domain}`} value={idx}>
                {d.domain}
              </option>
            ))}
          </select>
        </label>
      )}

      <label className="flex flex-col gap-1">
        <span className="font-medium text-xs">Room title</span>
        <input
          type="text"
          aria-label="Room title"
          value={title}
          onChange={(e) => setTitle(e.target.value)}
          placeholder="e.g. Alpha planning"
          className="rounded-md border border-input bg-background px-2.5 py-1.5 text-sm"
        />
      </label>

      {inviteable.length > 0 && (
        <fieldset className="space-y-1.5">
          <legend className="font-medium text-xs">
            Invite people and agents in {target.domain}
          </legend>
          <div className="flex flex-wrap gap-1.5">
            {inviteable.map((actor) => {
              const checked = selectedInvites.includes(actor.actorId);
              return (
                <button
                  key={actor.actorId}
                  type="button"
                  aria-pressed={checked}
                  onClick={() => toggleInvite(actor.actorId)}
                  className={cn(
                    "rounded-full border px-2.5 py-1 text-xs transition-colors",
                    checked
                      ? "border-primary bg-primary/10 font-medium text-primary"
                      : "border-border text-muted-foreground hover:text-foreground",
                  )}
                >
                  {actor.displayName}
                  {actor.kind === "agent" ? " (agent)" : ""}
                </button>
              );
            })}
          </div>
        </fieldset>
      )}

      <label className="flex flex-col gap-1">
        <span className="font-medium text-xs">Opening message (optional, works offline)</span>
        <textarea
          aria-label="Opening message"
          rows={3}
          value={openingMessage}
          onChange={(e) => setOpeningMessage(e.target.value)}
          placeholder="Write the first message…"
          className="rounded-md border border-input bg-background px-2.5 py-1.5 text-sm"
        />
      </label>

      {error !== null && (
        <p role="alert" className="text-destructive text-xs">
          {error}
        </p>
      )}

      <div>
        <Button type="submit" disabled={submitting || title.trim() === ""}>
          {submitting ? "Creating…" : "Create room"}
        </Button>
      </div>
    </form>
  );
}
