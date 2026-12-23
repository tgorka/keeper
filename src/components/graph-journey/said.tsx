/**
 * A text of the graph as the map says it (D-72): a stone's sentence, or an opened stone's overview,
 * cut after a few lines. What a model wrote carries a mark, and one that is out of
 * date says so in words, before the text, so that no cut takes them away.
 */
import { Sparkles } from "lucide-react";
import type { DomainVm, GraphNodeTextVm } from "@/lib/core/gen/operations";
import { DriveMark } from "./drive-marks";

/** Whose text it is, when a model wrote it, and how it stands; `null` for a person's. */
export function markOf({ generated, conversation, state }: GraphNodeTextVm): string | null {
  if (!generated) return null;
  const by = `Written by a model${conversation ? " from a conversation" : ""}`;
  return state === "stale"
    ? `${by}. Out of date: what it was made from has changed since.`
    : state === "unchecked"
      ? `${by}. Whether it still fits is not known here.`
      : `${by}.`;
}

export function SaidMark({ said }: { said: GraphNodeTextVm }) {
  const mark = markOf(said);
  if (mark === null) return null;
  return (
    <span className="journey-said-mark" title={mark}>
      <Sparkles aria-hidden />
      {said.state === "stale" && <span aria-hidden>Out of date</span>}
      <span className="sr-only">{mark} </span>
    </span>
  );
}

export interface SaidProps {
  said: GraphNodeTextVm;
  /** The most lines of it; without, all of it. */
  lines?: number;
  /** All of it is there on hover: for a sentence, which nothing else on the map unfolds. */
  hover?: boolean;
  /** Whose it is, where the stone is in several drives. */
  drive?: DomainVm;
  id?: string;
}

export function Said({ said, lines, hover, drive, id }: SaidProps) {
  return (
    <p
      id={id}
      className="journey-said"
      style={lines === undefined ? undefined : { WebkitLineClamp: lines }}
      data-cut={lines === undefined ? undefined : ""}
      title={hover ? said.text : undefined}
    >
      {drive !== undefined && (
        <>
          <DriveMark drive={drive} />
          <span className="sr-only">{drive.domain}: </span>
        </>
      )}
      <SaidMark said={said} />
      {said.text}
    </p>
  );
}
