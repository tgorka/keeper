import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { BridgeCard } from "@/components/bridges/bridge-card";
import { TooltipProvider } from "@/components/ui/tooltip";
import { BRIDGE_HEALTH_LABEL } from "@/lib/bridges";
import type {
  BadgeStyle,
  BridgeHealth,
  BridgeNetworkVm,
  BridgeStatus,
  RiskTier,
} from "@/lib/ipc/client";
import { bridgeHealthStore } from "@/lib/stores/bridge-health";
import { homeStore } from "@/lib/stores/home";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { roomsStore } from "@/lib/stores/rooms";
import { homeVm } from "@/test/home-vm";

// The login Sheet opened on proceed calls the streaming IPC client on mount; stub
// it so the card tests never touch a real Tauri channel. A never-resolving start
// keeps the Sheet in its initial waiting state. `bridgeBotRoom` is mocked so the
// Manage → Open Bridge Bot chat action resolves a room id without a real Tauri call.
const bridgeBotRoomMock = vi.fn((_accountId: string, _networkId: string, _bot?: string) =>
  Promise.resolve("!bot:example.org"),
);
vi.mock("@/lib/ipc/client", () => ({
  startBridgeLogin: vi.fn(() => new Promise<number>(() => {})),
  submitBridgeLogin: vi.fn(() => Promise.resolve()),
  cancelBridgeLogin: vi.fn(() => Promise.resolve()),
  bridgeBotRoom: (...args: [string, string, string?]) => bridgeBotRoomMock(...args),
}));

const ACCOUNT_ID = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

function network(overrides: Partial<BridgeNetworkVm> = {}): BridgeNetworkVm {
  return {
    networkId: "matrix",
    name: "Matrix",
    glyph: "MX",
    tier: "low" satisfies RiskTier,
    tierLabel: "Low risk",
    badgeStyle: "secondary" satisfies BadgeStyle,
    requiresAck: false,
    ackCopy: null,
    ...overrides,
  };
}

const VOLATILE_ACK =
  "Connecting this network may violate its Terms of Service and risks account suspension or a ban. Expect login friction. Continue only if you accept that risk.";

const volatile = network({
  networkId: "instagram",
  name: "Instagram",
  glyph: "IG",
  tier: "volatile",
  tierLabel: "Volatile — opt-in",
  badgeStyle: "filledDisconnected",
  requiresAck: true,
  ackCopy: VOLATILE_ACK,
});

function renderCard(vm: BridgeNetworkVm, status: BridgeStatus = "configured", bot = "") {
  return render(
    <TooltipProvider>
      <BridgeCard network={vm} accountId={ACCOUNT_ID} bot={bot} status={status} />
    </TooltipProvider>,
  );
}

describe("BridgeCard", () => {
  beforeEach(() => {
    bridgeBotRoomMock.mockClear();
    // Reset the shared navigation stores so each assertion starts from a known state.
    primaryViewStore.getState().setView("bridges");
    roomsStore.getState().selectRoom(null);
    bridgeHealthStore.getState().reset();
  });

  /** Seed one session's live health into the store for `(ACCOUNT_ID, networkId, bot)`. */
  function seedHealth(networkId: string, health: BridgeHealth, bot = "") {
    bridgeHealthStore.getState().applySnapshot({
      sessions: [
        {
          accountId: ACCOUNT_ID,
          networkId,
          bot,
          networkName: networkId,
          health,
          lastCheckedMs: 1_720_000_000_000,
          detail: null,
        },
      ],
    });
  }

  it("renders the network name, glyph, and its data-driven risk-tier badge", () => {
    renderCard(network());
    expect(screen.getByText("Matrix")).toBeInTheDocument();
    expect(screen.getByText("MX")).toBeInTheDocument();
    expect(screen.getByText("Low risk")).toBeInTheDocument();
  });

  // DW-66: a Network already discovered `loggedIn` has nothing left to connect —
  // offering "Connect"/"Set up" would tell the user to redo what they already did.
  it("offers no Connect/Set up action for a loggedIn network (Manage is the affordance)", () => {
    renderCard(network(), "loggedIn");
    expect(screen.queryByRole("button", { name: /Connect|Set up|Re-link/ })).toBeNull();
    expect(screen.getByRole("button", { name: "Manage Matrix" })).toBeInTheDocument();
  });

  it("offers no Manage menu, whose one item opens a chat, while Chats is hidden", () => {
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox", "archive"] }));
    renderCard(network(), "loggedIn");
    expect(screen.queryByRole("button", { name: "Manage Matrix" })).toBeNull();
  });

  it("renders the discovery status word for each status", () => {
    const { rerender } = renderCard(network(), "loggedIn");
    expect(screen.getByText("Connected")).toBeInTheDocument();

    rerender(
      <TooltipProvider>
        <BridgeCard network={network()} accountId={ACCOUNT_ID} bot="" status="notLoggedIn" />
      </TooltipProvider>,
    );
    expect(screen.getByText("Action needed")).toBeInTheDocument();

    rerender(
      <TooltipProvider>
        <BridgeCard network={network()} accountId={ACCOUNT_ID} bot="" status="configured" />
      </TooltipProvider>,
    );
    expect(screen.getByText("Not set up")).toBeInTheDocument();
  });

  it("renders the maintenance-heavy badge label from the data", () => {
    renderCard(
      network({
        networkId: "whatsapp",
        name: "WhatsApp",
        glyph: "WA",
        tier: "maintenance",
        tierLabel: "Maintenance-heavy",
        badgeStyle: "outlineDegraded",
      }),
    );
    expect(screen.getByText("Maintenance-heavy")).toBeInTheDocument();
  });

  it("a low-risk Connect proceeds with NO ack dialog and opens the login Sheet", async () => {
    renderCard(network());
    fireEvent.click(screen.getByRole("button", { name: "Connect Matrix" }));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    // The native login Sheet opens directly (its title names the network).
    expect(await screen.findByRole("dialog", { name: /Connect Matrix/ })).toBeInTheDocument();
  });

  it("a volatile action opens the AlertDialog showing the ack copy and confirm label", async () => {
    renderCard(volatile);
    fireEvent.click(screen.getByRole("button", { name: "Set up Instagram" }));

    const dialog = await screen.findByRole("alertdialog");
    // The tier badge and the backend ack copy are both surfaced in the gate.
    expect(within(dialog).getByText("Volatile — opt-in")).toBeInTheDocument();
    expect(within(dialog).getByText(VOLATILE_ACK)).toBeInTheDocument();
    expect(
      within(dialog).getByRole("button", { name: "I understand the risk — connect" }),
    ).toBeInTheDocument();
  });

  it("confirming the volatile gate closes the ack dialog and opens the login Sheet", async () => {
    renderCard(volatile);
    fireEvent.click(screen.getByRole("button", { name: "Set up Instagram" }));

    const dialog = await screen.findByRole("alertdialog");
    fireEvent.click(
      within(dialog).getByRole("button", { name: "I understand the risk — connect" }),
    );

    await waitFor(() => {
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    });
    // Proceeding opens the native login Sheet for the connected network.
    expect(await screen.findByRole("dialog", { name: /Connect Instagram/ })).toBeInTheDocument();
  });

  it("cancelling the volatile gate aborts with no side effect (dialog closes)", async () => {
    renderCard(volatile);
    fireEvent.click(screen.getByRole("button", { name: "Set up Instagram" }));

    const dialog = await screen.findByRole("alertdialog");
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));

    await waitFor(() => {
      expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    });
  });

  it("Manage → Open Bridge Bot chat resolves the room and navigates to it", async () => {
    renderCard(network());
    // Radix DropdownMenu opens on pointer-down (not `click`) in jsdom.
    const trigger = screen.getByRole("button", { name: "Manage Matrix" });
    fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false });
    fireEvent.pointerUp(trigger, { button: 0 });

    const menu = await screen.findByRole("menu");
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Open Bridge Bot chat" }));

    // The escape hatch resolves the bot DM for this account × network …
    await waitFor(() => {
      // Matrix has no known bot, so the default is asked for.
      expect(bridgeBotRoomMock).toHaveBeenCalledWith(ACCOUNT_ID, "matrix", undefined);
    });
    // … then navigates: primary view → Inbox and the resolved room selected.
    await waitFor(() => {
      expect(primaryViewStore.getState().view).toBe("inbox");
      expect(roomsStore.getState().selected).toEqual({
        accountId: ACCOUNT_ID,
        roomId: "!bot:example.org",
      });
    });
  });

  // --- Live health (Story 6.5) ---------------------------------------------

  it("shows no live-health block when the session is not monitored", () => {
    renderCard(network(), "loggedIn");
    expect(screen.queryByTestId("bridge-health-word")).not.toBeInTheDocument();
    // The neutral placeholder dot is still present.
    expect(document.querySelector('[data-slot="bridge-health-dot"]')).toBeInTheDocument();
  });

  it("binds the live-health state word + dot from the store", () => {
    seedHealth("matrix", "healthy");
    renderCard(network(), "loggedIn");
    const word = screen.getByTestId("bridge-health-word");
    expect(word).toHaveTextContent("Connected");
    expect(screen.getByTestId("bridge-health-checked")).toHaveTextContent(/Checked/);
  });

  it("shows the disconnected-red left edge and a Re-link action when disconnected", async () => {
    seedHealth("matrix", "disconnected");
    renderCard(network(), "loggedIn");
    expect(screen.getByTestId("bridge-health-word")).toHaveTextContent("Disconnected");
    expect(document.querySelector('[data-slot="bridge-health-edge"]')).toBeInTheDocument();
    // The action re-links straight into the login stepper (no ack re-gate).
    fireEvent.click(screen.getByRole("button", { name: "Re-link Matrix" }));
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(await screen.findByRole("dialog", { name: /Connect Matrix/ })).toBeInTheDocument();
  });

  it("shows a degraded state word without the red edge", () => {
    seedHealth("matrix", "degraded");
    renderCard(network(), "loggedIn");
    expect(screen.getByTestId("bridge-health-word")).toHaveTextContent("Action needed");
    expect(document.querySelector('[data-slot="bridge-health-edge"]')).not.toBeInTheDocument();
  });

  // E01-REQ-22: a hosted and a self-hosted bridge of one network are two cards.
  describe("bridge instances", () => {
    const discord = network({ networkId: "discord", name: "Discord", glyph: "DC" });

    it("marks a self-hosted bridge and not a hosted one", () => {
      const { unmount } = renderCard(discord, "loggedIn", "sh-discordbot");
      expect(screen.getByText("Self-hosted")).toBeInTheDocument();
      unmount();
      renderCard(discord, "loggedIn", "discordbot");
      expect(screen.queryByText("Self-hosted")).toBeNull();
    });

    it("shows each Discord card its own health", async () => {
      bridgeHealthStore.getState().applySnapshot({
        sessions: [
          {
            accountId: ACCOUNT_ID,
            networkId: "discord",
            bot: "discordbot",
            networkName: "Discord",
            health: "healthy",
            lastCheckedMs: 1_720_000_000_000,
            detail: null,
          },
          {
            accountId: ACCOUNT_ID,
            networkId: "discord",
            bot: "sh-discordbot",
            networkName: "Discord",
            health: "disconnected",
            lastCheckedMs: 1_720_000_000_000,
            detail: null,
          },
        ],
      });
      const { container } = render(
        <TooltipProvider>
          <BridgeCard network={discord} accountId={ACCOUNT_ID} bot="discordbot" status="loggedIn" />
          <BridgeCard
            network={discord}
            accountId={ACCOUNT_ID}
            bot="sh-discordbot"
            status="loggedIn"
          />
        </TooltipProvider>,
      );
      const card = (bot: string) => {
        const el = container.querySelector<HTMLElement>(`[data-bot="${bot}"]`);
        if (el === null) {
          throw new Error(`no card for ${bot}`);
        }
        return el;
      };
      expect(within(card("discordbot")).getByTestId("bridge-health-word")).toHaveTextContent(
        BRIDGE_HEALTH_LABEL.healthy,
      );
      expect(within(card("sh-discordbot")).getByTestId("bridge-health-word")).toHaveTextContent(
        BRIDGE_HEALTH_LABEL.disconnected,
      );
      // Only the dead one offers Re-link, named apart from the hosted card.
      const relink = within(card("sh-discordbot")).getByRole("button", {
        name: "Re-link Discord (self-hosted)",
      });
      expect(within(card("discordbot")).queryByRole("button", { name: /Re-link/ })).toBeNull();
      expect(
        within(card("discordbot")).getByRole("button", { name: "Manage Discord" }),
      ).toBeInTheDocument();

      // Login drives the hosted bot, so a self-hosted Re-link opens that instance's
      // own bot chat — never the login sheet.
      fireEvent.click(relink);
      await waitFor(() => {
        expect(bridgeBotRoomMock).toHaveBeenCalledWith(ACCOUNT_ID, "discord", "sh-discordbot");
      });
      expect(screen.queryByRole("dialog")).toBeNull();
    });

    it("never opens the login sheet from a self-hosted card's Set up", async () => {
      renderCard(discord, "notLoggedIn", "sh-discordbot");
      fireEvent.click(screen.getByRole("button", { name: "Connect Discord (self-hosted)" }));
      await waitFor(() => {
        expect(bridgeBotRoomMock).toHaveBeenCalledWith(ACCOUNT_ID, "discord", "sh-discordbot");
      });
      expect(screen.queryByRole("dialog")).toBeNull();
    });

    it("asks for the risk before a self-hosted volatile bridge's bot chat", async () => {
      renderCard(volatile, "configured", "sh-instagrambot");
      const setUp = () =>
        fireEvent.click(screen.getByRole("button", { name: "Set up Instagram (self-hosted)" }));
      setUp();
      const dialog = await screen.findByRole("alertdialog", {
        name: "Connect Instagram (self-hosted)?",
      });
      expect(within(dialog).getByText(VOLATILE_ACK)).toBeInTheDocument();
      fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
      await waitFor(() => {
        expect(screen.queryByRole("alertdialog")).toBeNull();
      });
      expect(bridgeBotRoomMock).not.toHaveBeenCalled();

      setUp();
      fireEvent.click(
        within(await screen.findByRole("alertdialog")).getByRole("button", {
          name: "I understand the risk — connect",
        }),
      );
      await waitFor(() => {
        expect(bridgeBotRoomMock).toHaveBeenCalledWith(ACCOUNT_ID, "instagram", "sh-instagrambot");
        expect(primaryViewStore.getState().view).toBe("inbox");
      });
      expect(screen.queryByRole("alertdialog")).toBeNull();
      // The hosted bot's login sheet never opens here.
      expect(screen.queryByRole("dialog")).toBeNull();
    });

    it("re-links a self-hosted volatile bridge without asking for the risk again", async () => {
      seedHealth("instagram", "disconnected", "sh-instagrambot");
      renderCard(volatile, "loggedIn", "sh-instagrambot");
      fireEvent.click(screen.getByRole("button", { name: "Re-link Instagram (self-hosted)" }));
      expect(screen.queryByRole("alertdialog")).toBeNull();
      await waitFor(() => {
        expect(bridgeBotRoomMock).toHaveBeenCalledWith(ACCOUNT_ID, "instagram", "sh-instagrambot");
      });
    });

    it("opens the instance's own Bridge Bot chat", async () => {
      renderCard(discord, "loggedIn", "sh-discordbot");
      const trigger = screen.getByRole("button", { name: "Manage Discord (self-hosted)" });
      fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false });
      fireEvent.pointerUp(trigger, { button: 0 });
      const menu = await screen.findByRole("menu");
      fireEvent.click(within(menu).getByRole("menuitem", { name: "Open Bridge Bot chat" }));
      await waitFor(() => {
        expect(bridgeBotRoomMock).toHaveBeenCalledWith(ACCOUNT_ID, "discord", "sh-discordbot");
      });
    });
  });
});
