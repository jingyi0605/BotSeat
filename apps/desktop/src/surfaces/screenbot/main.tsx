import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "../../styles/tokens.css";
import "../../styles/glass.css";
import "../../styles/components.css";
import { TooltipProvider } from "../../components/ui";
import { ScreenBotOverlay } from "./ScreenBotOverlay";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <TooltipProvider>
      <ScreenBotOverlay />
    </TooltipProvider>
  </StrictMode>,
);
