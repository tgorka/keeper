/**
 * The host of one page, wherever it is opened: Keeperbook itself, a viewer in Files, a file on the map
 * or in a window of its own. It has the page's session; what is drawn of it is `page/`'s.
 */
import { ArrowLeft } from "lucide-react";
import type { ReactNode } from "react";
import { Button } from "@/components/ui/button";
import { pageWords } from "@/lib/keeperbook/format";
import { lampWords } from "@/lib/keeperbook/session";
import type { PageSession } from "@/lib/keeperbook/types";
import type { PagePlace } from "@/lib/stores/keeperbook";
import { usePageDoc, usePageSession, useSessionState } from "./use-page-session";

export type PageViewProps = {
  /** Back to where the page was opened from; absent where the surface around it has a way out. */
  readonly onBack?: () => void;
} & ({ readonly session: PageSession } | { readonly location: PagePlace });

export function PageView(props: PageViewProps) {
  const location = "location" in props ? props.location : null;
  const { opening, retry } = usePageSession(location);
  if ("session" in props) return <Page session={props.session} onBack={props.onBack} />;
  if (opening.kind === "open") return <Page session={opening.session} onBack={props.onBack} />;
  return (
    <PageFrame onBack={props.onBack} title={props.location.title}>
      {opening.kind === "opening" ? (
        <p role="status" className="p-4 text-muted-foreground text-sm">
          Opening the page…
        </p>
      ) : (
        <div role="alert" className="flex flex-col items-start gap-3 p-4 text-sm">
          <p>{opening.sentence}</p>
          <Button type="button" variant="outline" className="min-h-11" onClick={retry}>
            Try again
          </Button>
        </div>
      )}
    </PageFrame>
  );
}

/** The seam of story 2.x: the surface, the tools and the notices take the place of these words. */
function Page({ session, onBack }: { session: PageSession; onBack?: () => void }) {
  const doc = usePageDoc(session);
  const state = useSessionState(session);
  const lamp = lampWords(state);
  return (
    <PageFrame
      onBack={onBack}
      title={doc.meta.title}
      status={lamp === null ? null : <span role="status">{lamp}</span>}
    >
      {state.message !== null && (
        <div role="alert" className="flex items-center gap-3 border-b px-4 py-2 text-sm">
          <p>{state.message}</p>
          <Button
            type="button"
            variant="outline"
            className="ml-auto min-h-11"
            onClick={() => void session.retry()}
          >
            Try again
          </Button>
        </div>
      )}
      <p className="whitespace-pre-wrap p-4 text-sm">{pageWords(doc)}</p>
    </PageFrame>
  );
}

function PageFrame({
  title,
  status = null,
  onBack,
  children,
}: {
  title: string;
  status?: ReactNode;
  onBack?: () => void;
  children: ReactNode;
}) {
  return (
    <section
      aria-label={title}
      className="flex min-h-0 min-w-0 flex-1 flex-col bg-background text-foreground"
      // The pen's button and a long press are the page's own, not a file's menu.
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      <header className="flex min-h-[calc(3.25rem+var(--safe-top,0px))] items-center gap-2 border-b bg-card px-3 pt-[var(--safe-top,0px)]">
        {onBack !== undefined && (
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="size-11"
            aria-label="Back"
            onClick={onBack}
          >
            <ArrowLeft className="size-4" aria-hidden="true" />
          </Button>
        )}
        <h1 className="min-w-0 flex-1 truncate font-semibold text-sm">{title}</h1>
        <span className="text-muted-foreground text-xs">{status}</span>
      </header>
      <div className="min-h-0 flex-1 overflow-auto">{children}</div>
    </section>
  );
}
