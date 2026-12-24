/**
 * Standalone visual bench for {@link CompanionChat} (story 2.4) over `dev/mock-shell.ts`.
 *
 * Open `/dev/companion-chat-study.html?companion=on` on `npx vite` to see a live streaming
 * conversation (`t-berths`), switch to a pending-approval conversation (`t-dates`), send a
 * follow-up message, stop an active turn, or test draft persistence across reloads.
 */
import "@/index.css";
import { Suspense, useState } from "react";
import { createRoot } from "react-dom/client";
import { LazyCompanionChat } from "@/components/companion-chat";
import { Button } from "@/components/ui/button";

const THREADS = [
  { id: "t-berths", label: "Streaming (t-berths)" },
  { id: "t-dates", label: "Pending approval (t-dates)" },
] as const;

function Study() {
  const params = new URLSearchParams(window.location.search);
  const [threadId, setThreadId] = useState<string>(params.get("thread") ?? "t-berths");

  return (
    <div className="flex h-screen w-screen flex-col bg-background text-foreground">
      <div className="flex items-center gap-2 border-border border-b px-3 py-2 text-xs">
        <span className="font-medium text-muted-foreground">Companion chat study:</span>
        {THREADS.map((t) => (
          <Button
            key={t.id}
            type="button"
            size="sm"
            variant={threadId === t.id ? "default" : "outline"}
            className="h-7 text-xs"
            onClick={() => setThreadId(t.id)}
          >
            {t.label}
          </Button>
        ))}
      </div>
      <div className="mx-auto flex min-h-0 w-full max-w-md flex-1 border-border border-x">
        <Suspense fallback={<div className="p-4 text-muted-foreground text-xs">Loading chat…</div>}>
          <LazyCompanionChat threadId={threadId} className="flex-1" />
        </Suspense>
      </div>
    </div>
  );
}

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(<Study />);
}
