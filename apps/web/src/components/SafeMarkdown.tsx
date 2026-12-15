import * as React from "react";
import DOMPurify from "dompurify";
import { marked } from "marked";
import "../styles/tailwind.css";
import "../tokens/index.css";

const ALLOWED_TAGS: string[] = [
  "p",
  "br",
  "strong",
  "em",
  "code",
  "pre",
  "ul",
  "ol",
  "li",
  "blockquote",
  "a",
  "h1",
  "h2",
  "h3",
  "h4",
  "table",
  "thead",
  "tbody",
  "tr",
  "th",
  "td",
];

const ALLOWED_ATTR: string[] = ["href", "title", "target", "rel"];

const FORBID_TAGS: string[] = [
  "script",
  "style",
  "iframe",
  "object",
  "embed",
  "form",
  "input",
  "svg",
  "math",
];

const FORBID_ATTR: string[] = [
  "style",
  "onerror",
  "onload",
  "onclick",
  "onmouseover",
  "onmouseenter",
  "onmouseleave",
  "onfocus",
  "onblur",
  "onchange",
  "onsubmit",
  "onkeydown",
  "onkeyup",
  "onkeypress",
];

const SAFE_URL_PROTOCOLS = new Set(["http:", "https:", "mailto:", "tel:"]);

function stripControlAndWhitespace(value: string): string {
  let result = "";
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code > 32 && code !== 127) {
      result += value.charAt(i);
    }
  }
  return result;
}

function isSafeUrl(rawHref: string): boolean {
  const normalized = stripControlAndWhitespace(rawHref).toLowerCase();
  if (!normalized) {
    return false;
  }

  if (
    normalized.startsWith("javascript:") ||
    normalized.startsWith("data:") ||
    normalized.startsWith("vbscript:")
  ) {
    return false;
  }

  if (
    normalized.startsWith("/") ||
    normalized.startsWith("#") ||
    normalized.startsWith("?") ||
    normalized.startsWith("./") ||
    normalized.startsWith("../")
  ) {
    return true;
  }

  const colonIndex = normalized.indexOf(":");
  if (colonIndex === -1) {
    return true;
  }

  const slashIndex = normalized.indexOf("/");
  const queryIndex = normalized.indexOf("?");
  const hashIndex = normalized.indexOf("#");

  const firstDelimiter = [slashIndex, queryIndex, hashIndex]
    .filter((idx) => idx !== -1)
    .reduce((min, idx) => Math.min(min, idx), Number.POSITIVE_INFINITY);

  if (colonIndex > firstDelimiter) {
    return true;
  }

  const scheme = normalized.slice(0, colonIndex + 1);
  return SAFE_URL_PROTOCOLS.has(scheme);
}

let hooksRegistered = false;

function ensurePurifyHooks(): void {
  if (hooksRegistered) {
    return;
  }
  hooksRegistered = true;

  DOMPurify.addHook("uponSanitizeAttribute", (_node, data) => {
    if (data.attrName.toLowerCase().startsWith("on")) {
      data.keepAttr = false;
    }
  });

  DOMPurify.addHook("afterSanitizeAttributes", (node) => {
    if (node.tagName === "A") {
      const href = node.getAttribute("href");
      if (href !== null && !isSafeUrl(href)) {
        node.removeAttribute("href");
      }

      if (node.hasAttribute("href")) {
        node.setAttribute("rel", "noopener noreferrer");
        const target = node.getAttribute("target");
        if (target !== null && target !== "_blank" && target !== "_self") {
          node.removeAttribute("target");
        }
      } else {
        node.removeAttribute("target");
      }
    }
  });
}

/**
 * Redacts common secret/credential token patterns as defense-in-depth before rendering.
 */
export function redactSecrets(input: string): string {
  return input
    .replace(/\bsk-[A-Za-z0-9_-]{6,}/g, "[REDACTED]")
    .replace(/\bgh[pousr]_[A-Za-z0-9]{6,}/g, "[REDACTED]")
    .replace(/\bgithub_pat_[A-Za-z0-9_]{10,}/g, "[REDACTED]")
    .replace(/\bAKIA[0-9A-Za-z]{8,}/g, "[REDACTED]")
    .replace(/\bBearer\s+[A-Za-z0-9._~+/=-]{6,}/gi, "Bearer [REDACTED]");
}

/**
 * Parses markdown and sanitizes the resulting HTML with a strict DOMPurify allowlist.
 */
export function sanitizeMarkdownToHtml(markdown: string): string {
  ensurePurifyHooks();
  const redacted = redactSecrets(markdown);
  const rawHtml = marked.parse(redacted, {
    async: false,
    gfm: true,
    breaks: true,
  });

  return DOMPurify.sanitize(rawHtml, {
    ALLOWED_TAGS,
    ALLOWED_ATTR,
    FORBID_TAGS,
    FORBID_ATTR,
    ALLOW_DATA_ATTR: false,
    ALLOW_ARIA_ATTR: false,
    ALLOW_UNKNOWN_PROTOCOLS: false,
    ALLOWED_URI_REGEXP: /^(?:(?:https?|mailto|tel):|[^a-z]|[a-z+.-]+(?:[^a-z+.\-:]|$))/i,
  });
}

export interface SafeMarkdownProps {
  readonly content: string;
  readonly className?: string;
  readonly ariaLabel?: string;
}

export function SafeMarkdown({
  content,
  className,
  ariaLabel,
}: SafeMarkdownProps): React.ReactElement {
  const sanitizedHtml = React.useMemo(() => sanitizeMarkdownToHtml(content), [content]);

  return (
    <div
      className={className ? `ui-markdown ${className}` : "ui-markdown"}
      aria-label={ariaLabel}
      // The HTML is DOMPurify output from sanitizeMarkdownToHtml above, never raw input.
      // nosemgrep: typescript.react.security.audit.react-dangerouslysetinnerhtml.react-dangerouslysetinnerhtml
      dangerouslySetInnerHTML={{ __html: sanitizedHtml }}
    />
  );
}
