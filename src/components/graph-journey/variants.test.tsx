/**
 * A file and its variants on the map (graph-modules E09 S3, D-90): one row that says how many, each opened from
 * there, a new one made beside the main file, and nothing of it where a drive does not know variants.
 */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type { GraphViewNodeOutput } from "@/lib/core/gen/operations";
import { RIVER_DOMAIN, viewNode } from "../../../dev/river-fixture";
import { inboxCall, shapeVariants } from "../../../dev/river-inbox-fixture";
import { type RiverTransport, riverTransport } from "../../../dev/river-transport";
import { RIVER_MENU, VARIANT_ENTRIES } from "./pressed";
import RiverView from "./river-view";
import type { JourneyShell } from "./shell-port";

const opened = vi.fn<(node: string, drive: string) => void>();
const shell: JourneyShell = {
  openWindow: vi.fn(),
  canOpenFileWindow: () => false,
  LeafViewer: ({ node, domain }) => {
    opened(node.id, domain.domain);
    return <div role="dialog" aria-label={node.title} />;
  },
};

/** The folder of offers, walked to; `answer` goes before the drives' own. */
async function offers(answer?: (operation: string, input: unknown) => unknown) {
  shapeVariants();
  const transport: RiverTransport = riverTransport({
    keep: true,
    domains: [RIVER_DOMAIN],
    answer: (operation, input) => answer?.(operation, input) ?? inboxCall(operation, input),
  });
  resetCoreClientForTest(createCoreClient(transport));
  render(<RiverView shell={shell} />);
  for (const name of ["wiki", "Offers"]) {
    fireEvent.click(await screen.findByText(name, { selector: ".journey-face-name" }));
  }
  await screen.findByRole("link", { name: /^Prices/ });
  return transport;
}
const names = () =>
  [...document.querySelectorAll(".journey-face-name")].map((name) => name.textContent);
const number = (count: number) =>
  screen.findByRole("button", { name: `${count} variants of Harbor offer` });
const items = async (menu: string) =>
  within(await screen.findByRole("menu", { name: menu })).getAllByRole("menuitem");
async function rowMenu(row: RegExp) {
  fireEvent.contextMenu(screen.getByRole("link", { name: row }), { clientX: 200, clientY: 180 });
  return within(await screen.findByRole("menu"));
}
const asked = ({ calls }: RiverTransport, operation: string) =>
  calls.filter((call) => call.operation === operation).map(({ input }) => input);

afterEach(() => {
  opened.mockReset();
  resetCoreClientForTest();
});

describe("a file with two variants (E09-REQ-21)", () => {
  it("is one row of three, says so, and opens each", async () => {
    await offers();
    expect(names()).toEqual(["Harbor offer", "Prices", "Terms"]);
    expect(document.querySelector(".journey-face-total")).toHaveTextContent("3 files");
    expect(screen.getAllByRole("button", { name: /variants? of/ })).toHaveLength(1);
    const button = await number(2);
    fireEvent.click(button);
    const listed = await items("Variants of Harbor offer");
    expect(listed.map((one) => one.textContent)).toEqual([
      "Harbor offer for Ana",
      "Harbor offer for the ferry line",
    ]);
    fireEvent.click(listed[1]);
    await screen.findByRole("dialog", { name: "Harbor offer for the ferry line" });
    expect(opened).toHaveBeenLastCalledWith("o-ferry", RIVER_DOMAIN.domain);
  });

  it("closes the list with the press that opened it", async () => {
    await offers();
    const button = await number(2);
    fireEvent.click(button);
    await screen.findByRole("menu", { name: "Variants of Harbor offer" });
    fireEvent.click(button);
    await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
  });

  it("says that the variants could not be read", async () => {
    let fails = false;
    await offers((operation) => {
      if (fails && operation === "graph.view_node") {
        throw { code: "UNAVAILABLE", reason: "graph_unavailable", message: "", retryable: true };
      }
      return undefined;
    });
    const button = await number(2);
    fails = true;
    fireEvent.click(button);
    const menu = within(await screen.findByRole("menu"));
    expect(menu.getByText("keeper could not read the variants of this file.")).toBeInTheDocument();
  });
});

describe("making a variant (E09-REQ-20)", () => {
  it("asks for its name, puts it beside the main file and counts it", async () => {
    const transport = await offers();
    const menu = await rowMenu(/^Harbor offer/);
    expect(
      await menu.findByRole("menuitem", { name: "Variant: Harbor offer for Ana" }),
    ).toBeTruthy();
    fireEvent.click(menu.getByRole("menuitem", { name: "Make a variant…" }));
    const dialog = within(await screen.findByRole("dialog", { name: /Make a variant of/ }));
    const field = dialog.getByRole("textbox", { name: "Name of the variant" });
    await waitFor(() => expect(field).toHaveValue("Harbor offer .md"));
    expect(dialog.getByText(/kept beside “Harbor offer\.md”/)).toBeInTheDocument();

    fireEvent.change(field, { target: { value: "harbor offer for ana" } });
    fireEvent.click(dialog.getByRole("button", { name: "Create" }));
    expect(await dialog.findByRole("alert")).toHaveTextContent("already exists in this folder");
    expect(asked(transport, "graph.edit_version")).toEqual([]);

    fireEvent.change(field, { target: { value: "Harbor offer for Bea" } });
    fireEvent.click(dialog.getByRole("button", { name: "Create" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(await number(3)).toBeInTheDocument();
    expect(names()).toEqual(["Harbor offer", "Prices", "Terms"]);
    expect(asked(transport, "files.put")).toEqual([]);
  });

  it("is not offered where the drive does not know variants", async () => {
    await offers((operation, input) => {
      if (operation !== "graph.view_node") return undefined;
      const answer: GraphViewNodeOutput = viewNode(input as Parameters<typeof viewNode>[0]);
      return { ...answer, can_vary: false };
    });
    const menu = await rowMenu(/^Prices/);
    await VARIANT_ENTRIES.load();
    await RIVER_MENU.load();
    await waitFor(() => expect(menu.getByRole("menuitem", { name: "Copy name" })).toBeTruthy());
    expect(menu.queryByRole("menuitem", { name: /variant/i })).toBeNull();
  });
});
