import { render, screen } from "@testing-library/react";
import { IntlProvider } from "react-intl";
import { describe, expect, it } from "vitest";
import { SafeMarkdown, redactSecrets } from "../SafeMarkdown";

function renderMarkdown(content: string): ReturnType<typeof render> {
  return render(
    <IntlProvider locale="en" defaultLocale="en" timeZone="UTC">
      <SafeMarkdown content={content} />
    </IntlProvider>,
  );
}

describe("SafeMarkdown", () => {
  it("renders allowed markdown constructs and forces rel=noopener noreferrer on links", () => {
    const md = [
      "# Status Report",
      "",
      "All **checks** passed with `0` warnings.",
      "",
      "- Item one",
      "- Item two",
      "",
      "| Key | Value |",
      "| --- | --- |",
      "| State | Ready |",
      "",
      "[Docs](https://example.com/docs)",
    ].join("\n");

    const { container } = renderMarkdown(md);

    expect(screen.getByRole("heading", { level: 1, name: "Status Report" })).toBeInTheDocument();
    expect(screen.getByText("checks").tagName).toBe("STRONG");
    expect(container.querySelector("table")).not.toBeNull();
    expect(container.querySelectorAll("li")).toHaveLength(2);

    const link = screen.getByRole("link", { name: "Docs" });
    expect(link).toHaveAttribute("href", "https://example.com/docs");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
  });

  it("drops links with a scheme that is not allowed, including hyphenated ones", () => {
    const { container } = renderMarkdown("[Run](ms-msdt:/id) and [Open](x-custom:payload)");
    for (const link of Array.from(container.querySelectorAll("a"))) {
      expect(link.getAttribute("href")).toBeNull();
    }
  });

  it("neutralizes XSS payloads across tags, event handlers, and dangerous URIs", () => {
    const xssPayload = [
      '<script>window.__xss = true; alert("xss")</script>',
      '<img src="x" onerror="alert(1)" />',
      '<a href="javascript:alert(1)">Bad JS Link</a>',
      "[Bad Markdown JS](javascript:alert(2))",
      '<a href="data:text/html,<script>alert(3)</script>">Bad Data Link</a>',
      '<a href="vbscript:msgbox(1)">Bad VB Link</a>',
      '<svg onload="alert(4)"><circle cx="10" cy="10" r="5" /></svg>',
      '<iframe src="https://evil.example/embed"></iframe>',
      "<style>body { display: none; }</style>",
      '<form action="https://evil.example"><input type="text" value="pwn" /></form>',
      '<p onclick="alert(5)" style="color:red" data-leak="secret">Safe text</p>',
    ].join("\n\n");

    const { container } = renderMarkdown(xssPayload);

    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("svg")).toBeNull();
    expect(container.querySelector("iframe")).toBeNull();
    expect(container.querySelector("style")).toBeNull();
    expect(container.querySelector("form")).toBeNull();
    expect(container.querySelector("input")).toBeNull();

    const paragraph = screen.getByText("Safe text");
    expect(paragraph).not.toHaveAttribute("onclick");
    expect(paragraph).not.toHaveAttribute("style");
    expect(paragraph).not.toHaveAttribute("data-leak");

    const anchors = Array.from(container.querySelectorAll("a"));
    for (const anchor of anchors) {
      const href = anchor.getAttribute("href");
      if (href !== null) {
        expect(href.toLowerCase()).not.toMatch(/^(javascript|data|vbscript):/);
      }
    }
  });

  it("redacts common secret patterns before rendering", () => {
    const leakyMarkdown = [
      "OpenAI key: `sk-testSecretKey123456`",
      "GitHub token: ghp_abc1234567890XYZ",
      "AWS key: AKIAIOSFODNN7EXAMPLE",
      "Auth header: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
    ].join("\n\n");

    const { container } = renderMarkdown(leakyMarkdown);
    const text = container.textContent;

    expect(text).not.toContain("sk-testSecretKey123456");
    expect(text).not.toContain("ghp_abc1234567890XYZ");
    expect(text).not.toContain("AKIAIOSFODNN7EXAMPLE");
    expect(text).not.toContain("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9");
    expect(text).toContain("[REDACTED]");
    expect(text).toContain("Bearer [REDACTED]");
    expect(redactSecrets("sk-abc123456")).toBe("[REDACTED]");
  });

  it("handles relative links, disallowed targets, empty hrefs, and optional className/ariaLabel", () => {
    const md = [
      '<a href="./docs/guide" target="_blank">Relative path</a>',
      '<a href="/local/path" target="_top">Disallowed target</a>',
      '<a href="?tab=overview">Query link</a>',
      '<a href="#summary">Hash link</a>',
      '<a href="" target="_blank">Empty href</a>',
      '<a href="javascript:alert(1)" target="_blank">Blocked href with target</a>',
    ].join("\n\n");

    const { container } = render(
      <IntlProvider locale="en" defaultLocale="en" timeZone="UTC">
        <SafeMarkdown content={md} className="custom-md" ariaLabel="Markdown body" />
      </IntlProvider>,
    );

    const wrapper = screen.getByLabelText("Markdown body");
    expect(wrapper).toHaveClass("ui-markdown", "custom-md");

    const relLink = screen.getByRole("link", { name: "Relative path" });
    expect(relLink).toHaveAttribute("href", "./docs/guide");
    expect(relLink).toHaveAttribute("target", "_blank");
    expect(relLink).toHaveAttribute("rel", "noopener noreferrer");

    const topLink = screen.getByRole("link", { name: "Disallowed target" });
    expect(topLink).toHaveAttribute("href", "/local/path");
    expect(topLink).not.toHaveAttribute("target");

    expect(screen.getByRole("link", { name: "Query link" })).toHaveAttribute(
      "href",
      "?tab=overview",
    );
    expect(screen.getByRole("link", { name: "Hash link" })).toHaveAttribute("href", "#summary");

    const anchors = Array.from(container.querySelectorAll("a"));
    const blockedAnchor = anchors.find((a) => a.textContent === "Blocked href with target");
    expect(blockedAnchor).toBeDefined();
    expect(blockedAnchor).not.toHaveAttribute("href");
    expect(blockedAnchor).not.toHaveAttribute("target");
  });
});
