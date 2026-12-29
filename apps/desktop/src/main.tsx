import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./styles/tokens.css";
import "./styles/glass.css";
import "./styles/components.css";
import "./styles/chat-transcript.css";
import "./styles/attachments.css";
import "./styles/activity-log.css";
import "./styles/mobile.css";
import "./styles/entry.css";
import { App } from "./app/App";
import { ChunkErrorBoundary } from "./components/ui/ChunkErrorBoundary";
import { installDesktopExternalLinkHandler } from "./lib/external-links";
import { installFileDropNavigationGuard } from "./lib/file-drop";
import { hostBridge } from "./lib/host-bridge";
import { installOverscrollBounce } from "./lib/overscroll-bounce";
import { installScrollbarHoverObserver } from "./lib/scrollbar-hover";
import { installWindowActivityObserver } from "./lib/theme";
import { installCryptoRandomUuidPolyfill } from "./lib/uuid-polyfill";
import { installMobileViewportObserver } from "./lib/viewport";

const rootElement = document.getElementById("root");
if (!rootElement) {
  throw new Error("Missing #root mount node");
}

installCryptoRandomUuidPolyfill();
installWindowActivityObserver();
installMobileViewportObserver();
installScrollbarHoverObserver();
installOverscrollBounce();
installFileDropNavigationGuard();
installDesktopExternalLinkHandler((url) => hostBridge.openExternalUrl?.(url) ?? Promise.resolve());

createRoot(rootElement).render(
  <StrictMode>
    <ChunkErrorBoundary>
      <App />
    </ChunkErrorBoundary>
  </StrictMode>,
);
