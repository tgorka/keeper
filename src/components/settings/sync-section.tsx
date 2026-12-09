import { GitRetirementNotice } from "@/components/settings/git-retirement-notice";


export function SyncSection({ open }: { open: boolean }) {
  if (!open) {
    return null;
  }
  return <GitRetirementNotice />;
}
