import * as React from "react";
import { RouterProvider, createBrowserHistory, type RouterHistory } from "@tanstack/react-router";
import type { UgglaApiClient } from "./api/client";
import type { PolicyLockState, UiSession } from "./api/types";
import type { UgglaWsClient } from "./api/wsClient";
import { createAppRouter } from "./routes/router";
import { UgglaAppProvider } from "./state/sessionStore";
import { installPointerSheen } from "./tokens/pointerSheen";

export { AppShell, createAppRouter } from "./routes/router";

export interface AppProps {
  readonly history?: RouterHistory;
  readonly apiClient?: UgglaApiClient;
  readonly wsClient?: UgglaWsClient;
  readonly initialSession?: UiSession | null;
  readonly initialPolicyLock?: PolicyLockState | null;
  readonly loginEnabled?: boolean;
}

export function App({
  history,
  apiClient,
  wsClient,
  initialSession,
  initialPolicyLock,
  loginEnabled,
}: AppProps = {}): React.ReactElement {
  const [router] = React.useState(() => {
    const resolvedHistory =
      history ?? (typeof window !== "undefined" ? createBrowserHistory() : undefined);
    return createAppRouter(resolvedHistory);
  });

  React.useEffect(() => installPointerSheen(), []);

  return (
    <UgglaAppProvider
      {...(apiClient !== undefined ? { apiClient } : {})}
      {...(wsClient !== undefined ? { wsClient } : {})}
      {...(initialSession !== undefined ? { initialSession } : {})}
      {...(initialPolicyLock !== undefined ? { initialPolicyLock } : {})}
      {...(loginEnabled !== undefined ? { loginEnabled } : {})}
    >
      <RouterProvider router={router} />
    </UgglaAppProvider>
  );
}

export default App;
