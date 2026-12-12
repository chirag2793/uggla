import { describe, expect, it } from "vitest";
import { withoutRepeatedTitle } from "./PagesView";

describe("the page title is not shown twice", () => {
  it("drops a first heading that repeats the title", () => {
    expect(withoutRepeatedTitle("# Launch plan\n\nBody", "Launch plan")).toBe("Body");
    expect(withoutRepeatedTitle("#  launch   PLAN \nBody", "Launch plan")).toBe("Body");
  });

  it("keeps a different first heading and text without a heading", () => {
    expect(withoutRepeatedTitle("# Week 1\nBody", "Launch plan")).toBe("# Week 1\nBody");
    expect(withoutRepeatedTitle("Body only", "Launch plan")).toBe("Body only");
    expect(withoutRepeatedTitle("## Launch plan\nBody", "Launch plan")).toBe(
      "## Launch plan\nBody",
    );
  });
});
