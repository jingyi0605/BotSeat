import type { SandboxMode } from "./types";

export const CLOUD_PROVIDER_NAMES = {
  e2b: "E2B",
  daytona: "Daytona",
  boat: "Boat",
  wuying: "Wuying",
} as const;

export type LocalDeployCloudProvider = keyof typeof CLOUD_PROVIDER_NAMES;
export type LocalDeployScenario = "lightweight" | "professional";
export type LocalDeployWorkMode = "lightweight" | "docker" | "macos-container" | "cloud";
export type LocalDeployEngine = "native" | "auto" | "external" | "managed";
export type LocalDeployContainerEngine = Exclude<LocalDeployEngine, "native">;

export interface LocalDeployWorkSelection {
  scenario: LocalDeployScenario;
  workMode: LocalDeployWorkMode;
  cloudProvider: LocalDeployCloudProvider | null;
  engine: LocalDeployEngine;
  sandboxProvider: Exclude<SandboxMode, "none">;
}

/**
 * Maps a wizard choice to the CLI deployment target. Only local Docker needs a container
 * engine; every other mode deploys the container-free native host runtime.
 */
export function resolveLocalDeployTarget(
  workMode: LocalDeployWorkMode,
  cloudProvider: LocalDeployCloudProvider,
  containerEngine: LocalDeployContainerEngine,
): LocalDeployWorkSelection {
  switch (workMode) {
    case "lightweight":
      return { scenario: "lightweight", workMode, cloudProvider: null, engine: "native", sandboxProvider: "os-sandbox" };
    case "docker":
      return { scenario: "professional", workMode, cloudProvider: null, engine: containerEngine, sandboxProvider: "docker" };
    case "macos-container":
      return { scenario: "professional", workMode, cloudProvider: null, engine: "native", sandboxProvider: "local-vm" };
    case "cloud":
      return { scenario: "professional", workMode, cloudProvider, engine: "native", sandboxProvider: cloudProvider };
  }
}
