import * as React from "react";
import type { ApprovalView } from "../../api/types";
import { APPROVALS_CHANGED_EVENT } from "../../state/approvalsChanged";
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

  /** One read of the list; false when it failed, so the poller can back off. */
  const fetchOnce = React.useCallback(async (): Promise<boolean> => {
    if (!enabled) {
      setPending([]);
      return true;
    }
    try {
      const list: unknown = await api.listApprovals();
      const items = Array.isArray(list) ? (list as ApprovalView[]) : [];
      setPending(items.filter((a) => a.state === "pending" && !isApprovalExpired(a)));
      return true;
    } catch {
      // The inbox reports load errors; a failed background poll shows nothing.
      setPending([]);
      return false;
    }
  }, [api, enabled]);
  const refresh = React.useCallback(async (): Promise<void> => {
    await fetchOnce();
  }, [fetchOnce]);

  React.useEffect(() => {
    void fetchOnce();
    if (!enabled) {
      return undefined;
    }
    const stopPolling = startVisibleInterval(fetchOnce, intervalMs, true);
    const onChanged = (): void => void fetchOnce();
    window.addEventListener(APPROVALS_CHANGED_EVENT, onChanged);
    return () => {
      stopPolling();
      window.removeEventListener(APPROVALS_CHANGED_EVENT, onChanged);
    };
  }, [enabled, intervalMs, fetchOnce, refreshKey]);

  return { pending, refresh };
}
