/** A sentence the Cypher engine says: what it puts in backticks is a word of a query, drawn as one. */
export function Told({ text }: { text: string }) {
  return text.split(/`([^`]+)`/).map((part, at) =>
    at % 2 === 0 ? (
      part
    ) : (
      // biome-ignore lint/suspicious/noArrayIndexKey: a sentence's words never move.
      <code key={at} className="journey-told">
        {part}
      </code>
    ),
  );
}
