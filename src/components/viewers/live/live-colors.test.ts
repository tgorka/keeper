import { describe, expect, it } from "vitest";
import { contrastRatio, PEER_PALETTE, peerColorFor } from "./live-colors";

describe("live peer color palette contrast (C6-REQ-14)", () => {
  it("keeps >= 4.5:1 WCAG AA contrast for every badge in both light and dark themes", () => {
    for (const color of PEER_PALETTE) {
      const lightRatio = contrastRatio(color.bgLight, color.fgLight);
      const darkRatio = contrastRatio(color.bgDark, color.fgDark);
      expect(lightRatio, `${color.id} light badge`).toBeGreaterThanOrEqual(4.5);
      expect(darkRatio, `${color.id} dark badge`).toBeGreaterThanOrEqual(4.5);

      // Caret vs white (light canvas) and vs dark slate (#0f172a) stays clearly visible (>= 3:1).
      expect(
        contrastRatio(color.caretLight, "#ffffff"),
        `${color.id} light caret`,
      ).toBeGreaterThanOrEqual(3.0);
      expect(
        contrastRatio(color.caretDark, "#0f172a"),
        `${color.id} dark caret`,
      ).toBeGreaterThanOrEqual(3.0);
    }
  });

  it("assigns a deterministic color per actor id", () => {
    expect(peerColorFor("person-a")).toEqual(peerColorFor("person-a"));
    const distinct = new Set(
      ["person-a", "person-b", "person-c", "person-d"].map((id) => peerColorFor(id).id),
    );
    expect(distinct.size).toBeGreaterThanOrEqual(2);
  });
});
