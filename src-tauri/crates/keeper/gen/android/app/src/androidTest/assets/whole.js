// What a finger cannot press on this screen, one line each: a button that reaches past the screen or
// under one of the system's bars with no way to scroll it out, and one that lies wholly under another
// thing. `KeeperbookWalkTest` runs it at each size of the display and the text.
(() => {
  const inset = (side) =>
    Number.parseFloat(getComputedStyle(document.documentElement).getPropertyValue(`--safe-${side}`)) || 0;
  const edge = { left: inset("left"), top: inset("top"), right: innerWidth - inset("right"), bottom: innerHeight - inset("bottom") };
  const name = (e) =>
    (e.ariaLabel || e.innerText || e.placeholder || e.tagName).replace(/\s+/g, " ").trim().slice(0, 45);
  const seen = (e) => {
    const r = e.getBoundingClientRect();
    return (
      r.width > 1 &&
      r.height > 1 &&
      e.checkVisibility({ opacityProperty: true, visibilityProperty: true }) &&
      !e.closest("[inert],[aria-hidden=true]")
    );
  };
  const inside = (r) =>
    r.left >= edge.left - 1 && r.top >= edge.top - 1 && r.right <= edge.right + 1 && r.bottom <= edge.bottom + 1;
  const scrolls = (e) => {
    for (let p = e.parentElement; p; p = p.parentElement) {
      const s = getComputedStyle(p);
      if (/auto|scroll/.test(s.overflowY) && p.scrollHeight > p.clientHeight + 1) return true;
      if (/auto|scroll/.test(s.overflowX) && p.scrollWidth > p.clientWidth + 1) return true;
    }
    return false;
  };
  // Its own smaller buttons may lie on it: one free place of nine is enough for a finger.
  const free = (e) => {
    const r = e.getBoundingClientRect();
    return [0.5, 0.15, 0.85].some((x) =>
      [0.5, 0.15, 0.85].some((y) => {
        const top = document.elementFromPoint(r.x + r.width * x, r.y + r.height * y);
        return top !== null && (e.contains(top) || (e.labels && [...e.labels].some((l) => l.contains(top))));
      }),
    );
  };
  // One that is off lets a finger through.
  const off = (e) => e.matches(":disabled,[aria-disabled=true]");
  const faults = new Set();
  // What is open lies over the rest, which a finger cannot press then.
  const open = document.querySelector("[data-radix-popper-content-wrapper],[role=menu]") ?? document;
  for (const e of open.querySelectorAll("button,a[href],input,select,textarea,[role=button],[role=switch],[role=tab],[role^=menuitem]")) {
    if (!seen(e)) continue;
    if ((!inside(e.getBoundingClientRect()) || !free(e)) && scrolls(e)) {
      e.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
    }
    const r = e.getBoundingClientRect();
    if (!inside(r)) faults.add(`out of reach: ${name(e)} [${[r.left, r.top, r.right, r.bottom].map(Math.round)}]`);
    else if (!off(e) && !free(e)) faults.add(`covered: ${name(e)}`);
  }
  if (document.scrollingElement.scrollWidth > innerWidth + 1) faults.add("the page is wider than the screen");
  return [...faults].join("\n");
})();
