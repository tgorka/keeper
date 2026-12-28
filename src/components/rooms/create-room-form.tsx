/**
 * Create-room form (CV/AD-10, story 6.3): lets a person create a room with a
 * title, invite people and agents of that domain, and write an opening message
 * — working online or offline via pre-granted room ids.
 */
import { FileText, ShieldAlert } from "lucide-react";
import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { useKeptField } from "@/hooks/use-kept-field";
import { useUnkeptFile } from "@/lib/close-edits";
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
  /** Optional file display name when creating a room beside an open file (story 6.7). */
  fileName?: string | null;
  /** Optional initial title (defaults to `fileName` when set). */
  initialTitle?: string;
  /** Optional directory people known to read this file (never pre-selected). */
  proposedReaders?: readonly RoomActor[];
  /** Whether keeper knows that `proposedReaders` may read the file, or only that they are here. */
  readersKnown?: boolean;
  /** Optional cancel handler when embedded in a docked file workspace. */
  onCancel?: () => void;
  /** Called once the room is created (locally or confirmed). */
  onCreated(target: RoomTarget, roomId: string, title: string): void;
  className?: string;
}

export function CreateRoomForm({
  domains,
  initialTarget,
  entryId = null,
  fileName = null,
  initialTitle,
  proposedReaders,
  readersKnown = false,
  onCancel,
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
  const [untitled] = useState(() => initialTitle ?? fileName ?? "");
  const [title, setTitle] = useState(untitled);
  const [selectedInvites, setSelectedInvites] = useState<string[]>([]);
  const [openingMessage, setOpeningMessage] = useState("");
  const [titleKey, messageKey] = ["title", "message"].map((part) =>
    JSON.stringify(["new room", target?.server, target?.domain, entryId, part]),
  );
  // Blanks alone are nothing, as in `use-kept-field.ts`.
  useUnkeptFile(title !== untitled && (title + untitled).trim() !== "", titleKey, "room");
  useUnkeptFile(openingMessage.trim() !== "", messageKey, "room");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const where = `New room in ${target?.domain ?? "keeper"}`;
  const keptTitle = useKeptField(
    {
      of: titleKey,
      goesAlong: true,
      name: `${where}: title`,
      text: title,
      base: untitled,
    },
    setTitle,
  );
  const keptMessage = useKeptField(
    {
      of: messageKey,
      goesAlong: true,
      name: `${where}: opening message`,
      text: openingMessage,
    },
    setOpeningMessage,
  );
  const settle = () => {
    keptTitle.settle();
    keptMessage.settle();
  };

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
      settle();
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
  const proposedPeople: readonly RoomActor[] =
    proposedReaders !== undefined
      ? proposedReaders.filter((a) => a.actorId !== selfActorId)
      : inviteable.filter((a) => a.kind === "person");
  const inviteableAgents = inviteable.filter((a) => a.kind === "agent");
  const forFile = fileName !== null && fileName.trim() !== "";

  return (
    <form
      onSubmit={(e) => void handleSubmit(e)}
      className={cn("flex h-full min-h-0 flex-col gap-3 overflow-y-auto p-4 text-sm", className)}
      data-testid="create-room-form"
    >
      <div className="flex items-start gap-2 rounded-md border border-border bg-muted/40 p-2.5 text-xs">
        <ShieldAlert className="mt-0.5 size-4 shrink-0 text-bridge-degraded" aria-hidden />
        <p>{NOT_E2EE}</p>
      </div>

      {forFile && (
        <div
          className="flex items-center gap-1.5 rounded-md border border-border/70 bg-background px-2.5 py-1.5 text-xs"
          data-testid="create-room-file-context"
        >
          <FileText className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
          <span className="truncate">
            Linked to file: <strong className="font-medium text-foreground">{fileName}</strong>
          </span>
        </div>
      )}
      {forFile && (
        <p className="text-meta text-muted-foreground">
          Everybody in the room sees its title, also who may not read the file.
        </p>
      )}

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
          {...keptTitle.field}
          type="text"
          aria-label="Room title"
          value={title}
          onChange={(e) => setTitle(e.target.value)}
          placeholder="e.g. Alpha planning"
          className="rounded-md border border-input bg-background px-2.5 py-1.5 text-sm"
        />
      </label>

      {forFile ? (
        <>
          {proposedPeople.length > 0 && (
            <fieldset className="space-y-1.5">
              <legend className="font-medium text-xs">
                {readersKnown
                  ? `People in ${target.domain} who may read this file`
                  : `People in ${target.domain}`}
              </legend>
              <p className="text-meta text-muted-foreground">
                {readersKnown
                  ? "Choose who to invite. Nobody is invited unless you select them."
                  : "Keeper does not know who of them may read this file. Nobody is invited unless you select them."}
              </p>
              <div className="flex flex-wrap gap-1.5">
                {proposedPeople.map((actor) => {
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
                    </button>
                  );
                })}
              </div>
            </fieldset>
          )}
          {inviteableAgents.length > 0 && (
            <fieldset className="space-y-1.5">
              <legend className="font-medium text-xs">
                Agents in {target.domain} (shared room agents, not your private agent)
              </legend>
              <div className="flex flex-wrap gap-1.5">
                {inviteableAgents.map((actor) => {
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
                      {actor.displayName} (agent)
                    </button>
                  );
                })}
              </div>
            </fieldset>
          )}
        </>
      ) : (
        inviteable.length > 0 && (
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
        )
      )}

      <label className="flex flex-col gap-1">
        <span className="font-medium text-xs">Opening message (optional, works offline)</span>
        <textarea
          {...keptMessage.field}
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

      <div className="flex items-center gap-2">
        <Button type="submit" disabled={submitting || title.trim() === ""}>
          {submitting ? "Creating…" : "Create room"}
        </Button>
        {onCancel && (
          <Button
            type="button"
            variant="ghost"
            onClick={() => {
              settle();
              onCancel();
            }}
            disabled={submitting}
          >
            Cancel
          </Button>
        )}
      </div>
    </form>
  );
}
