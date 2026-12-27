import { render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { PaletteActionRow, PaletteChatRow } from "@/components/command-palette/palette-rows";
import { Command, CommandList } from "@/components/ui/command";
import { accountHueVar } from "@/lib/account-hue";
import type { DesktopVm, PaletteActionVm, PaletteChatVm } from "@/lib/ipc/client";
import { riverFailureStore, riverGroundStore } from "@/lib/room/river-state";
import { homeStore } from "@/lib/stores/home";
import { platformStore } from "@/lib/stores/platform";
import { RIVER_VIEW } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";

afterEach(() => {
  platformStore.setState({ desktop: null });
  riverFailureStore.getState().setFailed(false);
  homeStore.getState().reset();
});

function chat(p: Partial<PaletteChatVm> & Pick<PaletteChatVm, "roomId">): PaletteChatVm {
  return {
    id: `${p.accountId ?? "acc-a"}|${p.roomId}`,
    accountId: p.accountId ?? "acc-a",
    roomId: p.roomId,
    displayName: p.displayName ?? p.roomId,
    hueIndex: p.hueIndex ?? 0,
    network: p.network ?? null,
    isDirect: p.isDirect ?? false,
  };
}

function action(
  p: Partial<PaletteActionVm> & Pick<PaletteActionVm, "id" | "title">,
): PaletteActionVm {
  return {
    id: p.id,
    title: p.title,
    category: p.category ?? "Navigation",
    keywords: p.keywords ?? [],
    shortcut: p.shortcut ?? null,
    requiresOpenChat: p.requiresOpenChat ?? false,
    requiresRecording: p.requiresRecording ?? false,
    toggleGroup: p.toggleGroup ?? null,
  };
}

/** cmdk items must render inside a Command/CommandList context. */
function renderInList(node: React.ReactNode) {
  return render(
    <Command shouldFilter={false}>
      <CommandList>{node}</CommandList>
    </Command>,
  );
}

describe("palette rows", () => {
  it("renders a chat row with the account hue dot and network badge", () => {
    renderInList(
      <PaletteChatRow
        chat={chat({
          roomId: "!alpha",
          displayName: "Alpha Team",
          hueIndex: 3,
          network: "Telegram",
        })}
        onSelect={vi.fn()}
      />,
    );
    expect(screen.getByText("Alpha Team")).toBeInTheDocument();
    const dot = screen.getByTestId("account-hue-dot");
    expect(dot.style.backgroundColor).toBe(accountHueVar(3));
    expect(screen.getByText("Telegram")).toBeInTheDocument();
  });

  it("omits the network badge for a native room (null network)", () => {
    renderInList(
      <PaletteChatRow
        chat={chat({ roomId: "!native", displayName: "Native", network: null })}
        onSelect={vi.fn()}
      />,
    );
    expect(screen.getByText("Native")).toBeInTheDocument();
    expect(screen.queryByText("Telegram")).not.toBeInTheDocument();
  });

  it("renders an action row with its shortcut chip only when set", () => {
    const { rerender } = renderInList(
      <PaletteActionRow
        action={action({ id: "open-inbox", title: "Open Inbox", shortcut: "⌘1" })}
        onSelect={vi.fn()}
      />,
    );
    expect(screen.getByText("Open Inbox")).toBeInTheDocument();
    expect(screen.getByText("⌘1")).toBeInTheDocument();

    rerender(
      <Command shouldFilter={false}>
        <CommandList>
          <PaletteActionRow
            action={action({ id: "open-archive", title: "Open Archive", shortcut: null })}
            onSelect={vi.fn()}
          />
        </CommandList>
      </Command>,
    );
    expect(screen.getByText("Open Archive")).toBeInTheDocument();
    expect(screen.queryByText("⌘1")).not.toBeInTheDocument();
  });

  it("withholds Alt+1..5 badges on Linux while Ground is mounted and River is present, keeping non-flag chords and unmounted Ground badges", () => {
    platformStore.setState({ desktop: { chord: "linux" } as DesktopVm });
    riverGroundStore.getState().setMounted(true);
    const { rerender } = renderInList(
      <>
        <PaletteActionRow
          action={action({ id: "open-inbox", title: "Open Inbox", shortcut: "Alt+1" })}
          onSelect={vi.fn()}
        />
        <PaletteActionRow
          action={action({ id: "open-approval", title: "Open Approval Pane", shortcut: "Alt+3" })}
          onSelect={vi.fn()}
        />
        <PaletteActionRow
          action={action({ id: "open-notes", title: "Open Notes", shortcut: "Alt+6" })}
          onSelect={vi.fn()}
        />
        <PaletteActionRow
          action={action({ id: "new-chat", title: "New Chat", shortcut: "Alt+N" })}
          onSelect={vi.fn()}
        />
      </>,
    );
    expect(screen.getByText("Open Inbox")).toBeInTheDocument();
    expect(screen.queryByText("Alt+1")).not.toBeInTheDocument();
    expect(screen.queryByText("Alt+3")).not.toBeInTheDocument();
    expect(screen.getByText("Alt+6")).toBeInTheDocument();
    expect(screen.getByText("Alt+N")).toBeInTheDocument();

    // When Ground is unmounted (Settings/Keeperbook/Companion), Alt+1..5 belong to the view shortcuts again.
    riverGroundStore.getState().setMounted(false);
    rerender(
      <Command shouldFilter={false}>
        <CommandList>
          <PaletteActionRow
            action={action({ id: "open-inbox", title: "Open Inbox", shortcut: "Alt+1" })}
            onSelect={vi.fn()}
          />
        </CommandList>
      </Command>,
    );
    expect(screen.getByText("Alt+1")).toBeInTheDocument();

    // When Ground is mounted again but River is hidden on Linux, Alt+1..5 also belong to views.
    riverGroundStore.getState().setMounted(true);
    homeStore.getState().applyHome(homeVm({ hiddenViews: [RIVER_VIEW] }));
    rerender(
      <Command shouldFilter={false}>
        <CommandList>
          <PaletteActionRow
            action={action({ id: "open-inbox", title: "Open Inbox", shortcut: "Alt+1" })}
            onSelect={vi.fn()}
          />
        </CommandList>
      </Command>,
    );
    expect(screen.getByText("Alt+1")).toBeInTheDocument();
  });
});
