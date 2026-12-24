/**
 * An address and what can be done with it (graph-modules E07 S1, D-83): a web page opens in the browser, by
 * mouse and by keyboard, and what nobody knows is shown and copied.
 */
import { openUrl } from "@tauri-apps/plugin-opener";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OUTSIDE } from "../../../dev/river-fixture";
import { SourceCard } from "./source-card";

vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn(async () => {}) }));
vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: () => () => {},
}));
const writeText = vi.fn(async () => {});
beforeEach(() => vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText } }));
afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

const OPEN = "Open in your browser";
const of = (kind: string) => {
  const node = OUTSIDE.find((one) => one.kind === kind);
  if (node === undefined) throw new Error(`the fixture has no ${kind}`);
  return node;
};
const show = (kind: string) => {
  const node = of(kind);
  const drawn = render(<SourceCard kind={node.kind} address={node.address} open={openUrl} />);
  expect(screen.getByText(node.address)).toBeInTheDocument();
  return { ...node, ...drawn };
};

describe("a web page's address (E07-REQ-03)", () => {
  it("opens once in the browser by the mouse, whole and unchanged", () => {
    const { address } = show("https");
    expect(openUrl).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: OPEN }));
    expect(openUrl).toHaveBeenCalledExactlyOnceWith(address);
  });

  it("opens once in the browser by the keyboard", async () => {
    const { address, container } = show("https");
    const button = screen.getByRole("button", { name: OPEN });
    button.focus();
    expect(button).toHaveFocus();
    // What a browser makes of Enter and of Space on a button: a click of no pointer.
    fireEvent.click(document.activeElement as Element, { detail: 0 });
    expect(openUrl).toHaveBeenCalledExactlyOnceWith(address);
    expect((await axe.run(container)).violations).toEqual([]);
  });

  it("says when the browser did not open, and can be tried again", async () => {
    vi.mocked(openUrl).mockRejectedValueOnce(new Error("no browser"));
    show("https");
    fireEvent.click(screen.getByRole("button", { name: OPEN }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "keeper could not open it in your browser.",
    );
    fireEvent.click(screen.getByRole("button", { name: OPEN }));
    await waitFor(() => expect(openUrl).toHaveBeenCalledTimes(2));
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("an address nothing here opens (E07-REQ-06)", () => {
  it("is shown with Copy, and has nothing to open", async () => {
    const { address } = show("carrier_pigeon");
    expect(screen.queryByRole("button", { name: OPEN })).toBeNull();
    expect(screen.queryByRole("link")).toBeNull();
    expect(screen.getAllByRole("button")).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Copy" }));
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Copied"));
    expect(writeText).toHaveBeenCalledExactlyOnceWith(address);
    expect(openUrl).not.toHaveBeenCalled();
  });

  it("says when it could not be copied", async () => {
    writeText.mockRejectedValueOnce(new Error("denied"));
    show("s3");
    fireEvent.click(screen.getByRole("button", { name: "Copy" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("keeper could not copy it.");
    expect(screen.getByRole("status")).toHaveTextContent("");
  });
});
