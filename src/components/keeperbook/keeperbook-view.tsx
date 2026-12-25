/** Keeperbook's view: the shelf, or the page that is open over it. */
import { Plus } from "lucide-react";
import { Button } from "@/components/ui/button";
import type { PageEntry } from "@/lib/keeperbook/shelf";
import { keeperbookStore, useKeeperbook } from "@/lib/stores/keeperbook";
import { cn } from "@/lib/utils";
import { PageView } from "./page-view";
import { keeperbookShelf, useShelf } from "./use-shelf";

export default function KeeperbookView() {
  const page = useKeeperbook((state) => state.page);
  if (page === null) return <PlainShelf />;
  return (
    <PageView key={page.entryId} location={page} onBack={keeperbookStore.getState().closePage} />
  );
}

const show = ({ server, domain, id, title }: PageEntry) =>
  keeperbookStore.getState().openPage({ server, domain, entryId: id, title });

/** The seam of story 3.1: `shelf/` takes the place of this list, over the same data. */
function PlainShelf() {
  const data = keeperbookShelf();
  const shelf = useShelf(data);
  const { place, notebook } = shelf;
  if (shelf.drives !== null && place === null) {
    return (
      <section aria-label="Keeperbook" className="flex min-w-0 flex-1 flex-col p-4 text-sm">
        <p>Choose a drive to start writing.</p>
      </section>
    );
  }
  return (
    <section
      aria-label="Keeperbook"
      className="flex min-w-0 flex-1 flex-col gap-3 overflow-auto p-4 text-sm"
    >
      <div className="flex flex-wrap items-center gap-2">
        <h1 className="mr-auto font-semibold">Keeperbook</h1>
        <Button
          type="button"
          className="min-h-11"
          disabled={place === null}
          onClick={async () => {
            if (place === null) return;
            const made = await shelf.act(() => data.createPage(place, notebook));
            if (made !== null) show(made);
          }}
        >
          <Plus className="size-4" aria-hidden="true" />
          New page
        </Button>
      </div>
      {(shelf.drives ?? []).length > 1 && (
        <nav aria-label="Drives" className="flex flex-wrap gap-1">
          {(shelf.drives ?? []).map((one) => (
            <Choice
              key={`${one.domain}/${one.drive}`}
              current={one.domain === place?.domain && one.drive === place.drive}
              onChoose={() => shelf.choosePlace(one)}
            >
              {`${one.domain} · ${one.drive}`}
            </Choice>
          ))}
        </nav>
      )}
      <nav aria-label="Notebooks" className="flex flex-wrap gap-1">
        <Choice current={notebook === null} onChoose={() => shelf.chooseNotebook(null)}>
          Recent
        </Choice>
        {shelf.notebooks.map((one) => (
          <Choice
            key={one.path}
            current={notebook?.path === one.path}
            onChoose={() => shelf.chooseNotebook(one)}
          >
            {one.name}
          </Choice>
        ))}
      </nav>
      {shelf.problem !== null && <p role="alert">{shelf.problem}</p>}
      {shelf.pages.length === 0 ? (
        <p className="text-muted-foreground">No pages yet. Choose New page to start writing.</p>
      ) : (
        <ul aria-label="Pages" className="flex flex-col">
          {shelf.pages.map((one) => (
            <li key={one.id}>
              <button
                type="button"
                className="flex min-h-11 w-full items-center gap-3 rounded-md px-2 text-left hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring"
                onClick={() => show(one)}
              >
                <span className="min-w-0 flex-1 truncate">{one.title}</span>
                {one.conflictCopy && <span className="text-held text-xs">Conflict copy</span>}
                {one.state !== "saved" && (
                  <span className="text-muted-foreground text-xs">On this device</span>
                )}
                <span className="text-muted-foreground text-xs">{one.notebook?.name}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function Choice({
  current,
  onChoose,
  children,
}: {
  current: boolean;
  onChoose: () => void;
  children: string;
}) {
  return (
    <button
      type="button"
      aria-current={current ? "true" : undefined}
      className={cn(
        "min-h-11 rounded-md px-3 hover:bg-secondary focus-visible:outline-2 focus-visible:outline-ring",
        current && "bg-secondary font-medium",
      )}
      onClick={onChoose}
    >
      {children}
    </button>
  );
}
