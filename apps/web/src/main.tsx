// Tailwind first: its stylesheet declares the cascade layers every other stylesheet joins.
import "./styles/tailwind.css";
import * as React from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { forgetRemovedLooks } from "./state/removedLooks";

forgetRemovedLooks();

const rootElement = document.getElementById("root");
if (rootElement === null) {
  throw new Error("Root container element #root not found in document");
}

createRoot(rootElement).render(
  <React.StrictMode>
    <ErrorBoundary>
      <App />
    </ErrorBoundary>
  </React.StrictMode>,
);
