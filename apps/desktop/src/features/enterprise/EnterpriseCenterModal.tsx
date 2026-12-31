import { useEffect, useMemo, useState } from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import {
  BookOpen,
  Contact,
  FolderKanban,
  FileUp,
  Hash,
  PackageOpen,
  Send,
  ShieldCheck,
  X,
} from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { Badge, Banner, IconButton } from "../../components/ui";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { DraftColleague } from "../../lib/chat-drafts";
import type { BotSummary } from "../../lib/types";
import type { EntKey } from "../../i18n/enterprise";
import { AutoAcceptPanel } from "./AutoAcceptPanel";
import { ChannelsPanel } from "./ChannelsPanel";
import { createEnterpriseClient } from "./client";
import { DelegationsPanel } from "./DelegationsPanel";
import { DirectoryPanel } from "./DirectoryPanel";
import { HandoverPanel } from "./HandoverPanel";
import { ProjectSpacesPanel } from "./ProjectSpacesPanel";
import { SubmissionPanel } from "./SubmissionPanel";
import { TemplateCenterPanel } from "./TemplateCenterPanel";
import { useEntT } from "./shared";
import { ProjectSpacesCenter } from "./ProjectSpacesCenter";

export type EnterprisePanelId =
  | "delegations"
  | "projects"
  | "directory"
  | "channels"
  | "rules"
  | "templates"
  | "submit"
  | "handover"
  | "project-spaces";

const NAV: { id: EnterprisePanelId; icon: LucideIcon; label: EntKey }[] = [
  { id: "delegations", icon: Send, label: "navDelegations" },
  { id: "projects", icon: FolderKanban, label: "navProjects" },
  { id: "directory", icon: Contact, label: "navDirectory" },
  { id: "channels", icon: Hash, label: "navChannels" },
  { id: "rules", icon: ShieldCheck, label: "navRules" },
  { id: "templates", icon: BookOpen, label: "navTemplates" },
  { id: "submit", icon: FileUp, label: "navSubmit" },
  { id: "handover", icon: PackageOpen, label: "navHandover" },
  { id: "project-spaces", icon: FolderKanban, label: "navProjectSpaces" },
];

export interface EnterpriseCenterModalProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Enterprise-space gate: personal spaces render nothing and never fetch. */
  isEnterprise: boolean;
  api: WorkspaceApi | null;
  /** Optional Hub enterprise session token forwarded on project-space API calls. */
  sessionToken?: string | null;
  locale: Locale;
  bots: BotSummary[];
  /** Fail-closed pause flag: panels stay readable but writes are disabled. */
  enterprisePaused: boolean;
  /** Bumps on `enterprise.*` events / reconnect so open panels reload. */
  refreshSeq: number;
  /** Select a bot and switch to its chat; the modal closes afterwards. */
  onOpenBot: (botId: string, prompt?: string, colleague?: DraftColleague) => void;
  /** Select a project chat in the main workspace; the modal closes afterwards. */
  onOpenProjectChat?: (projectId: string) => void;
  /** Optional project to highlight inside the Project Spaces & Collaboration center. */
  focusProjectId?: string | null;
  /** Called after a write so the shell can refresh its badge and bot list. */
  onChanged?: () => void;
  initialPanel?: EnterprisePanelId;
}

/** Enterprise collaboration center (Spec 011.1 / Spec 024). Only reachable in enterprise spaces. */
export function EnterpriseCenterModal({
  open,
  onOpenChange,
  isEnterprise,
  api,
  sessionToken,
  locale,
  bots,
  enterprisePaused,
  refreshSeq,
  onOpenBot,
  onOpenProjectChat,
  focusProjectId = null,
  onChanged,
  initialPanel = "delegations",
}: EnterpriseCenterModalProps) {
  const t = useEntT(locale);
  const client = useMemo(
    () => (api ? createEnterpriseClient(api, sessionToken) : null),
    [api, sessionToken],
  );
  const [panel, setPanel] = useState<EnterprisePanelId>(initialPanel);
  const [composeFor, setComposeFor] = useState<string | null>(null);

  useEffect(() => {
    if (open) {
      setPanel(initialPanel);
    }
  }, [open, initialPanel]);

  if (!isEnterprise) return null;

  const changed = () => onChanged?.();
  const primary = bots.find((bot) => bot.isPrimary);
  const startChat = primary ? (prompt: string, colleague?: DraftColleague) => {
    if (enterprisePaused) return;
    onOpenChange(false);
    if (colleague) onOpenBot(primary.id, prompt, colleague);
    else onOpenBot(primary.id, prompt);
  } : undefined;
  const openBot = (botId: string) => {
    onOpenChange(false);
    onOpenBot(botId);
  };
  const openProjectChat = onOpenProjectChat
    ? (projectId: string) => {
        onOpenChange(false);
        onOpenProjectChat(projectId);
      }
    : undefined;

  return (
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="bs-dialog-overlay" />
        <DialogPrimitive.Content data-testid="enterprise-center-modal" className="bs-settings-modal">
          <DialogPrimitive.Title className="sr-only">{t("centerTitle")}</DialogPrimitive.Title>
          <DialogPrimitive.Description className="sr-only">{t("centerSubtitle")}</DialogPrimitive.Description>

          <aside className="bs-settings-rail">
            <div className="mb-3 hidden sm:flex items-center justify-between gap-2 px-2 pt-0.5">
              <span className="font-[var(--bs-font-display)] text-[13px] font-semibold tracking-[-0.01em] text-[var(--text-primary)]">
                {t("centerTitle")}
              </span>
              <Badge tone="enterprise" size="sm">
                Hub
              </Badge>
            </div>
            <nav aria-label={t("centerTitle")} className="flex sm:flex-col gap-0.5">
              {NAV.map((item) => {
                const Icon = item.icon;
                return (
                  <button
                    key={item.id}
                    type="button"
                    aria-current={panel === item.id ? "page" : undefined}
                    data-testid={`enterprise-tab-${item.id}`}
                    onClick={() => setPanel(item.id)}
                    className="bs-settings-nav-item"
                  >
                    <Icon className="size-[15px] shrink-0" strokeWidth={1.75} />
                    <span className="truncate">{t(item.label)}</span>
                  </button>
                );
              })}
            </nav>
          </aside>

          <section className="bs-settings-body">
            <IconButton
              label={t("closeCenter")}
              size="sm"
              pill
              onClick={() => onOpenChange(false)}
              className="absolute right-3 top-3 z-10"
            >
              <X strokeWidth={1.75} />
            </IconButton>
            <div className="bs-settings-scroll">
              <div key={panel} className="bs-settings-view-enter mx-auto max-w-[720px]">
                {enterprisePaused ? (
                  <Banner tone="warning" className="mb-4" data-testid="enterprise-paused-banner">
                    {t("pausedBanner")}
                  </Banner>
                ) : null}
                {!client ? (
                  <Banner tone="info" data-testid="enterprise-demo-unsupported">
                    {t("demoUnsupported")}
                  </Banner>
                ) : panel === "projects" ? (
                  <ProjectSpacesPanel client={client} t={t} locale={locale} paused={enterprisePaused}
                    primary={bots.find((b) => b.isPrimary)} onOpenBot={openBot} refreshSeq={refreshSeq} />
                ) : panel === "delegations" ? (
                  <DelegationsPanel
                    client={client}
                    t={t}
                    locale={locale}
                    bots={bots}
                    paused={enterprisePaused}
                    refreshSeq={refreshSeq}
                    onChat={startChat}
                    composeFor={composeFor}
                    onComposeHandled={() => setComposeFor(null)}
                    onChanged={changed}
                  />
                ) : panel === "directory" ? (
                  <DirectoryPanel
                    onChat={startChat}
                    client={client}
                    t={t}
                    paused={enterprisePaused}
                    onDelegate={(userId) => {
                      setComposeFor(userId);
                      setPanel("delegations");
                    }}
                  />
                ) : panel === "channels" ? (
                  <ChannelsPanel client={client} t={t} locale={locale} paused={enterprisePaused} />
                ) : panel === "rules" ? (
                  <AutoAcceptPanel client={client} t={t} locale={locale} bots={bots} paused={enterprisePaused} />
                ) : panel === "templates" ? (
                  <TemplateCenterPanel
                    client={client}
                    t={t}
                    locale={locale}
                    paused={enterprisePaused}
                    onOpenBot={openBot}
                    onChanged={changed}
                  />
                ) : panel === "submit" ? (
                  <SubmissionPanel client={client} t={t} locale={locale} bots={bots} paused={enterprisePaused} />
                ) : panel === "project-spaces" ? (
                  <ProjectSpacesCenter
                    client={client}
                    t={t}
                    locale={locale}
                    bots={bots}
                    paused={enterprisePaused}
                    refreshSeq={refreshSeq}
                    focusProjectId={focusProjectId}
                    onOpenProjectChat={openProjectChat}
                    onChanged={changed}
                  />
                ) : (
                  <HandoverPanel
                    client={client}
                    t={t}
                    locale={locale}
                    paused={enterprisePaused}
                    refreshSeq={refreshSeq}
                    onOpenBot={openBot}
                  />
                )}
              </div>
            </div>
          </section>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
