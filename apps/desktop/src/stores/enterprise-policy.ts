import { useSyncExternalStore } from "react";
import type { EnterpriseEffectivePolicySnapshot } from "../lib/api-client";

let currentEnterprisePolicy: EnterpriseEffectivePolicySnapshot | null = null;
const listeners = new Set<() => void>();

export function getEnterprisePolicy(): EnterpriseEffectivePolicySnapshot | null {
  return currentEnterprisePolicy;
}

export function setEnterprisePolicy(next: EnterpriseEffectivePolicySnapshot | null): void {
  if (currentEnterprisePolicy === next) return;
  currentEnterprisePolicy = next;
  for (const listener of listeners) {
    listener();
  }
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useEnterprisePolicy(): EnterpriseEffectivePolicySnapshot | null {
  return useSyncExternalStore(subscribe, getEnterprisePolicy, getEnterprisePolicy);
}
