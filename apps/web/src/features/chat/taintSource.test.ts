import { describe, expect, it } from "vitest";
import { isComputerTool, isOwnTool, showRunTaint, showStepTaint } from "./taintSource";

describe("which tainted steps get the Untrusted content label", () => {
  it("leaves out the bot's own computer and teammate bots", () => {
    expect(showStepTaint({ tool: "shell_exec", tainted: true })).toBe(false);
    expect(showStepTaint({ tool: "message_bot", tainted: true })).toBe(false);
    expect(isOwnTool("delegate_to_bot")).toBe(true);
  });

  it("keeps it for outside content and unknown tools", () => {
    expect(showStepTaint({ tool: "fetch_url", tainted: true })).toBe(true);
    expect(showStepTaint({ tool: "browser_open", tainted: true })).toBe(true);
    expect(showStepTaint({ tool: "some_new_connector", tainted: true })).toBe(true);
    expect(showStepTaint({ tool: "fetch_url", tainted: false })).toBe(false);
  });

  it("labels a reply only when an outside step explains the taint, or nothing does", () => {
    const own = { tool: "shell_exec", tainted: true };
    const web = { tool: "browser_open", tainted: true };
    expect(showRunTaint({ tainted: true, steps: [own] })).toBe(false);
    expect(showRunTaint({ tainted: true, steps: [own, web] })).toBe(true);
    expect(showRunTaint({ tainted: true, steps: [] })).toBe(true);
    expect(showRunTaint({ tainted: false, steps: [web] })).toBe(false);
  });

  it("knows which steps ran inside the bot's computer (auto-approved)", () => {
    expect(isComputerTool("write_file")).toBe(true);
    expect(isComputerTool("message_bot")).toBe(false);
    expect(isComputerTool("browser_open")).toBe(false);
  });
});
