/** Build the menu from the map as it stood at the press. The labels, icons and actions travel
 * with the menu, so opening a map never needs them. The file bar uses the smaller renderer alone. */
import {
  AppWindow,
  BookOpen,
  Copy,
  FilePlus,
  Files,
  FolderOpen,
  FolderPlus,
  Globe,
  Info,
  Link2,
  ListFilter,
  MapPin,
  MessageCircle,
  MessageCirclePlus,
  Package,
  PanelLeft,
  Pencil,
  Pin as PinIcon,
  PinOff,
  ScrollText,
  Search,
  Sparkles,
  Sun,
  Trash2,
  Zap,
} from "lucide-react";
import { useMemo } from "react";
import type { CoreClient } from "@/lib/core";
import type { DomainVm, GraphRiverNodeVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { nodeLink } from "@/lib/links/keeper-link";
import { lineStore } from "@/lib/places/line-now";
import type { RoomOnRiver } from "@/lib/room/ground";
import { LIGHT_LABEL } from "./ambience.ts";
import { ASK_ABOUT, askAboutHint, canAskAbout } from "./ask-gate";
import { type AskNodeResolution, resolveAtlasNode, resolveSearchHit } from "./ask-target";
import {
  type Atlas,
  type AtlasFrame,
  driveKey,
  type FinderHit,
  type Place,
  type SearchHit,
} from "./atlas";
import type { RiverMenuEntry, RiverMenuState } from "./context-menu";
import { DriveMark } from "./drive-marks";
import type { JourneyActionRequest } from "./journey-action-dialog";
import { pathTo } from "./layout";
import { openNodeWindow } from "./new-window";
import { type FileOpenMode, fileOpenMenuItems } from "./open-file-mode";
import type { Flag } from "./places/flags";
import { PlaceGlyph } from "./places/icons";
import type { Pinning, Places, usePinning } from "./places/use-places";
import {
  NODE_COMPANION_ENTRIES,
  type PressedPart,
  pressedPart,
  TOPIC_ENTRIES,
  usePressed,
  VARIANT_ENTRIES,
} from "./pressed";
import { RiverContextMenu } from "./river-menu";
import { hitTitle } from "./search-found";
import type { SearchQuestion } from "./search-question";
import type { JourneyShell } from "./shell-port";
import type { StonePlace } from "./stone";
import type { TalkState } from "./talk/talk-host";
import type { TopicAsk } from "./topics";
import type { Ambience } from "./use-ambience";
import type { River } from "./use-river";
import type { VariantActs } from "./variant-entries";

const logRiverFailure = logFailure("journey.river");
/** The map has no mask among its icons: incognito is the person's own. */
const NEED_ICON = {
  recording: "mic",
  silent: "warning",
  stands: "warning",
  "sign-in": "warning",
  blocked: "warning",
  "account-offline": "warning",
  offline: "warning",
  sync: "warning",
  incognito: "person",
} as const;

interface MenuTools {
  atlas: Atlas | null;
  frame: AtlasFrame | null;
  current: GraphRiverStoneVm | null;
  client: CoreClient;
  shell: JourneyShell | undefined;
  places: Places;
  river: River;
  onMap(places: readonly Place[]): Place[];
  windowsOpen: boolean;
  fileWindowsOpen: boolean;
  openInWindowDefault: boolean;
  canOpen(node: GraphRiverNodeVm): boolean;
  openViewer(
    node?: GraphRiverNodeVm,
    path?: readonly GraphRiverNodeVm[],
    mode?: FileOpenMode,
  ): void;
  newWindow(id?: string): void;
  jump(node: GraphRiverNodeVm, depth: number): void;
  activate(id: string, place: StonePlace): void;
  selectFile(
    id: string,
    holder: string,
    node: GraphRiverNodeVm,
    path?: readonly GraphRiverNodeVm[],
  ): void;
  pick(hit: FinderHit): void;
  startFilter(): void;
  filterStone(id: string, place: StonePlace, here: boolean): void;
  inspectStone(): void;
  createIn(
    kind: "create-file" | "add-files" | "create-folder" | "add-page",
    node: GraphRiverNodeVm,
  ): void;
  change(kind: "rename" | "delete" | "leave-out" | "export", node: GraphRiverNodeVm): void;
  writeRules(node: GraphRiverNodeVm): void;
  pinOf(node: GraphRiverNodeVm): Pinning;
  pinning: ReturnType<typeof usePinning>;
  goFlag(slot: number): void;
  openActionDialog(req: JourneyActionRequest): void;
  refuse(sentence: string | null): void;
  askTopic(asked: TopicAsk): void;
  setInspector(open: boolean): void;
  inspectorOpen: boolean;
  ambience: Ambience;
  talk: TalkState | null;
  room: RoomOnRiver | null;
  askBeside: boolean;
  goPlace(id: string): void;
  within: string;
  searchChord: string;
  openSearch(): void;
  canOpenFound(hit: SearchHit): boolean;
  openFound(hit: SearchHit): void;
  inspectFound(hit: SearchHit): void;
  showOnMap(hit: FinderHit, drive: DomainVm): void;
  pickFound(id: string): void;
  askAgain(part: Partial<SearchQuestion>): void;
  askNode(
    resolution: AskNodeResolution,
    options?: { keyboard?: boolean; activationKey?: string },
  ): void;
  inspectorChoice: { nodeId: string | null; at: Place | null; open: boolean };
  linuxAskShortcuts: boolean;
}

function menuFor({
  atlas,
  frame,
  current,
  client,
  shell,
  onMap,
  places,
  river,
  windowsOpen,
  fileWindowsOpen,
  openInWindowDefault,
  canOpen,
  openViewer,
  newWindow,
  jump,
  activate,
  selectFile,
  pick,
  startFilter,
  createIn,
  change,
  writeRules,
  pinOf,
  pinning,
  goFlag,
  openActionDialog,
  refuse,
  askTopic,
  setInspector,
  inspectorOpen,
  ambience,
  talk: rawTalk,
  room,
  askBeside,
  goPlace,
  within,
  searchChord,
  canOpenFound,
  openFound,
  inspectFound,
  showOnMap,
  pickFound,
  askAgain,
  openSearch,
  inspectStone,
  filterStone,
  askNode,
  inspectorChoice,
  linuxAskShortcuts,
}: MenuTools) {
  const windows = places.byId.get("windows")?.ties;
  const talk =
    rawTalk === null
      ? null
      : room === null || askBeside
        ? rawTalk
        : {
            ...rawTalk,
            label: `Ask ${rawTalk.name}`,
            shortcut: undefined,
            turn: () => room.door.leave(() => rawTalk.ask()),
          };
  const { shown } = river;
  // Where the map is only read, no menu has a way to change it (`lib/viewers/may-change.ts`).
  const mayChange = shell?.changes !== false;
  const topicsOf = async (
    node: GraphRiverNodeVm,
    asking: CoreClient = client,
  ): Promise<RiverMenuEntry[]> => {
    if (!mayChange) return [];
    await TOPIC_ENTRIES.load();
    const at = atlas === null || atlas.isRoot(node.id) ? [] : onMap(atlas.placesOf(node.id));
    return (await TOPIC_ENTRIES.get()?.(asking, at, node, askTopic)) ?? [];
  };
  const companionNodeOf = async (
    node: GraphRiverNodeVm,
    asking: CoreClient = client,
  ): Promise<RiverMenuEntry[]> => {
    if (shell?.conversation === undefined && shell?.promote === undefined) return [];
    await NODE_COMPANION_ENTRIES.load();
    const at = atlas === null || atlas.isRoot(node.id) ? [] : onMap(atlas.placesOf(node.id));
    return (
      (await NODE_COMPANION_ENTRIES.get()?.(asking, at, node, shell?.conversation, shell?.promote, {
        openChat: (req) => openActionDialog({ kind: "chat", ...req }),
        openPromote: (req) => openActionDialog({ kind: "promote", ...req }),
        refuse,
      })) ?? []
    );
  };
  const topicEntry = (node: GraphRiverNodeVm): RiverMenuEntry => ({
    kind: "later",
    id: "topics",
    load: async () => {
      const all = await Promise.allSettled([companionNodeOf(node), topicsOf(node)]);
      return all.flatMap((one) => (one.status === "fulfilled" ? one.value : []));
    },
  });
  const variantsOf = async (
    node: GraphRiverNodeVm,
    path?: readonly GraphRiverNodeVm[],
    asking: CoreClient = client,
  ): Promise<RiverMenuEntry[]> => {
    await VARIANT_ENTRIES.load();
    if (atlas === null) return [];
    const acts: VariantActs = {
      open: (one, { drive }) => openViewer({ ...one, id: atlas.idOf(drive, one.id) }, path),
      ...(shell === undefined || !mayChange
        ? {}
        : {
            make: (at: readonly Place[]) => openActionDialog({ kind: "variant", node, places: at }),
          }),
    };
    return (
      (await VARIANT_ENTRIES.get()?.variantEntries(asking, onMap(atlas.placesOf(node.id)), acts)) ??
      []
    );
  };
  const laterEntry = (
    node: GraphRiverNodeVm,
    path?: readonly GraphRiverNodeVm[],
  ): RiverMenuEntry => {
    if (node.kind === "Collection" || node.source !== undefined) return topicEntry(node);
    return {
      kind: "later",
      id: "file",
      load: async () => {
        await VARIANT_ENTRIES.load().catch(logRiverFailure);
        const asking = VARIANT_ENTRIES.get()?.askingOnce(client) ?? client;
        const all = await Promise.allSettled([
          companionNodeOf(node, asking),
          variantsOf(node, path, asking),
          topicsOf(node, asking),
        ]);
        return all.flatMap((one) => (one.status === "fulfilled" ? one.value : []));
      },
    };
  };
  const askAvailable = canAskAbout(shell?.conversation);
  const askEntry = (resolution: AskNodeResolution, id = "ask-about"): RiverMenuEntry[] => {
    if (!askAvailable || resolution.kind === "none") return [];
    const target = resolution.kind === "target" ? resolution.target : null;
    return [
      {
        kind: "item",
        id,
        label: ASK_ABOUT,
        icon: <MessageCirclePlus className="size-3.5" />,
        hint: target?.merged ? target.domain : undefined,
        title: askAboutHint({
          domain: target?.domain,
          merged: target?.merged,
          linux: linuxAskShortcuts,
        }),
        shortcut: linuxAskShortcuts ? "Alt A" : undefined,
        keyShortcuts: linuxAskShortcuts ? "Alt+A" : undefined,
        onSelect: (meta) => askNode(resolution, meta),
      },
    ];
  };
  const ofFlag = (flag: Flag): RiverMenuEntry[] => {
    const { slot } = flag;
    return [
      {
        kind: "item",
        id: "flag-go",
        label: `Go to ${flag.title}`,
        icon: <MapPin className="size-3.5" />,
        disabled: flag.away !== null || flag.here,
        onSelect: () => goFlag(slot),
      },
      {
        kind: "item",
        id: "flag-down",
        label: "Take the flag down",
        icon: <PlaceGlyph icon="flag-down" className="size-3.5" />,
        onSelect: () => void pinning.lower(slot),
      },
      {
        kind: "item",
        id: "flag-unpin",
        label: "Unpin",
        icon: <PinOff className="size-3.5" />,
        onSelect: () => {
          const pin = places.doc?.pins[slot];
          if (pin != null) void pinning.unpin(pin);
        },
      },
      { kind: "separator", id: "sep-flag" },
      // By the key that goes there: where it stands is another place in a wide map than in a narrow one.
      ...places.flags.flatMap((_, to): RiverMenuEntry[] =>
        to === slot
          ? []
          : [
              {
                kind: "item",
                id: `flag-to-${to}`,
                label: `Move to Alt ${to + 1}`,
                onSelect: () => void pinning.move(slot, to),
              },
            ],
      ),
    ];
  };
  const pinEntry = (what: Pinning | null): RiverMenuEntry[] => {
    if (what === null || places.doc === null) return [];
    const pinned = places.held(what.pin, what.links) !== null;
    return [
      {
        kind: "item",
        id: `pin-${what.title}`,
        label: `${pinned ? "Unpin" : "Pin"} ${what.title}`,
        icon: pinned ? <PinOff className="size-3.5" /> : <PinIcon className="size-3.5" />,
        onSelect: () => void pinning.toggle(what),
      },
    ];
  };
  const copyText = (value: string) => {
    void navigator.clipboard?.writeText(value).catch(logRiverFailure);
  };
  const copyEntries = (node: GraphRiverNodeVm): RiverMenuEntry[] => [
    { kind: "separator", id: "sep-copy" },
    {
      kind: "item",
      id: "copy-title",
      label: "Copy name",
      icon: <Copy className="size-3.5" />,
      onSelect: () => copyText(node.title),
    },
    {
      kind: "item",
      id: "copy-link",
      label: "Copy keeper link",
      icon: <Copy className="size-3.5" />,
      onSelect: () => copyText(node.link),
    },
  ];
  const createEntries = (id: string, node: GraphRiverNodeVm): RiverMenuEntry[] =>
    !mayChange
      ? []
      : [
          {
            kind: "item",
            id: `${id}new-file`,
            label: `New file in ${node.title}…`,
            icon: <FilePlus className="size-3.5" />,
            onSelect: () => createIn("create-file", node),
          },
          {
            kind: "item",
            id: `${id}add-files`,
            label: `Add files to ${node.title}…`,
            icon: <Files className="size-3.5" />,
            onSelect: () => createIn("add-files", node),
          },
          {
            kind: "item",
            id: `${id}new-folder`,
            label: `New folder in ${node.title}…`,
            icon: <FolderPlus className="size-3.5" />,
            onSelect: () => createIn("create-folder", node),
          },
          {
            kind: "item",
            id: `${id}add-page`,
            label: `Add a web page to ${node.title}…`,
            icon: <Globe className="size-3.5" />,
            renamed: async () => {
              const drives =
                atlas === null ? [] : onMap(atlas.foldersOf(node.id)).map((at) => at.drive);
              const { oneTakesPrograms } = await import("@/lib/sources/takes");
              return (await oneTakesPrograms(client, drives))
                ? `Add an address to ${node.title}…`
                : null;
            },
            onSelect: () => createIn("add-page", node),
          },
        ];
  /** To the window that shows `node` already, in whichever of its drives. */
  const windowEntry = (node: GraphRiverNodeVm): RiverMenuEntry[] => {
    const links = new Set(
      atlas?.placesOf(node.id).map((place) => nodeLink(place.drive.domain, place.id)),
    );
    const { run } = windows?.find(({ link, run }) => run !== undefined && links.has(link)) ?? {};
    if (run === undefined) return [];
    return [
      {
        kind: "item",
        id: "go-window",
        label: "Go to its window",
        icon: <AppWindow className="size-3.5" />,
        onSelect: run,
      },
    ];
  };
  /** What the person tells whoever works in a place, the root too (D-92). */
  const rulesEntry = (node: GraphRiverNodeVm): RiverMenuEntry[] =>
    !mayChange
      ? []
      : [
          {
            kind: "item",
            id: "rules",
            label: "Rules for agents…",
            icon: <ScrollText className="size-3.5" />,
            onSelect: () => writeRules(node),
          },
        ];
  /** A copy of the place and all below it, for others (D-96): keeper's app window alone has it. */
  const exportEntry = (node: GraphRiverNodeVm): RiverMenuEntry[] =>
    shell?.pickFolder === undefined || node.kind !== "Collection"
      ? []
      : [
          {
            kind: "item",
            id: "export",
            label: "Export as a bundle…",
            icon: <Package className="size-3.5" />,
            onSelect: () => change("export", node),
          },
        ];
  const changeEntries = (id: string, node: GraphRiverNodeVm): RiverMenuEntry[] =>
    !mayChange || frame?.path[0]?.id === node.id
      ? []
      : [
          ...(shell?.leftOut && node.kind === "Collection"
            ? [
                {
                  kind: "item" as const,
                  id: `leave-out-${id}`,
                  label: "Leave out of the search…",
                  icon: <Search className="size-3.5" />,
                  onSelect: () => change("leave-out", node),
                },
              ]
            : []),
          {
            kind: "item",
            id: `rename-${id}`,
            label: "Rename…",
            icon: <Pencil className="size-3.5" />,
            onSelect: () => change("rename", node),
          },
          {
            kind: "item",
            id: `delete-${id}`,
            label: "Delete…",
            icon: <Trash2 className="size-3.5" />,
            onSelect: () => change("delete", node),
          },
        ];

  const pathOfRow = (stoneId: string) => (frame === null ? undefined : pathTo(frame, stoneId));
  const stone = (stone: GraphRiverStoneVm, place: StonePlace): RiverMenuEntry[] => {
    const isCurrent = frame !== null && stone.node.id === frame.focus;
    const askResolution = resolveAtlasNode(stone.node.id, stone.node.title, {
      atlas,
      hidden: shown.hidden,
      inspectorChoice,
    });
    const entries: RiverMenuEntry[] = [
      {
        kind: "item",
        id: "open-or-inspect",
        label: isCurrent ? `Inspect ${stone.node.title}` : `Open ${stone.node.title}`,
        icon: isCurrent ? <Info className="size-3.5" /> : <FolderOpen className="size-3.5" />,
        onSelect: () => {
          if (!isCurrent) activate(stone.node.id, place);
          else {
            inspectStone();
          }
        },
      },
      ...askEntry(askResolution),
    ];
    if (windowsOpen) {
      entries.push({
        kind: "item",
        id: "new-window",
        label: "Open in new window",
        icon: <AppWindow className="size-3.5" />,
        shortcut: "Ctrl ↵",
        onSelect: () => newWindow(stone.node.id),
      });
    }
    entries.push(
      ...windowEntry(stone.node),
      {
        kind: "item",
        id: "filter-here",
        label: `Filter inside ${stone.node.title}`,
        icon: <Search className="size-3.5" />,
        onSelect: () => {
          filterStone(stone.node.id, place, isCurrent);
        },
      },
      ...pinEntry(atlas?.isRoot(stone.node.id) === true ? null : pinOf(stone.node)),
      ...(mayChange ? [{ kind: "separator" as const, id: "sep-manage" }] : []),
      ...createEntries("", stone.node),
      ...rulesEntry(stone.node),
      ...exportEntry(stone.node),
      ...changeEntries("stone", stone.node),
      ...copyEntries(stone.node),
      topicEntry(stone.node),
    );
    return entries;
  };
  const row = (node: GraphRiverNodeVm, stoneId: string, hit?: FinderHit): RiverMenuEntry[] => {
    const isCollection = node.kind === "Collection";
    const entries: RiverMenuEntry[] = [];
    if (!isCollection && canOpen(node)) {
      const leafPath = hit?.path ?? (frame !== null ? pathTo(frame, stoneId) : undefined);
      entries.push(
        ...fileOpenMenuItems({
          idPrefix: "open-file-",
          canOpenWindow: fileWindowsOpen && node.source === undefined,
          openInWindowDefault,
          insideIcon: <BookOpen className="size-3.5" />,
          windowIcon: <AppWindow className="size-3.5" />,
          onOpenInside: () => openViewer(node, leafPath, "inside"),
          onOpenWindow: () => openViewer(node, leafPath, "window"),
        }),
      );
    } else if (isCollection) {
      entries.push({
        kind: "item",
        id: "go-collection",
        label: `Open ${node.title}`,
        icon: <FolderOpen className="size-3.5" />,
        onSelect: () => {
          if (hit) pick(hit);
          else activate(node.id, "right");
        },
      });
    }
    entries.push(
      ...windowEntry(node),
      {
        kind: "item",
        id: "inspect-row",
        label: "Inspect",
        icon: <Info className="size-3.5" />,
        onSelect: () => {
          selectFile(node.id, stoneId, node, hit?.path);
          setInspector(true);
        },
      },
      ...askEntry(
        resolveAtlasNode(node.id, node.title, {
          atlas,
          hidden: shown.hidden,
          inspectorChoice,
        }),
      ),
      {
        kind: "item",
        id: "incoming-links",
        label: river.asked.selected === node.id ? "Hide incoming links" : "Show incoming links",
        icon: <Link2 className="size-3.5" />,
        onSelect: () => {
          selectFile(node.id, stoneId, node, hit?.path);
          river.showIncoming(river.asked.selected === node.id ? null : node.id);
        },
      },
      ...pinEntry(pinOf(node)),
      ...(mayChange ? [{ kind: "separator" as const, id: "sep-manage" }] : []),
      ...(isCollection ? [...createEntries("row-", node), ...rulesEntry(node)] : []),
      ...changeEntries("row", node),
      ...copyEntries(node),
      laterEntry(node, hit?.path ?? pathOfRow(stoneId)),
    );
    return entries;
  };
  const crumb = (node: GraphRiverNodeVm, crumbDepth: number): RiverMenuEntry[] => {
    const askResolution = resolveAtlasNode(node.id, node.title, {
      atlas,
      hidden: shown.hidden,
      inspectorChoice,
    });
    const entries: RiverMenuEntry[] = [
      {
        kind: "item",
        id: "jump-crumb",
        label: `Go to ${node.title}`,
        icon: <FolderOpen className="size-3.5" />,
        onSelect: () => jump(node, crumbDepth),
      },
      ...askEntry(askResolution, "crumb-ask-about"),
    ];
    if (windowsOpen) {
      entries.push({
        kind: "item",
        id: "crumb-window",
        label: "Open in new window",
        icon: <AppWindow className="size-3.5" />,
        onSelect: () => void openNodeWindow(node, shell?.openWindow ?? null),
      });
    }
    entries.push(...copyEntries(node).filter((entry) => entry.id !== "copy-title"));
    return entries;
  };
  const found = (hit: SearchHit): RiverMenuEntry[] => {
    const { placed, file } = hit;
    const folder = placed?.node.kind === "Collection" ? placed.node : null;
    /** What "this folder" is: the folder itself, or the one that holds the file. */
    const under = folder ?? placed?.collection ?? null;
    const link = placed?.node.link ?? file?.link ?? "";
    const openEntries: RiverMenuEntry[] =
      folder !== null
        ? [
            {
              kind: "item",
              id: "found-open",
              label: "Open",
              icon: <FolderOpen className="size-3.5" />,
              shortcut: "↵",
              onSelect: () => openFound(hit),
            },
            ...(windowsOpen
              ? [
                  {
                    kind: "item" as const,
                    id: "found-window",
                    label: "Open in a window",
                    icon: <AppWindow className="size-3.5" />,
                    shortcut: "Ctrl ↵",
                    onSelect: () => void openNodeWindow(folder, shell?.openWindow ?? null),
                  },
                ]
              : []),
          ]
        : canOpenFound(hit)
          ? placed !== null && placed.node.source === undefined
            ? fileOpenMenuItems({
                idPrefix: "found-",
                canOpenWindow: fileWindowsOpen,
                openInWindowDefault,
                insideIcon: <BookOpen className="size-3.5" />,
                windowIcon: <AppWindow className="size-3.5" />,
                onOpenInside: () => {
                  pickFound(hit.id);
                  openViewer(placed.node, placed.path, "inside");
                },
                onOpenWindow: () => {
                  pickFound(hit.id);
                  openViewer(placed.node, placed.path, "window");
                },
              })
            : [
                {
                  kind: "item",
                  id: "found-open",
                  label: "Open",
                  icon: <BookOpen className="size-3.5" />,
                  shortcut: "↵",
                  onSelect: () => openFound(hit),
                },
              ]
          : [];
    const entries: RiverMenuEntry[] = [
      ...openEntries,
      ...(placed !== null && placed.collection !== null
        ? [
            {
              kind: "item" as const,
              id: "found-show",
              label: "Show on the map",
              icon: <MapPin className="size-3.5" />,
              onSelect: () => showOnMap(placed, hit.drive),
            },
          ]
        : []),
      {
        kind: "item",
        id: "found-inspect",
        label: "Inspect",
        icon: <Info className="size-3.5" />,
        shortcut: "I",
        onSelect: () => inspectFound(hit),
      },
      ...askEntry(resolveSearchHit(hit, atlas, shown.hidden), "found-ask-about"),
      ...(under !== null && atlas?.isRoot(under.id) !== true
        ? [
            {
              kind: "item" as const,
              id: "found-under",
              label: "Only under this folder",
              icon: <Search className="size-3.5" />,
              onSelect: () => askAgain({ under: { id: under.id, title: under.title } }),
            },
          ]
        : []),
      { kind: "separator", id: "sep-copy" },
      {
        kind: "item",
        id: "found-copy-link",
        label: "Copy link",
        icon: <Copy className="size-3.5" />,
        onSelect: () => copyText(link),
      },
      {
        kind: "item",
        id: "found-copy-title",
        label: "Copy title",
        icon: <Copy className="size-3.5" />,
        onSelect: () => copyText(hitTitle(hit)),
      },
      ...(placed === null || folder !== null || placed.node.source !== undefined
        ? []
        : [
            {
              kind: "later" as const,
              id: "variants",
              load: () => variantsOf(placed.node, placed.path),
            },
          ]),
    ];
    return entries;
  };
  /** What the line beside Options says, while there is no room for it. */
  const needEntries = (): RiverMenuEntry[] => {
    const { need, beside, folded, lead, leadBeside, stop } = lineStore.getState();
    if (need === null || !folded) return [];
    return [
      {
        kind: "item",
        id: "map-need",
        // Incognito's sentence is its name, and there is room for it.
        ...(need.what === "incognito"
          ? { label: need.text }
          : { label: need.short ?? need.text, hint: need.short && need.text }),
        icon: <PlaceGlyph icon={NEED_ICON[need.what]} className="size-3.5" />,
        onSelect: lead,
      },
      ...(need.stop === undefined
        ? []
        : [
            {
              kind: "item" as const,
              id: "map-need-stop",
              label: "Stop the recording",
              icon: <PlaceGlyph icon="stop" className="size-3.5" />,
              onSelect: stop,
            },
          ]),
      ...(beside === null
        ? []
        : [
            {
              kind: "item" as const,
              id: "map-beside",
              label: beside.text,
              icon: <PlaceGlyph icon={NEED_ICON[beside.what]} className="size-3.5" />,
              onSelect: leadBeside,
            },
          ]),
      { kind: "separator", id: "sep-map-need" },
    ];
  };
  const options = (file: GraphRiverNodeVm | null): RiverMenuEntry[] => {
    const drives = atlas?.several ? atlas.drives : [];
    const kept = atlas === null || frame === null ? [] : onMap(atlas.placesOf(frame.focus));
    const entries: RiverMenuEntry[] = [
      ...needEntries(),
      ...(file !== null && file.kind !== "Collection" && canOpen(file)
        ? [
            ...fileOpenMenuItems({
              idPrefix: "map-",
              title: file.title,
              canOpenWindow: fileWindowsOpen && file.source === undefined,
              openInWindowDefault,
              insideIcon: <BookOpen className="size-3.5" />,
              windowIcon: <AppWindow className="size-3.5" />,
              onOpenInside: () => openViewer(undefined, undefined, "inside"),
              onOpenWindow: () => openViewer(undefined, undefined, "window"),
            }),
            { kind: "separator" as const, id: "sep-map-open" },
          ]
        : []),
      ...(mayChange && current !== null
        ? [
            ...createEntries("map-", current.node),
            { kind: "separator" as const, id: "sep-map-create" },
          ]
        : []),
      {
        kind: "item",
        id: "map-search",
        label: `Search ${within}`,
        icon: <Search className="size-3.5" />,
        shortcut: searchChord,
        onSelect: openSearch,
      },
      ...(shell?.commands?.openPalette === undefined
        ? []
        : [
            {
              kind: "item" as const,
              id: "map-commands",
              label: "Commands",
              icon: <Zap className="size-3.5" />,
              onSelect: shell.commands.openPalette,
            },
          ]),
      ...(talk === null
        ? []
        : [
            {
              kind: "item" as const,
              id: "map-talk",
              label: talk.label,
              icon: <MessageCircle className="size-3.5" />,
              shortcut: talk.shortcut,
              onSelect: talk.turn,
            },
          ]),
      ...(current !== null
        ? [
            {
              kind: "item" as const,
              id: "map-filter",
              label: `Filter in ${current.node.title}`,
              icon: <ListFilter className="size-3.5" />,
              onSelect: startFilter,
            },
          ]
        : []),
      ...drives.map((drive): RiverMenuEntry => {
        const off = shown.hidden.includes(driveKey(drive));
        const missing = atlas?.missing.includes(drive) ?? false;
        return {
          kind: "item",
          id: `map-drive-${driveKey(drive)}`,
          label: drive.domain,
          icon: <DriveMark drive={drive} />,
          checked: !off && !missing,
          // The last drive of the current stone stays on the map.
          disabled: missing || (!off && kept.length === 1 && kept[0].drive === drive),
          onSelect: () => river.toggleDrive(drive),
        };
      }),
      // Where the bar has `Places` they are in its list, and nowhere twice.
      ...(places.doc === null || shell?.placesList !== undefined
        ? []
        : [
            { kind: "separator" as const, id: "sep-map-places" },
            // Every place there is, flag or none: this is the way to one that has never had a flag.
            ...[...places.byId.values()].map(
              (place): RiverMenuEntry => ({
                kind: "item",
                id: `map-place-${place.id}`,
                label: place.title,
                icon: <PlaceGlyph icon={place.icon} className="size-3.5" />,
                onSelect: () => void goPlace(place.id),
              }),
            ),
          ]),
      ...(shell?.accounts === undefined
        ? []
        : [
            { kind: "separator" as const, id: "sep-map-accounts" },
            { kind: "awaited" as const, id: "map-accounts", part: accountsPart(shell.accounts) },
          ]),
      { kind: "separator", id: "sep-map-look" },
      {
        kind: "item",
        id: "map-light",
        label: `Light: ${LIGHT_LABEL[ambience.light]}`,
        icon: <Sun className="size-3.5" />,
        shortcut: "L",
        onSelect: ambience.cycleLight,
      },
      {
        kind: "item",
        id: "map-motion",
        label: "Motion",
        icon: <Sparkles className="size-3.5" />,
        shortcut: "M",
        checked: ambience.motion,
        onSelect: ambience.toggleMotion,
      },
      {
        kind: "item",
        id: "map-inspector",
        label: "Inspector",
        icon: <Info className="size-3.5" />,
        shortcut: "I",
        checked: inspectorOpen,
        disabled: frame === null,
        onSelect: () => setInspector(!inspectorOpen),
      },
      ...(shell?.sideMenu === undefined
        ? []
        : [
            {
              kind: "item" as const,
              id: "map-side-menu",
              label: "Side menu",
              icon: <PanelLeft className="size-3.5" />,
              shortcut: shell.sideMenu.chord(),
              checked: shell.sideMenu.shown(),
              onSelect: shell.sideMenu.toggle,
            },
          ]),
    ];
    if (windowsOpen && frame !== null) {
      entries.push(
        { kind: "separator", id: "sep-window" },
        {
          kind: "item",
          id: "map-new-window",
          label: "Open current stone in new window",
          icon: <AppWindow className="size-3.5" />,
          shortcut: "Ctrl ↵",
          onSelect: () => newWindow(),
        },
      );
    }
    return entries;
  };

  return { stone, row, crumb, found, options, ofFlag, pinEntry };
}

export interface MapMenuState extends Omit<RiverMenuState, "entries"> {
  entries: RiverMenuEntry[] | ((build: typeof menuFor) => RiverMenuEntry[]);
}

type LoadAccounts = NonNullable<JourneyShell["accounts"]>;
const accountsParts = new WeakMap<LoadAccounts, PressedPart<RiverMenuEntry>>();
/**
 * The accounts' group as `load` brings it, once for as long as the window is open. One that did not come says so in its place, for the
 * rest of the menu is no less without it, and the next menu asks again.
 */
export function accountsPart(load: LoadAccounts): PressedPart<RiverMenuEntry> {
  const kept = accountsParts.get(load);
  if (kept !== undefined) return kept;
  const id = "map-accounts";
  const part = pressedPart<RiverMenuEntry>("your accounts", () =>
    load().then(
      (Part) => ({ kind: "part", id, Part }),
      (raw: unknown) => {
        accountsParts.delete(load);
        logRiverFailure(raw);
        const why = "They did not load. Open this menu again.";
        return { kind: "item", id, label: "Your accounts", why, onSelect: () => {} };
      },
    ),
  );
  accountsParts.set(load, part);
  return part;
}

export function MapMenu({ menu, onClose }: { menu: MapMenuState | null; onClose(): void }) {
  const built = useMemo(() => {
    if (!menu) return null;
    const { entries } = menu;
    return { ...menu, entries: typeof entries === "function" ? entries(menuFor) : entries };
  }, [menu]);
  const awaited = built?.entries.find((entry) => entry.kind === "awaited")?.part ?? null;
  const here = usePressed(awaited, true, { close: onClose, refuse: () => {}, until: "press" });
  const ready = useMemo(() => {
    if (built === null || awaited === null) return built;
    if (here === null) return null;
    const entries = built.entries.map((entry) => (entry.kind === "awaited" ? here : entry));
    return { ...built, entries };
  }, [built, awaited, here]);
  return <RiverContextMenu menu={ready} onClose={onClose} />;
}
