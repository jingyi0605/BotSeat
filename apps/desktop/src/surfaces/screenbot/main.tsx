import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./screenbot.css";
import { ScreenBotOverlay } from "./ScreenBotOverlay";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <ScreenBotOverlay />
  </StrictMode>,
);
