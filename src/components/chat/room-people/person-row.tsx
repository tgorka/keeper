/** Somebody in the room: their name with the address beside it, since a name may lie. */
import { Check, Copy, UserMinus } from "lucide-react";
import { useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { IconHint } from "@/components/ui/tooltip";
import { logFailure } from "@/lib/failure";
import type { RoomPersonVm } from "@/lib/ipc/gen/RoomPersonVm";
import { Address, calledOf, whoOf } from "./who";

const ROLES = { admin: "Admin", moderator: "Moderator", member: null } as const;

export const COPY_FAILED = "The address was not copied. Select it and copy it yourself.";

export function PersonRow({
  person,
  onRemove,
}: {
  person: RoomPersonVm;
  onRemove: (from: HTMLButtonElement) => void;
}) {
  const [copied, setCopied] = useState<boolean | null>(null);
  const role = ROLES[person.role];

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(person.handle);
      setCopied(true);
    } catch (raw) {
      logFailure("roomPeople.copy")(raw);
      setCopied(false);
    }
  };
  const copyName = `Copy the address of ${whoOf(person)}`;
  const removeName = person.invited
    ? `Take back the invitation of ${whoOf(person)}`
    : `Remove ${whoOf(person)}`;

  return (
    <li className="flex min-w-0 flex-col gap-0.5 border-border border-b py-1.5 last:border-b-0">
      <div className="flex min-w-0 items-center gap-1">
        <div className="min-w-0 flex-1">
          <p className="flex min-w-0 items-center gap-1.5 text-sm">
            <bdi className="truncate">{calledOf(person)}</bdi>
            {person.own && <span className="shrink-0 text-muted-foreground text-xs">you</span>}
            {role !== null && <Badge variant="outline">{role}</Badge>}
            {person.invited && <Badge variant="secondary">Invited</Badge>}
          </p>
          <p className="select-text text-muted-foreground text-xs">
            <Address>{person.userId}</Address>
          </p>
        </div>
        <IconHint label={copyName}>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="shrink-0"
            aria-label={copyName}
            onClick={() => void copy()}
          >
            {copied === true ? <Check aria-hidden="true" /> : <Copy aria-hidden="true" />}
          </Button>
        </IconHint>
        {person.removable && (
          <IconHint label={removeName}>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="shrink-0"
              aria-label={removeName}
              onClick={(event) => onRemove(event.currentTarget)}
            >
              <UserMinus aria-hidden="true" />
            </Button>
          </IconHint>
        )}
      </div>
      {copied === true && (
        <p role="status" className="text-muted-foreground text-xs">
          Copied <Address>{person.handle}</Address>
        </p>
      )}
      {copied === false && (
        <p role="alert" className="text-destructive text-xs">
          {COPY_FAILED}
        </p>
      )}
    </li>
  );
}
