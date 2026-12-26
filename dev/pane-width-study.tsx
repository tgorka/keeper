/**
 * One view of keeper in a box of a given width, as an enlarged stone of the River map will hold it.
 * A bench for looking: `bun run dev`, then `/dev/pane-width-study.html?view=notes&width=721` in a
 * window of 1440. `view` is an id of `VIEWS`, or `chats`; `details` opens the details of a chat.
 * Without `width` the view fills the window. The mock shell's own parameters work here too.
 *
 * The app itself runs beside the box and is not displayed: it reads the registry, the settings and
 * the lists as it always does, and its dialogs still open in the window. `window.pane` hands the
 * stores to whoever drives the page.
 */
import "@/index.css";
import { useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import App from "@/App";
import { ChatListPane } from "@/components/layout/chat-list-pane";
import { ConversationPane } from "@/components/layout/conversation-pane";
import { DetailPanel } from "@/components/layout/detail-panel";
import { PanelStrip } from "@/components/layout/panel-strip";
import { SystemTheme } from "@/components/system-theme";
import { TooltipProvider } from "@/components/ui/tooltip";
import { VIEWS } from "@/lib/contributions/views";
import { PaneWidthProvider } from "@/lib/room/pane-width";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import { columnFoldStore } from "@/lib/stores/column-fold";
import { panelsStore } from "@/lib/stores/panels";
import { roomsStore } from "@/lib/stores/rooms";
import { useShellRegistry } from "@/lib/stores/shell-registry";

const params = new URLSearchParams(window.location.search);
const view = params.get("view") ?? "chats";
const width = params.get("width");

Object.assign(window, { pane: { panelsStore, columnFoldStore, roomsStore, agentSessionsStore } });

function Chats() {
  const [details, setDetails] = useState(params.has("details"));
  const toggle = useRef<HTMLButtonElement | null>(null);
  return (
    <>
      <ChatListPane />
      <ConversationPane
        detailOpen={details}
        onToggleDetail={() => setDetails((open) => !open)}
        toggleRef={toggle}
      />
      {details && <DetailPanel />}
    </>
  );
}

function Study() {
  const [box, setBox] = useState<HTMLElement | null>(null);
  const ready = useShellRegistry((s) => s.registry !== null);
  const View = view === "chats" ? Chats : VIEWS[view];
  const body = ready && View !== undefined && (
    <TooltipProvider>
      <View />
      {view === "files" && <PanelStrip />}
    </TooltipProvider>
  );
  return (
    <SystemTheme>
      <div className="hidden">
        <App />
      </div>
      <div className="relative flex h-dvh items-center justify-center overflow-clip bg-muted">
        {width === null ? (
          <div className="flex h-full min-w-0 flex-1 bg-background">{body}</div>
        ) : (
          <div
            ref={setBox}
            id="box"
            style={{ width: Number(width), height: 800 }}
            className="relative flex shrink-0 overflow-clip bg-background text-foreground outline outline-border"
          >
            <PaneWidthProvider box={box}>{body}</PaneWidthProvider>
          </div>
        )}
      </div>
    </SystemTheme>
  );
}

createRoot(document.getElementById("root") as HTMLElement).render(<Study />);
