import { Book, Clock, type LucideIcon, Plus } from "lucide-react";
import { type Ref, useEffect, useRef } from "react";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { placeKey } from "@/lib/keeperbook/last-drive";
import type { Notebook, ShelfPlace } from "@/lib/keeperbook/shelf";
import { cn } from "@/lib/utils";

const ROW =
  "flex h-11 shrink-0 items-center gap-2 rounded-sm px-2.5 text-left font-medium text-sm outline-none hover:bg-secondary focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset @min-[700px]:w-full";

function Row({
  icon: Icon,
  name,
  current,
  onPress,
}: {
  readonly icon: LucideIcon;
  readonly name: string;
  readonly current: boolean;
  readonly onPress: () => void;
}) {
  const row = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (current) {
      // In the strip of a narrow window the chosen one may lie outside.
      row.current?.scrollIntoView({ block: "nearest", inline: "nearest" });
    }
  }, [current]);
  return (
    <button
      ref={row}
      type="button"
      aria-current={current ? "page" : undefined}
      title={name}
      className={cn(ROW, current && "bg-secondary")}
      onClick={onPress}
    >
      <Icon aria-hidden="true" className="size-5 shrink-0" strokeWidth={1.65} />
      <span className="max-w-48 truncate @min-[700px]:max-w-none">{name}</span>
    </button>
  );
}

export interface ShelfNavProps {
  readonly drives: readonly ShelfPlace[];
  readonly place: ShelfPlace | null;
  readonly notebooks: readonly Notebook[];
  readonly notebook: Notebook | null;
  readonly newNotebookRef: Ref<HTMLButtonElement>;
  readonly onPlace: (place: ShelfPlace) => void;
  /** `null` is Recent. */
  readonly onNotebook: (id: string | null) => void;
  readonly onNewNotebook: () => void;
}

/** Recent, the notebooks and New notebook: a column, or a strip that scrolls in a narrow window. */
export function ShelfNav({
  drives,
  place,
  notebooks,
  notebook,
  newNotebookRef,
  onPlace,
  onNotebook,
  onNewNotebook,
}: ShelfNavProps) {
  const nameOf = ({ drive, domain }: ShelfPlace) =>
    drives.filter((one) => one.drive === drive).length > 1 ? `${drive} · ${domain}` : drive;
  return (
    <nav
      aria-label="Shelf"
      className="flex shrink-0 gap-1 overflow-x-auto bg-card py-1 pr-[calc(12px+var(--safe-right))] pl-[calc(12px+var(--safe-left))] @min-[700px]:w-[calc(200px+var(--safe-left))] @min-[960px]:w-[calc(248px+var(--safe-left))] @min-[700px]:flex-col @min-[700px]:gap-0 @min-[700px]:overflow-y-auto @min-[700px]:border-r @min-[700px]:py-4 @min-[700px]:pr-3 @min-[700px]:last:border-r-0"
    >
      {drives.length > 1 && place !== null && (
        <Select
          value={placeKey(place)}
          onValueChange={(key) => {
            const next = drives.find((one) => placeKey(one) === key);
            if (next !== undefined) {
              onPlace(next);
            }
          }}
        >
          <SelectTrigger
            aria-label="Drive"
            className="max-w-48 shrink-0 rounded-sm data-[size=default]:h-11 @min-[700px]:mb-2 @min-[700px]:w-full @min-[700px]:max-w-none"
          >
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {drives.map((one) => (
              <SelectItem key={placeKey(one)} value={placeKey(one)} className="min-h-11">
                {nameOf(one)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
      <Row
        icon={Clock}
        name="Recent"
        current={notebook === null}
        onPress={() => onNotebook(null)}
      />
      <h2 className="label-caps hidden px-2.5 pt-6 pb-2 text-muted-foreground @min-[700px]:block">
        Notebooks
      </h2>
      {notebooks.map((one) => (
        <Row
          key={one.id}
          icon={Book}
          name={one.name}
          current={one.id === notebook?.id}
          onPress={() => onNotebook(one.id)}
        />
      ))}
      <button
        ref={newNotebookRef}
        type="button"
        disabled={place === null}
        className={cn(ROW, "text-muted-foreground disabled:opacity-50")}
        onClick={onNewNotebook}
      >
        <Plus aria-hidden="true" className="size-5 shrink-0" strokeWidth={1.65} />
        New notebook
      </button>
    </nav>
  );
}
