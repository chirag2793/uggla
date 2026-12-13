import { render, screen } from "@testing-library/react";
import { IntlProvider } from "react-intl";
import { describe, expect, it } from "vitest";
import { SafeMarkdown, redactSecrets, sanitizeMarkdownToHtml } from "../SafeMarkdown";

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

  it("drops links with a scheme that is not allowed, including hyphenated ones", () => {
    const { container } = renderMarkdown("[Run](ms-msdt:/id) and [Open](x-custom:payload)");
    for (const link of Array.from(container.querySelectorAll("a"))) {
      expect(link.getAttribute("href")).toBeNull();
    }
  });
});

function parse(markdown: string): HTMLElement {
  const host = document.createElement("div");
  host.innerHTML = sanitizeMarkdownToHtml(markdown);
  return host;
}

describe("what the sanitizer keeps", () => {
  it.each([
    "p",
    "strong",
    "em",
    "code",
    "pre",
    "ul",
    "ol",
    "blockquote",
    "h1",
    "h2",
    "h3",
    "h4",
    "table",
  ])("keeps <%s>", (tag) => {
    expect(parse(`<${tag}>text</${tag}>`).querySelector(tag)).not.toBeNull();
  });

  it("keeps line breaks, list items and every part of a table", () => {
    expect(parse("one\ntwo").querySelector("br")).not.toBeNull();
    expect(parse("- one").querySelector("ul > li")).not.toBeNull();
    const table = parse("| Key |\n| --- |\n| Value |");
    for (const part of ["thead > tr > th", "tbody > tr > td"]) {
      expect(table.querySelector(part)).not.toBeNull();
    }
  });

  it("keeps the title and a harmless target of a link", () => {
    for (const target of ["_blank", "_self"]) {
      const link = parse(
        `<a href="https://example.com" title="Docs" target="${target}">x</a>`,
      ).querySelector("a");
      expect(link).toHaveAttribute("title", "Docs");
      expect(link).toHaveAttribute("target", target);
    }
  });

  it("drops a target that could reach another window", () => {
    const link = parse('<a href="https://example.com" target="_top">x</a>').querySelector("a");
    expect(link).toHaveAttribute("href", "https://example.com");
    expect(link).not.toHaveAttribute("target");
  });
});

describe("where links may lead", () => {
  it.each([
    "http://example.com",
    "https://example.com",
    "HTTPS://example.com",
    "mailto:someone@example.com",
    "tel:+15550100",
    "/work",
    "#top",
    "?page=2",
    "./notes",
    "../notes",
    "notes",
    "docs/a:b",
    "docs?at=10:30",
    "docs#part:2",
  ])("keeps %s", (href) => {
    const link = parse(`<a href="${href}">x</a>`).querySelector("a");
    expect(link).toHaveAttribute("href", href);
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
  });

  it.each([
    "javascript:alert(1)",
    " JavaScript:alert(1)",
    "java\tscript:alert(1)",
    "data:text/html,x",
    "vbscript:msgbox(1)",
    "file:///etc/passwd",
    "ftp://example.com",
    "intent://open/#Intent;end",
    "custom:thing",
    "   ",
  ])("removes %j and the link's target with it", (href) => {
    const link = parse(`<a href="${href}" target="_blank">x</a>`).querySelector("a");
    expect(link).not.toHaveAttribute("href");
    expect(link).not.toHaveAttribute("target");
    expect(link).not.toHaveAttribute("rel");
  });
});

describe("what is redacted", () => {
  it.each([
    "sk-abcdef123456",
    "ghp_abcdef123456",
    "gho_abcdef123456",
    "github_pat_abcdef123456_XYZ",
    // A made-up value: the test is that it gets redacted.
    // nosemgrep: generic.secrets.security.detected-aws-access-key-id-value.detected-aws-access-key-id-value
    "AKIAABCDEFGH12345678",
  ])("replaces all of %s", (secret) => {
    expect(redactSecrets(`key ${secret} end`)).toBe("key [REDACTED] end");
  });

  it("replaces all of a bearer token, however it is spaced", () => {
    expect(redactSecrets("Authorization: bearer   abc.def-ghi_jkl~mno+pq/rs== end")).toBe(
      "Authorization: Bearer [REDACTED] end",
    );
  });

  it("redacts before rendering", () => {
    expect(parse("the key is sk-abcdef123456").textContent).not.toContain("abcdef123456");
  });
});
