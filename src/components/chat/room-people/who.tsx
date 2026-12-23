/**
 * How somebody in a room is drawn (D-52). Whoever they are chose their name, and it may hide letters
 * or turn the ones after it around: it is cleaned by the one rule there is ({@link plain}), kept to
 * itself, and never stands without the address, which alone says who it is.
 */
import type { RoomPersonVm } from "@/lib/ipc/gen/RoomPersonVm";
import { plain } from "@/lib/people/people";
import { cn } from "@/lib/utils";

type Who = Pick<RoomPersonVm, "name" | "userId">;

/** Their name, or the address of one who has none. */
export const calledOf = ({ name, userId }: Who): string => plain(name).trim() || plain(userId);

/** Who they are, in words: what the name of a control says. */
export const whoOf = (who: Who): string => `${calledOf(who)}, ${plain(who.userId)}`;

/** An address, letter by letter and from the left, whatever stands around it. */
export function Address({ children, className }: { children: string; className?: string }) {
  return (
    <bdi dir="ltr" className={cn("break-all font-mono", className)}>
      {plain(children)}
    </bdi>
  );
}
