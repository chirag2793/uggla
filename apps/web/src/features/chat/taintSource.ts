/**
 * Which tainted steps are worth an "Untrusted content" label in the chat.
 *
 * The server marks every tool output that did not come straight from the person as tainted, and
 * that flag still drives approvals unchanged. In the chat, though, labelling the bot's own
 * computer work (its shell, its files) and replies from the person's own teammate bots as
 * "untrusted" is noise. The label is kept for steps that brought in outside content: web pages,
 * downloads, searches, connectors and anything this list does not know.
 */
const OWN_TOOLS: ReadonlySet<string> = new Set([
  // The bot's own computer (see is_computer_tool in crates/uggla-computer/src/sandbox.rs).
  "shell_exec",
  "read_file",
  "write_file",
  "list_dir",
  "find_files",
  "search_files",
  "edit_file",
  "spreadsheet_read",
  "docx_tracked_edit",
  // The person's own teammate bots (crates/uggla-agent/src/tasks.rs).
  "list_bots",
  "delegate_to_bot",
  "message_bot",
  "start_background_task",
]);

const COMPUTER_TOOLS: ReadonlySet<string> = new Set([
  "shell_exec",
  "read_file",
  "write_file",
  "list_dir",
  "find_files",
  "search_files",
  "edit_file",
  "spreadsheet_read",
  "docx_tracked_edit",
]);

/**
 * True for a tool that runs inside the bot's own computer and therefore never asks for approval
 * (is_computer_tool in crates/uggla-computer/src/sandbox.rs, desktop tools aside).
 */
export function isComputerTool(tool: string | null | undefined): boolean {
  return typeof tool === "string" && COMPUTER_TOOLS.has(tool);
}

/** True for a tool whose output stays within the person's own bots and computers. */
export function isOwnTool(tool: string | null | undefined): boolean {
  return typeof tool === "string" && OWN_TOOLS.has(tool);
}

/** Whether one step should carry the label. */
export function showStepTaint(step: {
  readonly tainted?: boolean;
  readonly tool?: string | null;
}): boolean {
  return step.tainted === true && !isOwnTool(step.tool);
}

/**
 * Whether a whole reply should carry the label. A tainted reply whose tainted steps all came from
 * the bot's own computer or teammates drops it; if no step explains the taint (it came from
 * earlier in the conversation), the label stays.
 */
export function showRunTaint(run: {
  readonly tainted: boolean;
  readonly steps: readonly { readonly tainted?: boolean; readonly tool?: string | null }[];
}): boolean {
  if (!run.tainted) return false;
  const taintedSteps = run.steps.filter((step) => step.tainted === true);
  if (taintedSteps.length === 0) return true;
  return taintedSteps.some((step) => !isOwnTool(step.tool));
}
