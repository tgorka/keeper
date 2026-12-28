/** The map's menus give the focus back to what opened them (0.14.2 E04-REQ-08). What stands in one has `places/visit-list.test.tsx`. */
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { MenuPartProps, RiverMenuState } from "./context-menu";
import { RiverContextMenu } from "./river-menu";

const chosen = vi.fn(() => document.activeElement?.textContent);
/** As the accounts are among the entries of Options. */
const SignOut = ({ leave }: MenuPartProps) => (
  <button type="button" role="menuitem" onClick={() => leave(chosen)}>
    Sign out…
  </button>
);
const MENU: RiverMenuState = {
  x: 0,
  y: 0,
  label: "Options",
  entries: [
    { kind: "item", id: "first", label: "New note", onSelect: () => {} },
    { kind: "part", id: "accounts", Part: SignOut },
  ],
};

/** As the map has it: the menu's part comes with the first press, so that it mounts open. */
function Opened() {
  const [menu, setMenu] = useState<RiverMenuState | null>(null);
  return (
    <>
      <button type="button" onClick={() => setMenu(MENU)}>
        Options
      </button>
      {menu !== null && <RiverContextMenu menu={menu} onClose={() => setMenu(null)} />}
    </>
  );
}

afterEach(() => {
  cleanup();
  chosen.mockClear();
});

describe.each([
  ["as it is shipped", false],
  ["in a development build, which runs its effects twice as it mounts", true],
])("a menu of the map, %s", (_, reactStrictMode) => {
  const open = () => {
    render(<Opened />, { reactStrictMode });
    const opener = screen.getByRole("button", { name: "Options" });
    opener.focus();
    fireEvent.click(opener);
    expect(screen.getByRole("menuitem", { name: "New note" })).toHaveFocus();
    return opener;
  };

  it("gives the focus back to what opened it by Escape", () => {
    const opener = open();
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape", code: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    expect(opener).toHaveFocus();
  });

  // The dialog that a part of it opens comes back to what had the focus then.
  it("has given it back when what was chosen in a part of it begins", () => {
    const opener = open();
    fireEvent.click(screen.getByRole("menuitem", { name: "Sign out…" }));
    expect(chosen).toHaveReturnedWith("Options");
    expect(opener).toHaveFocus();
  });
});
