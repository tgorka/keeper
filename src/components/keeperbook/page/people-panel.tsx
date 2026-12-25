import { ChromeButton } from "./chrome-button";
import type { Person } from "./people";
import { PersonSign } from "./person-mark";

export function PeoplePanel({
  people,
  known,
  onGoTo,
}: {
  readonly people: readonly Person[];
  /** The people whose last place is on the page as it is now. */
  readonly known: ReadonlySet<string>;
  onGoTo(person: Person): void;
}) {
  return (
    <ul className="flex flex-col">
      <li className="flex min-h-11 items-center px-2.5 text-sm">You</li>
      {people.map((person) => (
        <li key={person.actorId}>
          {known.has(person.actorId) ? (
            <ChromeButton
              label={person.name}
              className="w-full justify-start"
              onClick={() => onGoTo(person)}
            >
              <PersonSign sign={person.sign} />
              <span className="min-w-0 whitespace-normal text-left">{person.name}</span>
            </ChromeButton>
          ) : (
            <div className="flex min-h-11 flex-wrap items-center gap-x-2 px-2.5 text-sm">
              <PersonSign sign={person.sign} />
              <span>{person.name}</span>
              <span className="text-meta text-muted-foreground">No recent position</span>
            </div>
          )}
        </li>
      ))}
    </ul>
  );
}
