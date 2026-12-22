import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { VisitControls } from "./visit-controls";

describe("VisitControls", () => {
  it("says what each returns to, by name and by key", () => {
    const onBack = vi.fn();
    const onForward = vi.fn();
    render(<VisitControls back="Work" forward="Messages" onBack={onBack} onForward={onForward} />);
    const back = screen.getByRole("button", { name: "Back to Work" });
    const forward = screen.getByRole("button", { name: "Forward to Messages" });
    expect(back).toHaveAttribute("title", "Back to Work");
    expect(back).toHaveAttribute("aria-keyshortcuts", "Alt+ArrowLeft [");
    expect(forward).toHaveAttribute("aria-keyshortcuts", "Alt+ArrowRight ]");
    fireEvent.click(back);
    expect(onBack).toHaveBeenCalledOnce();
    expect(onForward).not.toHaveBeenCalled();
    fireEvent.click(forward);
    expect(onForward).toHaveBeenCalledOnce();
  });

  it("stands disabled where there is nothing to return to", () => {
    const onBack = vi.fn();
    render(<VisitControls back={null} forward={null} onBack={onBack} onForward={() => {}} />);
    const back = screen.getByRole("button", { name: "Back" });
    expect(back).toBeDisabled();
    expect(screen.getByRole("button", { name: "Forward" })).toBeDisabled();
    fireEvent.click(back);
    expect(onBack).not.toHaveBeenCalled();
  });
});
