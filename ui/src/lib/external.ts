// Opens a web page in the default browser. In the app only the URLs the opener
// capability allows (src-tauri/capabilities/default.json) go through.

import { isTauri } from "../api/client";

/** How to run a hosting node: docs/node.md in the repository. */
export const NODE_GUIDE_URL = "https://github.com/andrice90/tincan/blob/main/docs/node.md";

export async function openExternal(url: string): Promise<void> {
  if (isTauri) {
    const { openUrl } = await import("@tauri-apps/plugin-opener");
    await openUrl(url);
  } else {
    window.open(url, "_blank", "noopener");
  }
}
