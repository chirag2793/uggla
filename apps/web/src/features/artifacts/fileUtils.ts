import {
  Archive,
  Code2,
  File as FileIcon,
  FileText,
  Image as ImageIcon,
  Presentation,
  Sheet,
  type LucideIcon,
} from "lucide-react";
import type { ArtifactKind } from "../../api/types";

export const KIND_ICONS: Readonly<Record<ArtifactKind, LucideIcon>> = {
  document: FileText,
  spreadsheet: Sheet,
  presentation: Presentation,
  pdf: FileText,
  markdown: FileText,
  image: ImageIcon,
  text: FileText,
  code: Code2,
  archive: Archive,
  other: FileIcon,
};

/** The colour of a file's tile, so a list can be scanned by kind. */
export const KIND_TONES: Readonly<
  Record<ArtifactKind, "info" | "success" | "warning" | "danger" | "neutral">
> = {
  document: "info",
  spreadsheet: "success",
  presentation: "warning",
  pdf: "danger",
  markdown: "info",
  image: "danger",
  text: "neutral",
  code: "neutral",
  archive: "neutral",
  other: "neutral",
};

const BY_EXTENSION: Readonly<Record<string, ArtifactKind>> = {
  doc: "document",
  docx: "document",
  odt: "document",
  xls: "spreadsheet",
  xlsx: "spreadsheet",
  ods: "spreadsheet",
  csv: "spreadsheet",
  ppt: "presentation",
  pptx: "presentation",
  odp: "presentation",
  pdf: "pdf",
  md: "markdown",
  markdown: "markdown",
  png: "image",
  jpg: "image",
  jpeg: "image",
  gif: "image",
  webp: "image",
  svg: "image",
  txt: "text",
  json: "text",
  log: "text",
  js: "code",
  ts: "code",
  py: "code",
  rs: "code",
  html: "code",
  css: "code",
  zip: "archive",
  tar: "archive",
  gz: "archive",
};

/** The kind a file name suggests, for a file whose details are not at hand. */
export function kindOfName(name: string): ArtifactKind {
  const dot = name.lastIndexOf(".");
  const ext = dot >= 0 ? name.slice(dot + 1).toLowerCase() : "";
  return BY_EXTENSION[ext] ?? "other";
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) {
    return `${String(bytes)} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function describeError(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}
