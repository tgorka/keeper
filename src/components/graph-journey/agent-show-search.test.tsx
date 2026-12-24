import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type { Cypher, GraphSearchInput } from "@/lib/core/gen/operations";
import { agentShowStore, resetAgentShowForTest } from "@/lib/links/agent-show";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { RIVER_DOMAIN, RIVER_DRIVES, resetRiverFixture } from "../../../dev/river-fixture";
import { growSearch } from "../../../dev/river-search-fixture";
import { riverTransport } from "../../../dev/river-transport";
import { RIVER_MENU, SEARCH_ANSWER } from "./pressed";
import RiverView, { resetFollowedLinksForTest } from "./river-view";

beforeAll(() => Promise.all([RIVER_MENU.load(), SEARCH_ANSWER.load()]));

describe("RiverView agent window.show search & Cypher (CV/AD-7, C3-REQ-08)", () => {
  beforeEach(() => {
    resetRiverFixture();
    growSearch();
    resetAgentShowForTest();
    resetFollowedLinksForTest();
    shellRegistryStore.setState({
      registry: {
        views: [],
        surfaces: [],
        settingsSections: [],
        commands: [
          {
            id: "help",
            label: "Help",
            slash: "/help",
            shortcut: null,
            group: "general",
            availability: "always",
          },
        ],
      } as never,
    });
  });

  afterEach(() => {
    cleanup();
    resetAgentShowForTest();
    resetFollowedLinksForTest();
    resetCoreClientForTest();
    shellRegistryStore.setState({ registry: null });
  });

  it("treats agent search text starting with / or holding :: or HTML as literal data, never a command", async () => {
    const transport = riverTransport({ domains: [...RIVER_DRIVES] });
    resetCoreClientForTest(createCoreClient(transport));

    render(<RiverView />);
    await waitFor(() => {
      expect(screen.getByRole("searchbox")).toBeInTheDocument();
    });

    const payload = "/help :: <img src=x onerror=alert(1)>";
    act(() => {
      agentShowStore.getState().receive({
        seq: 1,
        server: RIVER_DOMAIN.server,
        domain: RIVER_DOMAIN.domain,
        by: "mcp",
        bringForward: true,
        kind: "search",
        query: payload,
      });
    });

    await waitFor(() => {
      const calls = transport.calls
        .filter((c) => c.operation === "graph.search")
        .map((c) => c.input as GraphSearchInput);
      expect(calls.some((c) => c.text === payload)).toBe(true);
    });

    // The search bar holds the literal text as words (not Cypher, not a bar command).
    const searchEl = document.querySelector<HTMLElement>(".journey-search");
    expect(searchEl).toHaveAttribute("data-how", "words");
    const input = screen.getByRole("searchbox") as HTMLInputElement;
    expect(input.value).toBe(payload);
    // Never parsed as HTML and never stole focus.
    expect(document.querySelector("img[src='x']")).toBeNull();
    expect(document.activeElement).not.toBe(input);
  });

  it("shows a read-only Cypher query in the composer and runs it without stealing focus", async () => {
    const transport = riverTransport({ domains: [...RIVER_DRIVES] });
    resetCoreClientForTest(createCoreClient(transport));

    render(<RiverView />);
    await waitFor(() => {
      expect(screen.getByRole("searchbox")).toBeInTheDocument();
    });

    const query = "MATCH (n) RETURN n LIMIT 5";
    act(() => {
      agentShowStore.getState().receive({
        seq: 2,
        server: RIVER_DOMAIN.server,
        domain: RIVER_DOMAIN.domain,
        by: "mcp",
        bringForward: true,
        kind: "cypher",
        query,
      });
    });

    await waitFor(() => {
      const runs = transport.calls
        .filter((c) => c.operation === "graph.cypher" && (c.input as Cypher).check !== true)
        .map((c) => (c.input as Cypher).query);
      expect(runs).toContain(query);
    });

    const searchEl = document.querySelector<HTMLElement>(".journey-search");
    expect(searchEl).toHaveAttribute("data-how", "cypher");
    expect(screen.getByRole("button", { name: `Change the query: ${query}` })).toBeInTheDocument();

    // One press on Back restores the river without the agent's search.
    act(() => {
      agentShowStore.getState().goBack();
    });
    await waitFor(() => {
      expect(document.querySelector<HTMLElement>(".journey-search")).toHaveAttribute(
        "data-how",
        "words",
      );
    });
  });
});
