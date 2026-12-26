import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "../../styles/tokens.css";
import "../../styles/glass.css";
import "../../styles/components.css";
import "./botdock.css";
import { TooltipProvider } from "../../components/ui";
import { BotDockApp } from "./BotDockApp";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <TooltipProvider>
      <BotDockApp />
    </TooltipProvider>
  </StrictMode>,
);
