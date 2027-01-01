/** Sent when a request was decided here, so that every count and list reads the approvals again. */
export const APPROVALS_CHANGED_EVENT = "uggla:approvals-changed";

export function announceApprovalsChanged(): void {
  window.dispatchEvent(new Event(APPROVALS_CHANGED_EVENT));
}
