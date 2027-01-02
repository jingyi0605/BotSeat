import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "../../styles/tokens.css";
import "../../styles/glass.css";
import "../../styles/components.css";
import { TooltipProvider } from "../../components/ui";
import { installWindowActivityObserver } from "../../lib/theme";
import { installCryptoRandomUuidPolyfill } from "../../lib/uuid-polyfill";
import { BotScreenApp } from "./BotScreenApp";

installCryptoRandomUuidPolyfill();
installWindowActivityObserver();

const rootElement = document.getElementById("root");
if (rootElement) {
  createRoot(rootElement).render(
    <StrictMode>
      <TooltipProvider>
        <BotScreenApp />
      </TooltipProvider>
    </StrictMode>,
  );
}
