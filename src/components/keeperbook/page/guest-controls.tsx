/** The page's header and More as a frame's bar has them: names, icons, what is on, and what a press does. */
import type { PagePreferences } from "@/lib/keeperbook/ui/preferences";
import type { FileControl } from "@/lib/viewers/file-frame";
import { Icon } from "./icons";
import type { MoreActs } from "./more-panel";
import type { PageMenu } from "./page-header";
import { PEN_ONLY } from "./pen-panel";
import { PEN_ONLY_WORDS } from "./rail";
import { canZoom } from "./zoom-strip";

type OpenMenu = (menu: PageMenu, button: HTMLElement) => void;

export function barControls(of: {
  /** Nobody writes on it here: nothing to take back and no paper to choose. */
  readonly reading: boolean;
  readonly writable: boolean;
  readonly canUndo: boolean;
  readonly canRedo: boolean;
  /** `null` where the page shows its own zoom. */
  readonly percent: number | null;
  readonly paper: string;
  readonly menu: PageMenu | null;
  onUndo(back: boolean): void;
  onZoom(out: boolean): void;
  onFit(): void;
  onMenu: OpenMenu;
}): readonly FileControl[] {
  const { reading, writable, percent, paper } = of;
  const history = [
    { id: "undo", label: "Undo", back: true, can: of.canUndo, keys: "Control+Z" },
    {
      id: "redo",
      label: "Redo",
      back: false,
      can: of.canRedo,
      keys: "Control+Shift+Z",
    },
  ] as const;
  const written: readonly FileControl[] = history.map(({ id, label, back, can, keys }) => ({
    id,
    label,
    keys,
    group: "history",
    icon: <Icon name={id} />,
    disabled: !writable || !can,
    run: () => of.onUndo(back),
  }));
  const ruling: FileControl = {
    id: "paper",
    label: `Paper, ${paper}`,
    icon: <Icon name="paper" />,
    text: paper,
    disabled: !writable,
    opens: "dialog",
    run: (button) => of.onMenu("paper", button),
  };
  return [
    ...(reading ? [] : written),
    ...(percent === null
      ? []
      : [
          {
            id: "zoom-out",
            label: "Zoom out",
            keys: "-",
            group: "zoom",
            spare: true,
            icon: <Icon name="minus" className="size-4" />,
            disabled: !canZoom(percent, true),
            run: () => of.onZoom(true),
          },
          {
            id: "zoom-fit",
            label: `Fit width, ${percent}%`,
            keys: "0",
            group: "zoom",
            text: `${percent}%`,
            run: () => of.onFit(),
          },
          {
            id: "zoom-in",
            label: "Zoom in",
            keys: "= Plus",
            group: "zoom",
            spare: true,
            icon: <Icon name="plus" className="size-4" />,
            disabled: !canZoom(percent, false),
            run: () => of.onZoom(false),
          },
        ]),
    ...(reading ? [] : [ruling]),
  ];
}

export function moreControls(
  of: MoreActs & {
    readonly dark: boolean;
    readonly reading: boolean;
    readonly writable: boolean;
    readonly fingerDraws: boolean;
    readonly hands: boolean;
    readonly preferences: PagePreferences;
    onMenu: OpenMenu;
  },
): readonly FileControl[] {
  const { preferences, reading, writable, fingerDraws, hands, onNewPage } = of;
  const { penOnly, leftHanded, hideWhileWriting, follow } = preferences;
  const items: readonly (Omit<FileControl, "at"> | false)[] = [
    { id: "board", label: "Show as board", run: of.onBoard },
    writable && {
      id: "finger",
      label: "Draw with finger",
      pressed: fingerDraws,
      run: () => of.onFingerDraws(!fingerDraws),
    },
    !reading &&
      hands && {
        id: "pen-only",
        label: PEN_ONLY,
        hint: PEN_ONLY_WORDS,
        pressed: penOnly,
        run: () => of.onPenOnly(!penOnly),
      },
    !reading && {
      id: "left-handed",
      label: "Left-handed",
      pressed: leftHanded,
      run: () => of.onPrefer({ leftHanded: !leftHanded }),
    },
    !reading && {
      id: "hide-tools",
      label: "Hide tools while writing",
      pressed: hideWhileWriting,
      run: () => of.onPrefer({ hideWhileWriting: !hideWhileWriting }),
    },
    !reading && {
      id: "no-follow",
      label: "Disable automatic scrolling",
      pressed: !follow,
      run: () => of.onPrefer({ follow: !follow }),
    },
    { id: "theme", label: of.dark ? "Light paper" : "Dark paper", run: of.onTheme },
    {
      id: "contents",
      label: "Page contents",
      opens: "dialog",
      run: (button) => of.onMenu("contents", button),
    },
    onNewPage !== undefined && { id: "new-page", label: "New page", run: onNewPage },
  ];
  return items.flatMap((item) => (item === false ? [] : [{ ...item, at: "more" as const }]));
}
