import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./styles/tokens.css";
import "./styles/glass.css";
import "./styles/components.css";
import { DesignShowcase } from "./app/DesignShowcase";
import { installWindowActivityObserver } from "./lib/theme";

const rootElement = document.getElementById("root");
if (!rootElement) {
  throw new Error("Missing #root mount node");
}

installWindowActivityObserver();

createRoot(rootElement).render(
  <StrictMode>
    <DesignShowcase />
  </StrictMode>,
);
