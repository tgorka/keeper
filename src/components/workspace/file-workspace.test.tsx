import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { FileWorkspace } from "./file-workspace";

describe("FileWorkspace (story 1.3, CV/AD-8)", () => {
  it("renders a full-frame region with no aside slot when no chat panel is docked", () => {
    render(
      <FileWorkspace label="Harbor walk">
        <div>File contents</div>
      </FileWorkspace>,
    );
    const workspace = screen.getByRole("region", { name: "Harbor walk" });
    expect(workspace).toHaveAttribute("data-slot", "file-workspace");
    expect(workspace.querySelector('[data-slot="file-workspace-main"]')).toHaveTextContent(
      "File contents",
    );
    expect(workspace.querySelector('[data-slot="file-workspace-aside"]')).toBeNull();
  });

  it("renders the right-hand docked aside slot beside the file pane for story 1.5", () => {
    render(
      <FileWorkspace label="Harbor walk" aside={<aside aria-label="Chat">Docked chat</aside>}>
        <div>File contents</div>
      </FileWorkspace>,
    );
    const workspace = screen.getByTestId("file-workspace");
    expect(workspace.querySelector('[data-slot="file-workspace-main"]')).toHaveTextContent(
      "File contents",
    );
    expect(workspace.querySelector('[data-slot="file-workspace-aside"]')).toHaveTextContent(
      "Docked chat",
    );
  });
});
