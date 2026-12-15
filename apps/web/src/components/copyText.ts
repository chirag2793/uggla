import { clipboardOf } from "./ErrorBoundary";

/** Copies text. False when the browser offers no clipboard or refuses access to it. */
export async function copyText(text: string): Promise<boolean> {
  try {
    const clipboard = clipboardOf();
    if (clipboard === undefined) {
      return false;
    }
    await clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}
