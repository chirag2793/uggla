import { describe, expect, it } from "vitest";
import type { BotRecord } from "../../api/types";
import { leadingMention } from "./MentionMenu";

const bot = (id: string, name: string): BotRecord => ({ id, name }) as BotRecord;
const bots = [bot("1", "Research"), bot("2", "Research Bot"), bot("3", "Scribe")];
const read = (text: string, own?: string): [string, string] | null => {
  const found = leadingMention(bots, own, text);
  return found ? [found.bot.name, found.rest] : null;
};

describe("leadingMention", () => {
  it("takes the longest name, in any case, and leaves what was said", () => {
    expect(read("@Research Bot: find x")).toEqual(["Research Bot", "find x"]);
    expect(read("  @research, hello")).toEqual(["Research", "hello"]);
    expect(read("@Scribe")).toEqual(["Scribe", ""]);
  });

  it("leaves alone what the server would not send on", () => {
    expect(read("hello @Scribe")).toBeNull();
    expect(read("@Scribes please")).toBeNull();
    expect(read("@Nobody hi")).toBeNull();
    expect(read("@Scribe hi", "3")).toBeNull();
  });
});
