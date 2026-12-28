import { Avatar, AvatarFallback } from "@/components/ui/avatar";
import { accountHueVar } from "@/lib/account-hue";
import { initials } from "@/lib/account-initials";
import type { AccountVm } from "@/lib/ipc/client";

/** The hue-tinted initials avatar for an account. */
export function AccountAvatar({ account }: { account: AccountVm }) {
  return (
    <Avatar size="sm">
      <AvatarFallback
        style={{ backgroundColor: accountHueVar(account.hueIndex) }}
        className="font-medium text-white"
      >
        {initials(account.userId)}
      </AvatarFallback>
    </Avatar>
  );
}
