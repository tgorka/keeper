/**
 * The conversation beside the stone: the person's own thread with their agent on this device, as it
 * stands beside an open file (`FileConversationAside`), in the river's colours and about what is
 * before them. One thread is kept for the map, so walking on does not change whom they talk to.
 *
 * It is loaded by the press that opens it. Folding it takes it away with its microphone; what was
 * written stays in the draft, and the thread goes on in T3 Code.
 */
import "./river-talk.css";
import { Loader2, Minus } from "lucide-react";
import {
  type CSSProperties,
  type KeyboardEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import type { ChatSubject, CompanionChatHandle } from "@/components/companion-chat/lazy";
import { coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { openCompanion } from "@/lib/stores/companion-inside";
import { ensurePinnedCompanion } from "@/lib/stores/pinned-companion";
import {
  type CompanionLoadState,
  loadCompanion,
  openCompanionSettings,
  quietNoCompanionMessage,
} from "./companion-load";
import { FileConversationAside, FileConversationHeader } from "./file-conversation-aside";
import {
  classifyPinnedLocality,
  readFileConversation,
  writeFileConversation,
} from "./file-conversation-storage";

/** The map's own thread, kept beside those of the files (`file-conversation-storage.ts`). */
export const RIVER_THREAD = "keeper://river";

/** Text on its way into the draft, as a file's comments; `done` says it is there, or why it is not. */
export interface TalkDraft {
  id: string;
  text: string;
  done(why: string | null): void;
}

export interface RiverTalkProps {
  /** Where the map gives it room. */
  bounds: CSSProperties;
  subject: ChatSubject | null;
  onSubjectRemoved(): void;
  dictate: number;
  asked: number;
  draft?: TalkDraft | null;
  onFold(): void;
}

const openThread = (target: { threadId?: string; environmentId?: string; prompt?: string }) =>
  void openCompanion(target).catch(logFailure("journey.talk.open"));

export function RiverTalk(props: RiverTalkProps) {
  const { bounds, subject, onSubjectRemoved, dictate, asked, draft = null, onFold } = props;
  const [state, setState] = useState<CompanionLoadState>({ kind: "checking" });
  const [threadId, setThreadId] = useState<string | null>(null);
  const [picking, setPicking] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const chat = useRef<CompanionChatHandle | null>(null);
  const panel = useRef<HTMLElement>(null);

  const read = useCallback(async (live: () => boolean) => {
    const found = await loadCompanion(
      () => readFileConversation(RIVER_THREAD),
      ensurePinnedCompanion,
    );
    if (!live()) return;
    setState(found.state);
    setThreadId((now) => now ?? found.threadId);
  }, []);
  useEffect(() => {
    let live = true;
    void read(() => live);
    return () => {
      live = false;
    };
  }, [read]);

  // Opened by hand, it is there to write in: the composer comes with the chat's own chunk.
  const waiting = asked > 0 && threadId !== null;
  useEffect(() => {
    if (!waiting) return;
    let tries = 0;
    let frame = 0;
    const focus = () => {
      if (chat.current !== null) chat.current.focusComposer();
      else if (tries++ < 120) frame = requestAnimationFrame(focus);
    };
    focus();
    return () => cancelAnimationFrame(frame);
  }, [waiting]);
  useEffect(() => {
    if (asked > 0) panel.current?.focus();
  }, [asked]);

  // It has to have somewhere to go, and is not lost where there is nothing: whoever sent it keeps it.
  const nowhere =
    state.kind === "unavailable"
      ? "Your agent is not here just now, so nothing was put into the conversation."
      : state.kind === "ready" && threadId === null
        ? "Choose a conversation first, then put your comments in."
        : null;
  useEffect(() => {
    if (draft === null) return;
    if (nowhere !== null) {
      setPicking(true);
      draft.done(nowhere);
    } else setPicking(false);
  }, [draft, nowhere]);
  const held = useRef(draft);
  held.current = draft;
  useEffect(
    () => () => held.current?.done("The conversation was folded before your comments were in it."),
    [],
  );

  const choose = (id: string) => {
    writeFileConversation(RIVER_THREAD, id);
    setThreadId(id);
    setPicking(false);
  };
  const refresh = () => {
    setRefreshing(true);
    void coreClient()
      .call("companion.threads", { shelf: "active", limit: 30 })
      .then((page) =>
        setState((now) =>
          now.kind === "ready" ? { ...now, threadsPage: page, threads: page.rows } : now,
        ),
      )
      .catch(logFailure("journey.talk.threads"))
      .finally(() => setRefreshing(false));
  };
  const onKeyDown = (event: KeyboardEvent) => {
    // The map's own keys (L, I, Home, the arrows) are not meant while somebody writes here.
    event.stopPropagation();
    if (event.key !== "Escape" || event.defaultPrevented) return;
    event.preventDefault();
    if (picking && threadId !== null) setPicking(false);
    else onFold();
  };

  const ready = state.kind === "ready" ? state : null;
  const row = ready?.threads.find(({ id }) => id === threadId) ?? null;
  const locality =
    ready === null || ready.pinned === null
      ? null
      : classifyPinnedLocality(ready.pinned, { ...ready, localThreads: ready.threads });
  const isPinned =
    threadId !== null && locality === "local" && ready?.pinned?.threadId === threadId;
  // The pinned one goes by the name the person gave it, as on the line that opened this.
  const title = (isPinned ? ready?.pinned?.label.trim() : "") || row?.title.trim() || undefined;
  const quiet =
    state.kind === "unavailable" ? quietNoCompanionMessage(state.reason, state.sentence) : null;

  return (
    <aside
      ref={panel}
      className="journey-talk"
      style={bounds}
      aria-label="Conversation"
      tabIndex={-1}
      onKeyDown={onKeyDown}
    >
      <div className="journey-talk-head">
        {ready !== null && (
          <div className="min-w-0 flex-1">
            <FileConversationHeader
              activeThreadId={threadId}
              activeTitle={threadId === null ? "Choose a conversation" : (title ?? "Conversation")}
              isActivePinned={isPinned}
              pickerOpen={picking}
              onTogglePicker={() => setPicking((open) => !open)}
              onDetach={() => threadId !== null && openThread({ threadId })}
            />
          </div>
        )}
        <button
          type="button"
          className="journey-talk-fold"
          aria-label="Fold the conversation"
          title="Fold the conversation (Esc)"
          onClick={onFold}
        >
          <Minus className="size-4" aria-hidden />
        </button>
      </div>
      <div className="min-h-0 flex-1">
        {state.kind === "checking" && (
          <p className="journey-talk-quiet" role="status">
            <Loader2 className="size-4 animate-spin" aria-hidden />
            Looking for your agent…
          </p>
        )}
        {quiet !== null && (
          <div className="journey-talk-quiet" role="note">
            <p>{quiet.text}</p>
            {quiet.showSettings && (
              <button type="button" onClick={openCompanionSettings}>
                Settings › Companion
              </button>
            )}
          </div>
        )}
        {ready !== null && (
          <FileConversationAside
            activeThreadId={threadId}
            activeTitle={title}
            activeProjectId={row?.project.id ?? null}
            activeSavedLink={row?.saved ?? null}
            pinned={ready.pinned}
            pinnedLocality={locality}
            recentThreads={ready.threads}
            pickerOpen={picking}
            onClosePicker={() => setPicking(false)}
            onSelectThread={choose}
            onOpenInCompanion={openThread}
            onRefreshThreads={refresh}
            refreshing={refreshing}
            draftHandover={draft}
            onDraftHandoverApplied={(id) => {
              if (draft?.id !== id) return;
              draft.done(null);
              chat.current?.focusComposer();
            }}
            onChatLoadError={() =>
              draft?.done("keeper could not open the conversation. Try again.")
            }
            chatRef={chat}
            chat={{ docked: true, subject, onSubjectRemoved, dictate }}
          />
        )}
      </div>
    </aside>
  );
}
