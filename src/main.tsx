import React from "react";
import "./i18n/index.js";
import ReactDOM from "react-dom/client";
import { BrowserRouter } from "react-router-dom";
import App from "./App";
import { ErrorBoundary, ErrorFallback } from "./components/ui/ErrorBoundary";
import { initializePerfDiagnostics } from "./utils/perfDiagnostics";
import "./index.css";

initializePerfDiagnostics();

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ErrorBoundary
      fallback={(error, retry) => <div className="h-dvh"><ErrorFallback error={error} retry={retry} /></div>}
    >
      <BrowserRouter>
        <App />
      </BrowserRouter>
    </ErrorBoundary>
  </React.StrictMode>
);
