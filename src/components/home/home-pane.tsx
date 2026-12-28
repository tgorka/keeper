/**
 * Home: the first view, and the way to every drive this person may open.
 *
 * It is there only for a device in an organisation. It draws the streamed
 * {@link HomeVm} and decides nothing: Rust chose the
 * drives, their order, the channel, the hidden views, editability and every
 * fault's sentence. Only people's words are drawn — a domain id, a document
 * key, a view id or a path never is, so a fault is named by its drive's display
 * name (only an unpublished settings file refusal names its file to open it).
 *
 * A link opens through {@link openKeeperLink}: Files shows its folder with the
 * entry selected. One that does not open says so beside its drive. Where Files
 * is hidden the titles are text, since there is nowhere to open them.
 */
import { useState } from "react";
import { HomeChoices, HomeGroup } from "@/components/home/home-choices";
import { Button } from "@/components/ui/button";
import { ScrollArea } from "@/components/ui/scroll-area";
import { useShellLayout } from "@/hooks/use-shell-layout";
import type { HomeVm } from "@/lib/ipc/client";
import { pathLink } from "@/lib/links/keeper-link";
import { openKeeperLink } from "@/lib/links/open-link";
import { useHiddenViews, useHomeStore } from "@/lib/stores/home";
import { cn } from "@/lib/utils";

type HomeDrive = HomeVm["drives"][number];

export const HOME_PANE_TITLE = "Home";
export const HOME_NO_DRIVES_SENTENCE = "There are no drives for you to open yet.";

function groupHeading(kind: HomeDrive["kind"], organisation: string | null): string {
  switch (kind) {
    case "personal":
      return "Yours";
    case "group":
      return "Your groups";
    case "general":
      return `Everyone at ${organisation ?? "your organisation"}`;
  }
}

/** The drives by kind, kinds and drives both in the order they arrived. */
function byKind(drives: HomeDrive[]): [HomeDrive["kind"], HomeDrive[]][] {
  const groups = new Map<HomeDrive["kind"], HomeDrive[]>();
  for (const drive of drives) {
    groups.set(drive.kind, [...(groups.get(drive.kind) ?? []), drive]);
  }
  return [...groups];
}

export function HomePane() {
  const home = useHomeStore((s) => s.home);
  if (home === null) {
    return null;
  }

  return (
    <section
      aria-label={HOME_PANE_TITLE}
      className="flex min-w-0 flex-1 flex-col border-border border-r bg-background last:border-r-0"
    >
      <header className="shrink-0 border-border border-b px-6 py-4">
        <h1 className="font-heading text-title">{HOME_PANE_TITLE}</h1>
        {home.organisation !== null && (
          <p className="text-muted-foreground text-sm">{home.organisation}</p>
        )}
      </header>
      <ScrollArea fitWidth className="min-h-0 flex-1">
        <div className="flex flex-col gap-6 p-6">
          <HomeBody home={home} />
        </div>
      </ScrollArea>
    </section>
  );
}

function HomeBody({ home }: { home: HomeVm }) {
  return (
    <>
      {home.drives.length === 0 && (
        <p className="text-muted-foreground text-sm">{HOME_NO_DRIVES_SENTENCE}</p>
      )}
      {byKind(home.drives).map(([kind, drives]) => (
        <HomeGroup key={kind} heading={groupHeading(kind, home.organisation)}>
          {drives.map((drive) => (
            <Drive key={drive.domain} drive={drive} />
          ))}
        </HomeGroup>
      ))}
      <HomeChoices home={home} />
    </>
  );
}

function Drive({ drive }: { drive: HomeDrive }) {
  const { phone } = useShellLayout();
  const filesHidden = useHiddenViews().includes("files");
  const [opening, setOpening] = useState(false);
  /** The title of the link that did not open last. */
  const [unopened, setUnopened] = useState<string | null>(null);

  const open = async ({ title, path }: HomeDrive["links"][number]) => {
    if (opening) {
      return;
    }
    setOpening(true);
    setUnopened(null);
    const opened = await openKeeperLink(pathLink(drive.domain, path));
    setOpening(false);
    setUnopened(opened ? null : title);
  };

  return (
    <article
      aria-label={drive.displayName}
      className="flex min-w-0 flex-col gap-2 rounded-xl border border-border p-3 text-sm"
    >
      <h3 className="font-medium">{drive.displayName}</h3>
      {drive.purpose !== null && <p className="text-muted-foreground">{drive.purpose}</p>}
      {drive.links.length > 0 && (
        <ul className="flex flex-wrap gap-2">
          {drive.links.map((link) => (
            <li key={`${link.path}/${link.title}`} className="min-w-0 max-w-full">
              {filesHidden ? (
                link.title
              ) : (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  // Several drives may each have a "Start here".
                  aria-label={`${link.title}, ${drive.displayName}`}
                  onClick={() => void open(link)}
                  className={cn(
                    "h-auto max-w-full whitespace-normal py-1 text-left",
                    phone ? "min-h-11" : "min-h-8",
                  )}
                >
                  {link.title}
                </Button>
              )}
            </li>
          ))}
        </ul>
      )}
      {unopened !== null && (
        <p role="alert" className="text-destructive">
          “{unopened}” could not be opened. It may have been moved or deleted.
        </p>
      )}
    </article>
  );
}
