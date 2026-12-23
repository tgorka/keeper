/**
 * What a person reads of another program's draft before it goes (D-52): whose it is, which room, who
 * reads there, where its links lead and whom it calls. Approvals and the line above the composer say
 * it in the same words.
 *
 * A program's own words are set apart from keeper's: each stands in an element of its own, that no
 * character in it can close, turn around or leave.
 */
import { AtSign, Link2 } from "lucide-react";
import type { ReactNode } from "react";
import { countLabel } from "@/lib/count-label";
import { linkHosts, mentions } from "@/lib/drafted-text";
import type { AddressedRoomVm } from "@/lib/ipc/gen/AddressedRoomVm";
import type { MessagesDoor } from "@/lib/ipc/gen/MessagesDoor";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import { cn } from "@/lib/utils";

/** The way a program came, as Settings and its documentation call it. */
const DOOR: Record<MessagesDoor, string> = { cli: "the command line", mcp: "MCP" };
/** So many hosts or names are listed; how many more there are is said. */
const LISTED = 6;

const PEOPLE = { one: "person", many: "people" };

/** Words that are not keeper's: a name, a host, an address. */
export function Theirs({ children, mono = false }: { children: string; mono?: boolean }) {
  return (
    <bdi
      className={cn(
        "rounded-sm border border-border bg-background box-decoration-clone px-1 text-foreground [overflow-wrap:anywhere]",
        mono && "font-mono text-meta",
      )}
    >
      {children}
    </bdi>
  );
}

/** Whose text it is, as far as the door knows: which program came is only its own word. */
export function DraftedBy({ draft }: { draft: MessagesDraftVm }) {
  return (
    <>
      A program on this computer drafted this, through {DOOR[draft.door]}.{" "}
      {draft.from === null ? (
        "It gives itself no name."
      ) : (
        <>
          It calls itself <Theirs>{draft.from}</Theirs>.
        </>
      )}
    </>
  );
}

/** The network and how many read there, the person among them, as this device knows it. */
export function readersOf({ network, members }: AddressedRoomVm): string {
  const readers = members === 0 ? "it is not known who reads it" : countLabel(members, PEOPLE);
  return `${network ?? "Matrix"}, ${readers}${members === 0 ? "" : " in it"}`;
}

/** `items` after `words`; of more than `most` the number of the others is said. */
function Listed({
  words,
  icon,
  items,
  most = LISTED,
}: {
  words: string;
  icon: ReactNode;
  items: string[];
  most?: number;
}) {
  if (items.length === 0) return null;
  const more = items.length - most;
  return (
    <span className="inline-flex min-w-0 max-w-full items-start gap-1.5">
      <span className="mt-0.5 shrink-0 text-held [&_svg]:size-3.5">{icon}</span>
      <span className="min-w-0">
        {words}{" "}
        {items.slice(0, most).map((item, at) => (
          <span key={item}>
            {at > 0 && ", "}
            <Theirs>{item}</Theirs>
          </span>
        ))}
        {more > 0 && ` and ${more} more`}
      </span>
    </span>
  );
}

/** Where the links in `text` lead and whom it calls; nothing where it does neither. */
export function LeadsAndCalls({ text, className }: { text: string; className?: string }) {
  const hosts = linkHosts(text);
  const { everybody, others } = mentions(text);
  if (hosts.length + everybody.length + others.length === 0) return null;
  return (
    <p className={cn("flex flex-wrap gap-x-4 gap-y-1", className)}>
      {/* First, and never among those only counted: it reaches the most people. */}
      <Listed
        words="It calls everybody in the room:"
        icon={<AtSign aria-hidden="true" />}
        items={everybody}
        most={everybody.length}
      />
      <Listed
        words={hosts.length === 1 ? "A link to" : "Links to"}
        icon={<Link2 aria-hidden="true" />}
        items={hosts}
      />
      <Listed words="It calls" icon={<AtSign aria-hidden="true" />} items={others} />
    </p>
  );
}
