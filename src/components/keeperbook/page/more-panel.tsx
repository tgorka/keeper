import type { PagePreferences, PreferenceChange } from "@/lib/keeperbook/ui/preferences";
import { PanelItem } from "./chrome-popover";
import type { HeaderRoom } from "./page-header";
import { PEN_ONLY } from "./pen-panel";
import { PEN_ONLY_WORDS } from "./rail";

/** What More does by itself; the same for its panel and for a frame that has the menu. */
export interface MoreActs {
  onBoard(): void;
  /** Absent where this person may only read. */
  onNewPage?: () => void;
  onTheme(): void;
  onFingerDraws(on: boolean): void;
  onPenOnly(on: boolean): void;
  onPrefer(change: PreferenceChange): void;
}

export interface MorePanelProps extends MoreActs {
  readonly room: HeaderRoom;
  readonly dark: boolean;
  readonly writable: boolean;
  readonly canRedo: boolean;
  readonly fingerDraws: boolean;
  /** A pen or a finger was seen on this device. */
  readonly hands: boolean;
  readonly preferences: PagePreferences;
  onPeople(): void;
  onContents(): void;
  onRedo(): void;
}

/** What the header has no room for comes first; it is a press away in every window. */
export function MorePanel(props: MorePanelProps) {
  const { room, preferences, fingerDraws, onPrefer } = props;
  return (
    <>
      {room === "tiny" && (
        <>
          <PanelItem label="Redo" disabled={!props.canRedo} onPress={props.onRedo} />
          <PanelItem label={props.dark ? "Light paper" : "Dark paper"} onPress={props.onTheme} />
        </>
      )}
      {(room === "slim" || room === "tiny") && (
        <PanelItem label="People" onPress={props.onPeople} />
      )}
      <PanelItem label="Show as board" onPress={props.onBoard} />
      {props.writable && (
        <PanelItem
          label="Draw with finger"
          on={fingerDraws}
          onPress={() => props.onFingerDraws(!fingerDraws)}
        />
      )}
      {props.hands && (
        <PanelItem
          label={PEN_ONLY}
          words={PEN_ONLY_WORDS}
          on={preferences.penOnly}
          onPress={() => props.onPenOnly(!preferences.penOnly)}
        />
      )}
      <PanelItem
        label="Left-handed"
        on={preferences.leftHanded}
        onPress={() => onPrefer({ leftHanded: !preferences.leftHanded })}
      />
      <PanelItem
        label="Hide tools while writing"
        on={preferences.hideWhileWriting}
        onPress={() => onPrefer({ hideWhileWriting: !preferences.hideWhileWriting })}
      />
      <PanelItem
        label="Disable automatic scrolling"
        on={!preferences.follow}
        onPress={() => onPrefer({ follow: !preferences.follow })}
      />
      <PanelItem label="Page contents" onPress={props.onContents} />
      {props.onNewPage && <PanelItem label="New page" onPress={props.onNewPage} />}
    </>
  );
}
