import * as React from "react";
import type { ApprovalView } from "../../api/types";
import { startVisibleInterval } from "../../state/polling";
import { useUgglaApp } from "../../state/sessionStore";
import { isApprovalExpired } from "./decision";

export const APPROVER_ROLES: readonly string[] = ["owner", "admin", "operator"];

/** Polls the approvals list and keeps only items that can still be decided. */
export function usePendingApprovals(
  intervalMs: number,
  refreshKey = "",
): { readonly pending: readonly ApprovalView[]; readonly refresh: () => Promise<void> } {
  const { api, session, hasRole } = useUgglaApp();
  const enabled = Boolean(session?.authenticated) && hasRole(APPROVER_ROLES);
  const [pending, setPending] = React.useState<readonly ApprovalView[]>([]);

  const refresh = React.useCallback(async (): Promise<void> => {
    if (!enabled) {
      setPending([]);
      return;
    }
    try {
      const list: unknown = await api.listApprovals();
      const items = Array.isArray(list) ? (list as ApprovalView[]) : [];
      setPending(items.filter((a) => a.state === "pending" && !isApprovalExpired(a)));
    } catch {
      // The inbox reports load errors; a failed background poll shows nothing.
      setPending([]);
    }
  }, [api, enabled]);

  React.useEffect(() => {
    void refresh();
    if (!enabled) {
      return;
    }
    return startVisibleInterval(() => void refresh(), intervalMs, true);
  }, [enabled, intervalMs, refresh, refreshKey]);

  return { pending, refresh };
}
