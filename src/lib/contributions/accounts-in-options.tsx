/**
 * The person's accounts in Options of the map (all-in-river E04-REQ-03): each with how it stands, unfolding into its acts, then what
 * is done with all of them. The acts are those of the menu's rows (`account-acts.ts`), and what they ask is asked by the same dialogs
 * (`account-dialogs.tsx`): nothing here signs out, forgets or deletes by itself.
 *
 * Its rows are the accounts there were at the press. One that comes meanwhile stands here the next time, one that goes can no more be
 * pressed, and no row takes another's place under the pointer. How each stands is said as it changes.
 */
import "./accounts-in-options.css";
import { Check, ChevronRight, type LucideIcon, Plus } from "lucide-react";
import {
  createContext,
  isValidElement,
  type KeyboardEvent,
  type MouseEvent,
  type ReactElement,
  type ReactNode,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type { MenuPartProps } from "@/components/graph-journey/context-menu";
import { FILE_CONTROLLED_LABEL } from "@/components/settings/config-source-section";
import { NOT_READ, useKept } from "@/hooks/use-kept";
import {
  type AccountChoice,
  type AccountPress,
  addAccountActs,
  coverageAct,
  DO_NOT_DISTURB,
  EXIT_FULL_SCREEN,
  filterAct,
  INCOGNITO_BY_DEFAULT,
  incognitoAct,
  SHARE_SETUP,
  settingsAct,
  signOutAct,
  verifyAct,
} from "@/lib/account-acts";
import { accountHueVar } from "@/lib/account-hue";
import { homeserverLabel } from "@/lib/account-initials";
import { logFailure } from "@/lib/failure";
import type { AccountVm } from "@/lib/ipc/client";
import { followPresses, meantForAnother } from "@/lib/presses";
import { useAccountStore } from "@/lib/stores/account";
import { useAccountStatus } from "@/lib/stores/account-status";
import { accountsStore, useAccountsStore } from "@/lib/stores/accounts";
import { refreshConfigLayers, useSettingLocked } from "@/lib/stores/config-layers";
import { useEncryptionStatus } from "@/lib/stores/encryption-status";
import { useFullscreen } from "@/lib/stores/fullscreen";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { readIncognitoDefault, useGlobalIncognito } from "@/lib/stores/incognito";

export const ACCOUNTS_HEADING = "Accounts";
export const ADD_ACCOUNT_LABEL = "Add account";
export const SHARE_SETUP_LABEL = "Share this setup";

/** What an item needs of the menu, and when a row last came or went: another lies under the pointer since. */
const Menu = createContext<MenuPartProps & { movedAt: { current: number } }>({
  leave: (then) => then(),
  movedAt: { current: 0 },
});

export function AccountsInOptions({ leave }: MenuPartProps) {
  const heading = useId();
  const [accounts] = useState(() => accountsStore.getState().accounts);
  const configured = useAccountStore((s) => s.vm.configured);
  const signedIn = useAccountStore((s) => s.vm.identity !== null);
  const incognito = useGlobalIncognito();
  const fullscreen = useFullscreen();
  const locked = useSettingLocked("incognito.global");
  const movedAt = useRef(0);
  // The rows it begins with came with the menu: after theirs, so that nothing of it waits to be pressed.
  useLayoutEffect(() => {
    movedAt.current = 0;
  }, []);
  useEffect(followPresses, []);
  useEffect(() => void refreshConfigLayers(), []);
  return (
    <Menu.Provider value={{ leave, movedAt }}>
      {/* biome-ignore lint/a11y/useSemanticElements: a group of a menu, not a form's fieldset. */}
      <div role="group" aria-labelledby={heading}>
        <div id={heading} className="accounts-head">
          {ACCOUNTS_HEADING}
        </div>
        {accounts.map((account) => (
          <AccountInOptions key={account.accountId} account={account} />
        ))}
        <Unfolding label={ADD_ACCOUNT_LABEL} mark={Plus}>
          {addAccountActs(configured).map((act) => (
            <Press key={act.id} act={act} />
          ))}
        </Unfolding>
        {signedIn && <Press act={{ ...SHARE_SETUP, label: SHARE_SETUP_LABEL }} />}
        {/* Without an account there are no chats to be incognito in. What is on can always be turned off. */}
        {(accounts.length > 0 || incognito) && (
          <IncognitoByDefault on={incognito} why={locked ? FILE_CONTROLLED_LABEL : undefined} />
        )}
        {accounts.length > 0 && <DoNotDisturb />}
        {fullscreen && <Press act={EXIT_FULL_SCREEN} />}
      </div>
    </Menu.Provider>
  );
}

function AccountInOptions({ account }: { account: AccountVm }) {
  const { accountId, userId } = account;
  const here = useAccountsStore((s) => s.accounts.some((one) => one.accountId === accountId));
  const filtered = useAccountsStore((s) => s.filterAccountId === accountId);
  const status = useAccountStatus(accountId);
  const unverified = useEncryptionStatus(accountId) === "unverified";
  const chats = !useHiddenViews().includes("inbox");
  const coverage = coverageAct(account);
  // Read as the menu opens, so that the folded row can say what differs, and that nobody knows it where it could not be read.
  const incognito = incognitoAct(account);
  const [own, choose] = useKept("accounts.incognito", incognito.read, incognito.choose);
  const byDefault = useGlobalIncognito();
  const said = !here
    ? "signed out"
    : [
        status === undefined ? "syncing" : status === "offline" ? "offline" : null,
        unverified ? "needs verification" : null,
        own === NOT_READ ? "incognito not read" : null,
        own === !byDefault ? (own ? "incognito" : "not incognito") : null,
      ]
        .filter((word) => word !== null)
        .join(", ");
  return (
    <Unfolding
      label={userId}
      mark={
        <span
          className="accounts-hue"
          style={{ backgroundColor: accountHueVar(account.hueIndex) }}
        />
      }
      said={said}
      under={homeserverLabel(account.homeserverUrl)}
      gone={!here}
    >
      {chats && <Press act={filterAct(account, filtered)} />}
      <Press act={settingsAct(false)} />
      {unverified && <Press act={verifyAct(account)} />}
      {coverage !== null && <Press act={coverage} />}
      <Choice act={incognito} value={own} choose={choose} />
      <Press act={signOutAct(account)} />
    </Unfolding>
  );
}

/** One of the menu's items, as `river-menu.tsx` draws its own. */
function Item({
  label,
  mark: Mark,
  said,
  under,
  end,
  className,
  onPress,
  ...aria
}: {
  label: string;
  mark?: LucideIcon | ReactElement;
  /** Words at its right, which are part of what it is called. */
  said?: string;
  /** The line under it, in the place of `said`: one stands there always, so that no row grows or shrinks. */
  under?: string;
  end?: ReactNode;
  className?: string;
  disabled?: boolean;
  onPress(): void;
} & (
  | { role: "menuitem"; "aria-expanded"?: boolean }
  | { role: "menuitemcheckbox" | "menuitemradio"; "aria-checked": boolean; "aria-disabled"?: true }
)) {
  const { movedAt } = useContext(Menu);
  useLayoutEffect(() => {
    const moved = () => {
      movedAt.current = Date.now();
    };
    moved();
    return moved;
  }, [movedAt]);
  return (
    <button
      type="button"
      {...aria}
      aria-label={said ? `${label}, ${said}` : under === undefined ? undefined : label}
      className={`journey-context-item ${className ?? ""}`}
      // A key that is held presses once: a switch would turn with every repeat of it.
      onKeyDown={(event) => {
        if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault();
      }}
      onClick={(event: MouseEvent) => {
        event.stopPropagation();
        // The second press of two was meant for the row that folded or unfolded, and not for what came under the pointer.
        if (event.detail > 0 && meantForAnother(movedAt.current, event)) return;
        if (aria.role === "menuitem" || !aria["aria-disabled"]) onPress();
      }}
    >
      <span className="journey-context-icon accounts-mark" aria-hidden>
        {isValidElement(Mark) ? Mark : Mark !== undefined && <Mark className="size-3.5" />}
      </span>
      <span className="journey-context-label">
        {label}
        {under !== undefined && <span className="accounts-under">{said || under}</span>}
      </span>
      {under === undefined && said !== undefined && <span className="accounts-said">{said}</span>}
      {aria.role !== "menuitem" && aria["aria-checked"] && (
        <Check className="journey-context-check size-3.5" aria-hidden />
      )}
      {end}
    </button>
  );
}

/** One that is a choice stays, with its mark turned; any other closes the menu, and what it opens gives the focus back there. */
function Press({ act: { label, mark, on, danger, run } }: { act: AccountPress }) {
  const { leave } = useContext(Menu);
  return on === undefined ? (
    <Item
      role="menuitem"
      label={label}
      mark={mark}
      // The menu is dark in either theme, and so is its red.
      className={danger ? "dark accounts-danger" : undefined}
      onPress={() => leave(run)}
    />
  ) : (
    <Item role="menuitemcheckbox" aria-checked={on} label={label} mark={mark} onPress={run} />
  );
}

/** Two switches the menu stays open after. This one's mark is the store's, wherever it was turned, and turns only once that was kept. */
function IncognitoByDefault({ on, why }: { on: boolean; why?: string }) {
  const { label, mark, turn } = INCOGNITO_BY_DEFAULT;
  useEffect(() => void readIncognitoDefault(), []);
  return (
    <Item
      role="menuitemcheckbox"
      aria-checked={on}
      aria-disabled={why === undefined ? undefined : true}
      label={label}
      mark={mark}
      said={why}
      onPress={() => void turn(!on).catch(logFailure("incognito.setGlobal"))}
    />
  );
}

function DoNotDisturb() {
  const { label, mark, read, turn } = DO_NOT_DISTURB;
  const [value, change] = useKept("accounts.dnd", read, turn);
  const on = value === true;
  return (
    <Item
      role="menuitemcheckbox"
      aria-checked={on}
      label={label}
      mark={mark}
      onPress={() => change(!on)}
    />
  );
}

function Choice({
  act,
  value,
  choose,
}: {
  act: AccountChoice;
  value: boolean | null | typeof NOT_READ | undefined;
  choose(next: boolean | null): void;
}) {
  // None is marked while nobody knows it: `As by default` says something too.
  const chosen = act.options.find((one) => one.value === value);
  return (
    <Unfolding label={act.label} mark={act.mark} said={value === NOT_READ ? value : chosen?.label}>
      {act.options.map((option) => (
        <Item
          key={option.id}
          role="menuitemradio"
          aria-checked={option === chosen}
          label={option.label}
          onPress={() => choose(option.value)}
        />
      ))}
    </Unfolding>
  );
}

/** A row that unfolds in place into what is under it, by a press or by the arrow that points there. */
function Unfolding({
  label,
  mark,
  said,
  under: beneath,
  gone = false,
  children,
}: {
  label: string;
  mark?: LucideIcon | ReactElement;
  said?: string;
  under?: string;
  gone?: boolean;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const row = useRef<HTMLDivElement>(null);
  const under = useRef<HTMLDivElement>(null);
  const unfolded = open && !gone;
  useLayoutEffect(() => {
    if (unfolded) under.current?.lastElementChild?.scrollIntoView?.({ block: "nearest" });
  }, [unfolded]);
  const onKeyDown = (event: KeyboardEvent) => {
    const { key } = event;
    if (key !== "ArrowRight" && key !== "ArrowLeft") return;
    // The map has a meaning for them too.
    event.stopPropagation();
    event.preventDefault();
    const inside = under.current?.contains(event.target as Node) === true;
    if (key === "ArrowRight") return inside ? undefined : setOpen(true);
    if (inside) row.current?.querySelector("button")?.focus();
    setOpen(false);
  };
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the arrows of the buttons in it, which are pressed by themselves.
    <div ref={row} onKeyDown={onKeyDown}>
      <Item
        role="menuitem"
        aria-expanded={unfolded}
        disabled={gone}
        label={label}
        mark={mark}
        said={said}
        under={beneath}
        end={<ChevronRight className="accounts-fold size-3.5" aria-hidden />}
        onPress={() => setOpen(!open)}
      />
      {unfolded && (
        // biome-ignore lint/a11y/useSemanticElements: as above.
        <div ref={under} role="group" aria-label={label} className="accounts-in">
          {children}
        </div>
      )}
    </div>
  );
}
