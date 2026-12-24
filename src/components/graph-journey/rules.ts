/**
 * The rules of a place (graph-modules E06 S5, D-92), over `CoreClient` alone: what a person tells
 * whoever works there, read with `graph.rules` and written whole with `graph.set_rules`, in the one
 * drive they name (D-47). An agent gets them as instructions through the context door; everything else
 * it reads there is data.
 *
 * What may be written, and how long it may be, is Rust's to say (`keeper-graph/src/rules.rs`).
 */
import type { CoreClient } from "@/lib/core";
import type { GraphRulesOutput } from "@/lib/core/gen/operations";
import type { Place } from "./atlas";
import { edited, type TopicDone } from "./topics";

type Client = Pick<CoreClient, "call">;

/** What the rules of `place` say; with `copy`, the text of its folder's `AGENTS.md` too. */
export const readRules = (
  client: Client,
  { drive: { server, domain }, id }: Place,
  copy = false,
): Promise<GraphRulesOutput> =>
  client.call("graph.rules", { target: { server, domain }, node: id, copy });

export const named = (titles: readonly string[]) => titles.map((one) => `“${one}”`).join(", ");

/** `text` with what a file says put after it: nothing that was typed is written over. */
export const withCopy = (text: string, file: string): string =>
  text.trim() === "" ? file : `${text.trimEnd()}\n\n${file}`;

/**
 * Leave the rules of `place`, a place called `title`, as `rules`; `before` is what they said when they
 * were read, and `others` the titles of further rules that hold there. Throws what refused them: then nothing was saved.
 */
export async function writeRules(
  client: Client,
  { drive, id }: Place,
  title: string,
  rules: string,
  before: string,
  others: readonly string[] = [],
): Promise<TopicDone> {
  const { said, proposed } = await edited(client, drive, { node: id, rules, before });
  const gone = rules.trim() === "";
  const name = `The rules of “${title}”`;
  return {
    act: "done",
    title: `${name} are ${gone ? "taken away" : before === "" ? "written" : "changed"}`,
    lines: [
      said,
      ...(gone && others.length > 0 ? [`Still in force there: ${named(others)}.`] : []),
      ...(gone || proposed
        ? []
        : [
            "Your agents get them with this place and all that is in it, once the server has them.",
          ]),
    ],
    undo: proposed
      ? null
      : {
          drive,
          rules: { node: id, rules: before, before: gone ? "" : rules },
          title: `${name} are as they were`,
        },
  };
}
