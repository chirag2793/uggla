import { describe, expect, it } from "vitest";
import { terminalSpans } from "./terminalText";

const plain = (raw: string): string =>
  terminalSpans(raw)
    .map((s) => s.text)
    .join("");

describe("terminalSpans with the bot's command log", () => {
  // The server writes each command the bot ran as a green bold prompt, the output, and a red
  // exit code when it failed (crates/uggla-computer/src/activity_log.rs).
  const entry =
    "\u001b[1;32m$\u001b[0m ls -la\r\nnotes.md\r\nprimes.py\r\n" +
    "\u001b[1;32m$\u001b[0m cat nope\r\ncat: nope: No such file\r\n\u001b[31m[exit 1]\u001b[0m\r\n" +
    "\u001b[36m[browser]\u001b[0m opened http://example.com/ (Example Domain)\r\n";

  it("keeps commands, output and notes as readable lines", () => {
    expect(plain(entry)).toBe(
      "$ ls -la\nnotes.md\nprimes.py\n$ cat nope\ncat: nope: No such file\n[exit 1]\n" +
        "[browser] opened http://example.com/ (Example Domain)\n",
    );
  });

  it("colours the prompt green and bold, failures red and notes cyan", () => {
    const spans = terminalSpans(entry);
    const prompt = spans.find((s) => s.text.startsWith("$"));
    expect(prompt?.color).toBe(2);
    expect(prompt?.bold).toBe(true);
    expect(spans.find((s) => s.text.includes("[exit 1]"))?.color).toBe(1);
    expect(spans.find((s) => s.text.includes("[browser]"))?.color).toBe(6);
  });

  it("drops the cursor-position request an interactive shell sends", () => {
    expect(plain("~ $ \u001b[6n")).toBe("~ $");
  });
});
