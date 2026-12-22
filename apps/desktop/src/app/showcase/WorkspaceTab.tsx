import { useState, type ReactNode } from "react";
import {
  ArrowUp,
  AtSign,
  Blocks,
  CalendarClock,
  Check,
  ChevronDown,
  Database,
  Download,
  FileText,
  FolderOpen,
  Hand,
  Headphones,
  Inbox,
  Lock,
  Maximize2,
  MessageSquare,
  Monitor,
  MoreHorizontal,
  PanelLeft,
  PanelRight,
  Pause,
  PencilLine,
  Pin,
  Plus,
  ShieldAlert,
  SlidersHorizontal,
  Sparkles,
  SquarePen,
  Table2,
  Target,
  Trash2,
  ChevronRight,
} from "lucide-react";
import {
  Badge,
  Button,
  Card,
  CardHeader,
  CountBadge,
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  IconButton,
  SearchInput,
  SegmentedControl,
  StatusDot,
  Tooltip,
} from "../../components/ui";
import type { ShowcaseTranslate } from "../../i18n/showcase";

type ApprovalState = "pending" | "once" | "always" | "rejected";

const AVATARS = {
  atlas: "var(--avatar-indigo)",
  ledger: "var(--avatar-amber)",
  nova: "var(--avatar-orchid)",
  lex: "var(--avatar-slate)",
  echo: "var(--avatar-teal)",
  user: "var(--avatar-graphite)",
} as const;

function Avatar({
  initials,
  gradient,
  size = 28,
  status,
}: {
  initials: string;
  gradient: string;
  size?: number;
  status?: "success" | "info";
}) {
  return (
    <span
      className="relative inline-flex shrink-0 items-center justify-center rounded-full font-semibold tracking-[-0.01em]"
      style={{
        width: size,
        height: size,
        fontSize: Math.round(size * 0.42),
        color: "var(--avatar-fg)",
        background: gradient,
        boxShadow: "var(--avatar-rim)",
      }}
    >
      {initials}
      {status && (
        <span
          className="absolute -bottom-px -right-px inline-flex rounded-full"
          style={{ boxShadow: "0 0 0 2px var(--avatar-status-ring, var(--bg-canvas-elevated))" }}
        >
          <StatusDot tone={status} pulse={status === "info"} className="!h-[8px] !w-[8px]" />
        </span>
      )}
    </span>
  );
}

function ToolbarIcon({ label, shortcut, children }: { label: string; shortcut?: string; children: ReactNode }) {
  return (
    <Tooltip content={label} shortcut={shortcut}>
      <IconButton label={label} nativeTitle={false} size="sm">
        {children}
      </IconButton>
    </Tooltip>
  );
}

export function WorkspaceTab({ t }: { t: ShowcaseTranslate }) {
  const [approval, setApproval] = useState<ApprovalState>("pending");
  const [toolExpanded, setToolExpanded] = useState(true);
  const [controlling, setControlling] = useState(false);
  const [chatView, setChatView] = useState<"live" | "preview">("live");
  const [inspectorView, setInspectorView] = useState<"computer" | "evidence">("computer");
  const [composer, setComposer] = useState("");
  const [showTools, setShowTools] = useState(true);

  const nav = [
    { icon: MessageSquare, label: t("navChat"), active: true },
    { icon: Target, label: t("navOutcomes") },
    { icon: Inbox, label: t("navInbox"), trail: <CountBadge count={2} tone="warning" /> },
    { icon: CalendarClock, label: t("navRoutines"), trail: <span className="text-[12px] tabular-nums text-[var(--text-tertiary)]">5</span> },
    { icon: FolderOpen, label: t("navLibrary") },
    { icon: Blocks, label: t("navPlugins") },
  ];

  const bots = [
    { id: "atlas", initials: "A", name: t("botAtlas"), sub: t("botAtlasSub"), time: "14:31", status: "info" as const, active: true },
    { id: "ledger", initials: "L", name: t("botLedger"), sub: t("botLedgerSub"), time: "13:58", status: "success" as const, count: 3 },
    { id: "nova", initials: "N", name: t("botNova"), sub: t("botNovaSub"), time: "12:20", status: "info" as const },
    { id: "lex", initials: "法", name: t("botLex"), sub: t("botLexSub"), time: t("timeYesterday") },
  ];

  const steps = [
    { state: "done", label: t("step1"), time: "14:30" },
    { state: "done", label: t("step2"), time: "14:30" },
    { state: "done", label: t("step3"), time: "14:31" },
    { state: "wait", label: t("step4"), time: "14:31" },
    { state: "todo", label: t("step5"), time: "—" },
  ] as const;

  return (
    <section aria-label="Agent Workspace Showcase" className="relative">
      <div
        className="bs-window flex min-h-[820px] flex-col overflow-hidden lg:flex-row"
        style={{ padding: "var(--frame-gap)", gap: "var(--frame-gap)" }}
      >
        {/* ── Liquid glass sidebar ─────────────────────────────────────── */}
        <aside className="flex w-full shrink-0 select-none flex-col lg:w-[250px]">
          <div className="flex h-[38px] items-center justify-between pl-3 pr-0.5">
            <div className="flex items-center gap-2" aria-hidden="true">
              {(["--traffic-close", "--traffic-minimize", "--traffic-zoom"] as const).map((v) => (
                <span
                  key={v}
                  className="block h-3 w-3 rounded-full"
                  style={{ background: `var(${v})`, boxShadow: "var(--traffic-rim)" }}
                />
              ))}
            </div>
            <div className="flex items-center gap-0.5">
              <ToolbarIcon label={t("tipToggleSidebar")} shortcut="⌘\">
                <PanelLeft strokeWidth={1.75} />
              </ToolbarIcon>
              <ToolbarIcon label={t("tipNewChat")} shortcut="⌘N">
                <SquarePen strokeWidth={1.75} />
              </ToolbarIcon>
            </div>
          </div>

          <div className="px-1.5 pb-2.5 pt-1.5">
            <SearchInput placeholder={t("searchPlaceholder")} clearLabel={t("clear")} />
          </div>

          <nav className="flex flex-col gap-px px-0.5 text-[13px]" aria-label="Workspace navigation">
            {nav.map((item) => {
              const Icon = item.icon;
              return (
                <button
                  key={item.label}
                  type="button"
                  aria-current={item.active ? "page" : undefined}
                  className={`flex h-[30px] w-full cursor-pointer items-center gap-2.5 rounded-[var(--radius-sm)] pl-2.5 pr-2 text-left transition-colors duration-[var(--duration-fast)] ${
                    item.active
                      ? "bg-[var(--bg-surface-active)] font-medium text-[var(--text-primary)]"
                      : "text-[var(--text-secondary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)]"
                  }`}
                >
                  <Icon className="h-4 w-4 shrink-0" strokeWidth={1.75} />
                  <span className="min-w-0 flex-1 truncate">{item.label}</span>
                  {item.trail}
                </button>
              );
            })}
          </nav>

          <div className="flex items-center justify-between pb-1.5 pl-3 pr-0.5 pt-4">
            <span className="text-[11px] font-semibold leading-[14px] tracking-[0.02em] text-[var(--text-tertiary)]">
              {t("sectionMyBots")}
            </span>
            <ToolbarIcon label={t("tipNewBot")}>
              <Plus strokeWidth={1.75} />
            </ToolbarIcon>
          </div>

          <div className="flex flex-col gap-px px-0.5">
            {bots.map((bot) => (
              <button
                key={bot.id}
                type="button"
                className={`flex h-[46px] w-full cursor-pointer items-center gap-2.5 rounded-[10px] px-2 text-left transition-[background-color,box-shadow] duration-[var(--duration-fast)] ${
                  bot.active
                    ? "bg-[var(--bg-control)] shadow-[var(--shadow-control)]"
                    : "hover:bg-[var(--bg-surface-hover)]"
                }`}
                style={{ ["--avatar-status-ring" as string]: bot.active ? "var(--bg-control)" : "var(--bg-window)" }}
              >
                <Avatar
                  initials={bot.initials}
                  gradient={AVATARS[bot.id as keyof typeof AVATARS]}
                  status={"status" in bot ? bot.status : undefined}
                />
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-[13px] font-medium leading-[18px] text-[var(--text-primary)]">
                    {bot.name}
                  </span>
                  <span className="block truncate text-[12px] leading-[16px] text-[var(--text-secondary)]">{bot.sub}</span>
                </span>
                <span className="flex flex-col items-end gap-1">
                  <span className="text-[11px] leading-[14px] tabular-nums text-[var(--text-tertiary)]">{bot.time}</span>
                  {"count" in bot && bot.count ? <CountBadge count={bot.count} size="sm" /> : <span className="h-4" />}
                </span>
              </button>
            ))}
          </div>

          <div className="flex-1" />

          <div className="flex items-center gap-1 px-0.5 pb-1 pt-3">
            <div
              className="flex h-[42px] min-w-0 flex-1 items-center gap-2.5 rounded-[12px] pl-1.5 pr-2.5"
              style={{ background: "var(--bg-search)", boxShadow: "var(--shadow-search)" }}
            >
              <Avatar initials="周" gradient={AVATARS.user} />
              <span className="min-w-0 flex-1">
                <span className="flex items-center gap-1.5 text-[13px] font-medium leading-[17px] text-[var(--text-primary)]">
                  <span className="truncate">{t("spaceName")}</span>
                  <Badge tone="enterprise" size="sm">
                    Enterprise
                  </Badge>
                </span>
                <span className="flex items-center gap-1.5 text-[11px] leading-[14px] text-[var(--text-secondary)]">
                  <StatusDot tone="success" />
                  <span className="truncate">{t("enterpriseConnected")}</span>
                </span>
              </span>
            </div>
            <ToolbarIcon label={t("tipSettings")} shortcut="⌘,">
              <SlidersHorizontal strokeWidth={1.75} />
            </ToolbarIcon>
          </div>
        </aside>

        {/* ── Chat canvas ──────────────────────────────────────────────── */}
        <div className="bs-canvas-card relative flex min-h-[640px] min-w-0 flex-1 flex-col !bg-[var(--bg-canvas)]">
          <div className="absolute inset-x-0 top-0 z-[var(--z-sticky)] flex h-[54px] items-center gap-2.5 pl-5 pr-3"
            style={{ background: "linear-gradient(180deg, var(--bg-canvas) 68%, transparent)" }}
          >
            <Avatar initials="A" gradient={AVATARS.atlas} size={32} status="info" />
            <div className="min-w-0">
              <div className="truncate text-[14px] font-semibold leading-[19px] tracking-[-0.005em]">{t("botAtlas")}</div>
              <div className="flex items-center gap-1.5 text-[12px] leading-[16px] text-[var(--text-secondary)]">
                <StatusDot tone="info" pulse />
                <span className="truncate">{t("chatStatus")}</span>
              </div>
            </div>
            <div className="ml-auto flex items-center gap-1.5">
              <SegmentedControl<"live" | "preview">
                ariaLabel="Chat side view"
                size="sm"
                value={chatView}
                onChange={setChatView}
                className="hidden md:inline-flex"
                options={[
                  { value: "live", label: t("viewLive"), icon: <Monitor strokeWidth={1.75} /> },
                  { value: "preview", label: t("viewPreview"), icon: <FileText strokeWidth={1.75} /> },
                ]}
              />
              <Tooltip content={t("tipVoiceCall")}>
                <IconButton label={t("tipVoiceCall")} nativeTitle={false}>
                  <Headphones strokeWidth={1.75} />
                </IconButton>
              </Tooltip>
              <DropdownMenu>
                <Tooltip content={t("tipMore")}>
                  <DropdownMenuTrigger asChild>
                    <IconButton label={t("tipMore")} nativeTitle={false}>
                      <MoreHorizontal strokeWidth={1.75} />
                    </IconButton>
                  </DropdownMenuTrigger>
                </Tooltip>
                <DropdownMenuContent align="end">
                  <DropdownMenuLabel>{t("menuSection")}</DropdownMenuLabel>
                  <DropdownMenuItem icon={<Pin strokeWidth={1.75} />} shortcut="⌘P">
                    {t("menuPin")}
                  </DropdownMenuItem>
                  <DropdownMenuItem icon={<PencilLine strokeWidth={1.75} />} shortcut="⌘R">
                    {t("menuRename")}
                  </DropdownMenuItem>
                  <DropdownMenuItem icon={<Download strokeWidth={1.75} />} shortcut="⇧⌘E">
                    {t("menuExport")}
                  </DropdownMenuItem>
                  <DropdownMenuSeparator />
                  <DropdownMenuCheckboxItem checked={showTools} onCheckedChange={setShowTools}>
                    {t("menuShowTools")}
                  </DropdownMenuCheckboxItem>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem danger icon={<Trash2 strokeWidth={1.75} />} shortcut="⌘⌫">
                    {t("menuDelete")}
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            </div>
          </div>

          {/* Message stream */}
          <div className="bs-scroll-fade flex-1 overflow-y-auto pb-28 pt-[62px]">
            <div className="mx-auto max-w-[760px] px-6 md:px-9">
              <div className="mb-4 flex flex-col items-end">
                <div
                  className="max-w-[80%] px-3.5 py-2.5 text-body text-[var(--text-primary)]"
                  style={{
                    background: "var(--chat-user-bg)",
                    borderRadius: "16px 16px 4px 16px",
                    boxShadow: "inset 0 0 0 1px var(--border-hairline)",
                  }}
                >
                  {t("userPrompt")}
                </div>
                <span className="mt-1.5 pr-0.5 text-[11px] leading-[14px] tabular-nums text-[var(--text-tertiary)]">
                  {t("readReceipt")}
                </span>
              </div>

              <div className="mb-2.5 flex items-center gap-2">
                <Avatar initials="A" gradient={AVATARS.atlas} size={24} />
                <span className="text-[13px] font-semibold">{t("botAtlas")}</span>
                <span className="text-[12px] tabular-nums text-[var(--text-tertiary)]">14:30</span>
              </div>

              {showTools && (
                <div className="mb-2 flex flex-wrap gap-2">
                  <ToolPill icon={<Sparkles strokeWidth={1.75} />} label={t("thinkingPill")} muted />
                  <ToolPill done icon={<FileText strokeWidth={1.75} />} label={t("toolRead")} meta="0.4s" />
                  <ToolPill done icon={<Database strokeWidth={1.75} />} label={t("toolKb")} meta="0.6s" />
                </div>
              )}

              {/* Expandable tool card */}
              {showTools && (
                <div
                  className="mb-4 overflow-hidden rounded-[var(--radius-md)]"
                  style={{ background: "var(--tool-card-bg)", boxShadow: "inset 0 0 0 1px var(--border-subtle), var(--shadow-xs)" }}
                >
                  <button
                    type="button"
                    aria-expanded={toolExpanded}
                    onClick={() => setToolExpanded((v) => !v)}
                    className="flex h-[40px] w-full cursor-pointer items-center gap-2 px-3 text-[12.5px] transition-colors hover:bg-[var(--bg-surface-subtle)]"
                  >
                    <span className="bs-card-icon !h-[22px] !w-[22px] !rounded-[6px]" data-tone="success">
                      <Table2 className="!h-[13px] !w-[13px]" strokeWidth={1.9} />
                    </span>
                    <span className="text-[13px] font-semibold text-[var(--text-primary)]">{t("toolExpandedTitle")}</span>
                    <code
                      className="rounded-[5px] px-1.5 py-px font-mono text-[11.5px] text-[var(--text-secondary)]"
                      style={{ background: "var(--inline-code-bg)" }}
                    >
                      sheets.query
                    </code>
                    <span className="ml-auto flex items-center gap-2.5 text-[12px] text-[var(--text-tertiary)]">
                      <Badge tone="success" size="sm">
                        {t("toolSuccess")}
                      </Badge>
                      <span className="tabular-nums">1.1s</span>
                      <ChevronDown
                        className="h-4 w-4 transition-transform duration-[var(--duration-normal)] ease-[var(--ease-spring)]"
                        style={{ transform: toolExpanded ? "rotate(0deg)" : "rotate(-90deg)" }}
                        strokeWidth={1.75}
                      />
                    </span>
                  </button>
                  {toolExpanded && (
                    <div className="grid grid-cols-1 border-t border-[var(--border-hairline)] sm:grid-cols-2">
                      <div className="px-3 pb-2.5 pt-2">
                        <div className="mb-1 text-[11px] font-semibold tracking-[0.02em] text-[var(--text-tertiary)]">
                          {t("paramsLabel")}
                        </div>
                        <pre className="whitespace-pre-wrap font-mono text-[12px] leading-[19px] text-[var(--text-secondary)]">
                          {"{ "}
                          <span className="text-[var(--text-primary)]">"file"</span>: <span className="text-[var(--status-success-fg)]">"营收汇总.xlsx"</span>,{" "}
                          <span className="text-[var(--text-primary)]">"range"</span>: <span className="text-[var(--status-success-fg)]">"Q4!A1:F48"</span>
                          {" }"}
                        </pre>
                      </div>
                      <div className="border-t border-[var(--border-hairline)] px-3 pb-2.5 pt-2 sm:border-l sm:border-t-0">
                        <div className="mb-1 text-[11px] font-semibold tracking-[0.02em] text-[var(--text-tertiary)]">
                          {t("returnsLabel")}
                        </div>
                        <pre className="whitespace-pre-wrap font-mono text-[12px] leading-[19px] tabular-nums text-[var(--text-secondary)]">
                          rows: <span className="text-[var(--status-info-fg)]">3</span> · spent:{" "}
                          <span className="text-[var(--status-info-fg)]">369400</span> /{" "}
                          <span className="text-[var(--status-info-fg)]">390000</span>
                          {"\n"}over_budget: [<span className="text-[var(--status-success-fg)]">"UAT"</span>]
                        </pre>
                      </div>
                    </div>
                  )}
                </div>
              )}

              {/* Editorial bot answer */}
              <h3 className="mb-1.5 font-[var(--bs-font-display)] text-[15px] font-semibold leading-[22px] tracking-[-0.01em]">
                {t("reportTitle")}
              </h3>
              <p className="mb-3 text-body tabular-nums text-[var(--text-primary)]">
                {t("reportLead")} <span className="font-semibold text-[var(--status-danger-fg)]">{t("reportRisk")}</span>
                {t("reportTail")}
              </p>

              <div
                className="mb-5 overflow-hidden rounded-[var(--radius-md)]"
                style={{ background: "var(--bg-canvas-elevated)", boxShadow: "inset 0 0 0 1px var(--border-subtle)" }}
              >
                <table className="w-full border-collapse text-[13px] leading-[19px] tabular-nums">
                  <thead>
                    <tr className="bg-[var(--bg-surface-subtle)] text-left text-[12px] font-semibold text-[var(--text-secondary)]">
                      <th className="px-3 py-1.5 font-semibold">{t("tableWorkstream")}</th>
                      <th className="px-3 py-1.5 font-semibold">{t("tableProgress")}</th>
                      <th className="px-3 py-1.5 text-right font-semibold">{t("tableSpend")}</th>
                      <th className="px-3 py-1.5 font-semibold">{t("tableStatus")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {[
                      { ws: t("wsMigration"), pct: 92, spent: "¥186,400", budget: "¥200,000", ok: true },
                      { ws: t("wsIntegration"), pct: 78, spent: "¥124,800", budget: "¥140,000", ok: true },
                      { ws: t("wsUat"), pct: 45, spent: "¥58,200", budget: "¥50,000", ok: false },
                    ].map((row) => (
                      <tr key={row.ws} className="border-t border-[var(--border-hairline)]">
                        <td className="px-3 py-1.5">{row.ws}</td>
                        <td className="px-3 py-1.5">
                          <span className="inline-flex items-center gap-2">
                            <span className="relative inline-block h-[5px] w-16 overflow-hidden rounded-full bg-[var(--bg-surface-active)]">
                              <span
                                className="absolute inset-y-0 left-0 rounded-full"
                                style={{
                                  width: `${row.pct}%`,
                                  background: row.ok ? "var(--accent)" : "var(--status-warning-dot)",
                                }}
                              />
                            </span>
                            {row.pct}%
                          </span>
                        </td>
                        <td className="px-3 py-1.5 text-right">
                          {row.spent} <span className="text-[var(--text-tertiary)]">/ {row.budget}</span>
                        </td>
                        <td className="px-3 py-1.5">
                          <Badge tone={row.ok ? "success" : "danger"} size="sm">
                            {row.ok ? t("statusNormal") : t("statusOver")}
                          </Badge>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>

              {/* Risk-based approval card */}
              <Card accentStripe="warning" className="mb-2">
                <CardHeader
                  icon={<ShieldAlert strokeWidth={1.75} />}
                  iconTone="warning"
                  title={t("approvalTitle")}
                  description={t("approvalSubtitle")}
                  actions={
                    approval === "pending" ? (
                      <Badge tone="warning" dot pulse>
                        {t("approvalPending")}
                      </Badge>
                    ) : undefined
                  }
                />

                <div
                  className="my-3 rounded-[var(--radius-md)] text-[13px] leading-[19px]"
                  style={{ background: "var(--bg-surface-subtle)", boxShadow: "inset 0 0 0 1px var(--border-hairline)" }}
                >
                  <div className="flex items-center gap-3 px-3 py-2">
                    <span className="w-[52px] shrink-0 text-[12px] text-[var(--text-tertiary)]">{t("payloadRecipients")}</span>
                    <span className="flex min-w-0 flex-wrap items-center gap-1.5">
                      <Chip avatar="飞" gradient={AVATARS.echo}>
                        {t("payloadGroup")} <span className="font-normal text-[var(--text-tertiary)]">· {t("payloadMembers")}</span>
                      </Chip>
                      <Chip avatar="周" gradient={AVATARS.user}>
                        @周明远
                      </Chip>
                      <Chip avatar="林" gradient={AVATARS.nova}>
                        @林晓
                      </Chip>
                    </span>
                  </div>
                  <div className="flex items-center gap-3 border-t border-[var(--border-hairline)] px-3 py-2">
                    <span className="w-[52px] shrink-0 text-[12px] text-[var(--text-tertiary)]">{t("payloadContent")}</span>
                    <span className="min-w-0 truncate text-[var(--text-primary)]">
                      {t("payloadPreview")} <span className="text-[var(--text-secondary)]">{t("payloadAttachment")}</span>
                    </span>
                  </div>
                </div>

                {approval === "pending" ? (
                  <div className="flex flex-wrap items-center gap-2">
                    <Button variant="primary" size="sm" leftIcon={<Check strokeWidth={2.25} />} onClick={() => setApproval("once")}>
                      {t("approvalAllowOnce")}
                    </Button>
                    <Button variant="secondary" size="sm" onClick={() => setApproval("always")}>
                      {t("approvalAllowAlways")}
                    </Button>
                    <Button variant="danger" size="sm" onClick={() => setApproval("rejected")}>
                      {t("approvalReject")}
                    </Button>
                    <span className="ml-auto hidden items-center gap-1.5 text-[12px] text-[var(--text-tertiary)] sm:flex">
                      <Pause className="h-3.5 w-3.5" strokeWidth={1.75} />
                      {t("approvalHint")}
                    </span>
                  </div>
                ) : (
                  <div className="flex items-center justify-between gap-2">
                    <Badge tone={approval === "rejected" ? "danger" : "success"} dot>
                      {approval === "once"
                        ? t("approvalDoneOnce")
                        : approval === "always"
                          ? t("approvalDoneAlways")
                          : t("approvalDoneReject")}
                    </Badge>
                    <Button variant="ghost" size="xs" onClick={() => setApproval("pending")}>
                      {t("approvalReset")}
                    </Button>
                  </div>
                )}
              </Card>
            </div>
          </div>

          {/* Floating glass composer */}
          <div className="pointer-events-none absolute inset-x-0 bottom-3.5 z-[var(--z-composer)] flex justify-center px-5">
            <div className="bs-glass-floating pointer-events-auto flex h-[54px] w-full max-w-[760px] items-center gap-1 rounded-[var(--radius-composer)] pl-2 pr-2">
              <Tooltip content={t("tipAttach")}>
                <IconButton label={t("tipAttach")} nativeTitle={false} pill>
                  <Plus strokeWidth={1.75} />
                </IconButton>
              </Tooltip>
              <span
                className="inline-flex h-7 shrink-0 items-center gap-1 rounded-full pl-1.5 pr-2.5 text-[12.5px] font-medium text-[var(--text-secondary)]"
                style={{ boxShadow: "inset 0 0 0 1px var(--border-subtle)" }}
              >
                <AtSign className="h-3.5 w-3.5" strokeWidth={1.75} />
                Bot
              </span>
              <input
                value={composer}
                onChange={(e) => setComposer(e.target.value)}
                placeholder={t("composerPlaceholder")}
                aria-label={t("composerPlaceholder")}
                className="min-w-0 flex-1 bg-transparent pl-2 text-[14px] text-[var(--text-primary)] outline-none placeholder:text-[var(--text-tertiary)]"
              />
              <Button variant="glass" size="sm" pill className="!h-9 hidden sm:inline-flex" leftIcon={<VoiceWave />}>
                {t("voiceLive")}
              </Button>
              <Tooltip content={t("tipSend")} shortcut="⏎">
                <IconButton label={t("tipSend")} nativeTitle={false} variant="primary" size="lg" pill>
                  <ArrowUp strokeWidth={2.2} />
                </IconButton>
              </Tooltip>
            </div>
          </div>
        </div>

        {/* ── Inspector card ───────────────────────────────────────────── */}
        <aside className="bs-canvas-card flex w-full shrink-0 flex-col lg:w-[372px]">
          <div className="flex h-[54px] shrink-0 items-center gap-2 border-b border-[var(--border-hairline)] pl-3.5 pr-2.5">
            <SegmentedControl<"computer" | "evidence">
              ariaLabel="Inspector view"
              size="sm"
              value={inspectorView}
              onChange={setInspectorView}
              options={[
                { value: "computer", label: t("inspectorComputer"), icon: <Monitor strokeWidth={1.75} /> },
                { value: "evidence", label: t("inspectorEvidence"), icon: <FileText strokeWidth={1.75} /> },
              ]}
            />
            <div className="ml-auto flex items-center gap-0.5">
              <ToolbarIcon label={t("tipExpand")}>
                <Maximize2 strokeWidth={1.75} />
              </ToolbarIcon>
              <ToolbarIcon label={t("tipHidePanel")} shortcut="⌥⌘I">
                <PanelRight strokeWidth={1.75} />
              </ToolbarIcon>
            </div>
          </div>

          <div className="flex flex-1 flex-col gap-3 px-4 pb-4 pt-3.5">
            <div className="flex items-center gap-2">
              <Badge tone={controlling ? "warning" : "success"} dot pulse className="!h-[26px] !px-2.5 !text-[12px] !font-semibold">
                {controlling ? t("vncControlling") : t("vncObserving")}
              </Badge>
              <div className="ml-auto flex items-center gap-1.5">
                <Button variant="secondary" size="xs" leftIcon={<Pause strokeWidth={1.9} />}>
                  {t("vncPause")}
                </Button>
                <Button
                  variant={controlling ? "danger" : "primary"}
                  size="xs"
                  leftIcon={<Hand strokeWidth={1.9} />}
                  onClick={() => setControlling((v) => !v)}
                >
                  {controlling ? t("vncRelease") : t("vncTakeOver")}
                </Button>
              </div>
            </div>

            <VncPreview controlling={controlling} />

            <div className="-mt-1 flex items-center gap-2.5 text-[11.5px] leading-[16px] tabular-nums text-[var(--text-secondary)]">
              <span>Ubuntu 24.04 · 1920×1200</span>
              <span className="h-[3px] w-[3px] rounded-full bg-[var(--text-tertiary)]" />
              <span>{t("vncLatency")}</span>
              <span className="h-[3px] w-[3px] rounded-full bg-[var(--text-tertiary)]" />
              <span>30 fps</span>
            </div>

            <div className="flex items-center justify-between text-[12px] font-semibold tracking-[0.01em] text-[var(--text-secondary)]">
              <span>{t("stepsTitle")}</span>
              <span className="tabular-nums text-[var(--text-tertiary)]">4 / 5</span>
            </div>
            <div
              className="flex flex-col rounded-[12px] py-1"
              style={{ background: "var(--bg-surface-subtle)", boxShadow: "inset 0 0 0 1px var(--border-hairline)" }}
            >
              {steps.map((step) => (
                <div key={step.label} className="flex items-center gap-2.5 px-3 py-[5px] text-[13px] leading-[19px]">
                  <StepIcon state={step.state} />
                  <span className={`min-w-0 flex-1 truncate ${step.state === "todo" ? "text-[var(--text-secondary)]" : "text-[var(--text-primary)]"}`}>
                    {step.label}
                  </span>
                  <span className="text-[11.5px] tabular-nums text-[var(--text-tertiary)]">{step.time}</span>
                </div>
              ))}
            </div>

            <div className="flex items-center justify-between pt-1 text-[12px] font-semibold tracking-[0.01em] text-[var(--text-secondary)]">
              <span>{t("inspectorEvidence")}</span>
              <span className="text-[var(--accent-text)]">{t("evidenceAll")}</span>
            </div>
            <div className="flex flex-col gap-2">
              <FileRow kind="PDF" gradient="var(--avatar-orchid)" name={t("filePdfName")} meta={t("filePdfMeta")} level={t("evidenceL4")} />
              <FileRow kind="XLS" gradient="var(--avatar-teal)" name={t("fileXlsName")} meta={t("fileXlsMeta")} level={t("evidenceL3")} />
            </div>

            <div className="mt-auto flex items-center justify-center gap-1.5 pt-2 text-[12px] text-[var(--text-tertiary)]">
              <Lock className="h-3.5 w-3.5" strokeWidth={1.75} />
              {t("inspectorFoot")}
            </div>
          </div>
        </aside>
      </div>

      {/* Standalone BotDock capsule */}
      <div className="mt-4 flex justify-end pr-2">
        <div className="bs-glass-capsule inline-flex h-12 items-center gap-2.5 pl-3 pr-1.5">
          <span className="h-5 w-[3px] rounded-full bg-[var(--border-strong)]" aria-hidden="true" />
          {[
            { initials: "L", gradient: AVATARS.ledger, count: 3, tone: "danger" as const },
            { initials: "A", gradient: AVATARS.atlas, count: 1, tone: "warning" as const },
            { initials: "N", gradient: AVATARS.nova, count: 2, tone: "info" as const },
          ].map((b) => (
            <span key={b.initials} className="relative">
              <Avatar initials={b.initials} gradient={b.gradient} size={30} />
              <CountBadge
                count={b.count}
                tone={b.tone}
                size="sm"
                ring
                className="absolute -right-1.5 -top-1.5"
              />
            </span>
          ))}
          <Tooltip content={t("dockQuickSend")} shortcut="⌥Space">
            <IconButton label={t("dockQuickSend")} nativeTitle={false} pill size="md">
              <Plus strokeWidth={1.75} />
            </IconButton>
          </Tooltip>
        </div>
      </div>
    </section>
  );
}

function ToolPill({
  icon,
  label,
  meta,
  done = false,
  muted = false,
}: {
  icon: ReactNode;
  label: string;
  meta?: string;
  done?: boolean;
  muted?: boolean;
}) {
  return (
    <span
      className="inline-flex h-[30px] items-center gap-[7px] rounded-full pl-2 pr-3 text-[12px] text-[var(--text-secondary)] [&>svg]:h-3.5 [&>svg]:w-3.5"
      style={{ background: "var(--bg-surface-subtle)", boxShadow: "inset 0 0 0 1px var(--border-hairline)" }}
    >
      {done && (
        <span className="inline-flex h-4 w-4 items-center justify-center rounded-full bg-[var(--status-success-bg)] text-[var(--status-success-fg)]">
          <Check className="h-2.5 w-2.5" strokeWidth={2.8} />
        </span>
      )}
      <span className="inline-flex text-[var(--text-tertiary)] [&>svg]:h-3.5 [&>svg]:w-3.5">{icon}</span>
      <span className={muted ? "font-medium" : "font-medium text-[var(--text-primary)]"}>{label}</span>
      {meta && <span className="tabular-nums text-[var(--text-tertiary)]">· {meta}</span>}
      {muted && <ChevronRight className="h-3 w-3 text-[var(--text-tertiary)]" strokeWidth={2} />}
    </span>
  );
}

function Chip({ avatar, gradient, children }: { avatar: string; gradient: string; children: ReactNode }) {
  return (
    <span
      className="inline-flex h-6 items-center gap-1.5 rounded-full pl-[3px] pr-2 text-[12px] font-medium text-[var(--text-primary)]"
      style={{ background: "var(--bg-control)", boxShadow: "inset 0 0 0 1px var(--border-subtle)" }}
    >
      <Avatar initials={avatar} gradient={gradient} size={18} />
      {children}
    </span>
  );
}

function StepIcon({ state }: { state: "done" | "wait" | "todo" }) {
  if (state === "done") {
    return (
      <span className="inline-flex h-[18px] w-[18px] shrink-0 items-center justify-center rounded-full bg-[var(--status-success-bg)] text-[var(--status-success-fg)]">
        <Check className="h-2.5 w-2.5" strokeWidth={2.8} />
      </span>
    );
  }
  if (state === "wait") {
    return (
      <span className="inline-flex h-[18px] w-[18px] shrink-0 items-center justify-center rounded-full bg-[var(--status-warning-bg)]">
        <StatusDot tone="warning" pulse className="!h-[7px] !w-[7px]" />
      </span>
    );
  }
  return (
    <span
      className="inline-flex h-[18px] w-[18px] shrink-0 rounded-full"
      style={{ boxShadow: "inset 0 0 0 1.5px var(--border-strong)" }}
    />
  );
}

function FileRow({ kind, gradient, name, meta, level }: { kind: string; gradient: string; name: string; meta: string; level: string }) {
  return (
    <Card interactive padded={false} className="flex items-center gap-3 !rounded-[12px] px-3 py-2.5" onClick={() => undefined}>
      <span
        className="relative flex h-[38px] w-8 shrink-0 items-end justify-center rounded-[6px] pb-1 text-[8.5px] font-bold tracking-[0.03em]"
        style={{ background: gradient, color: "var(--avatar-fg)", boxShadow: "var(--avatar-rim)" }}
      >
        {kind}
      </span>
      <span className="min-w-0 flex-1">
        <span className="block truncate text-[13px] font-medium leading-[18px]">{name}</span>
        <span className="flex items-center gap-2 text-[11.5px] leading-[16px] tabular-nums text-[var(--text-secondary)]">
          {meta}
          <Badge tone="info" size="sm" className="!h-[17px] !px-1.5 !text-[10.5px]">
            {level}
          </Badge>
        </span>
      </span>
      <ChevronRight className="h-4 w-4 text-[var(--text-tertiary)]" strokeWidth={1.75} />
    </Card>
  );
}

function VoiceWave() {
  return (
    <span className="inline-flex h-4 items-center gap-[2px]" aria-hidden="true">
      {[6, 12, 16, 9, 13, 5].map((h, i) => (
        <i
          key={i}
          className="block w-[2px] rounded-[1px] bg-current"
          style={{ height: h, animation: `bs-wave 1.2s ease-in-out ${-0.2 * (i + 1)}s infinite` }}
        />
      ))}
    </span>
  );
}

function VncPreview({ controlling }: { controlling: boolean }) {
  return (
    <div
      className="relative aspect-[4/3] shrink-0 overflow-hidden rounded-[12px]"
      style={{ background: "var(--vnc-backdrop)", boxShadow: "inset 0 0 0 1px var(--border-subtle), 0 8px 22px -12px rgba(0,0,0,0.4)" }}
    >
      <div
        className="absolute inset-x-0 top-0 flex h-3 items-center gap-2 px-2 text-[7.5px] font-medium text-[var(--avatar-fg)]"
        style={{ background: "rgba(12,14,20,0.55)" }}
      >
        Atlas · Chromium <span className="ml-auto tabular-nums">14:31</span>
      </div>
      <div
        className="absolute inset-x-3.5 bottom-5 top-[22px] flex flex-col overflow-hidden rounded-[7px]"
        style={{ background: "var(--vnc-page)", boxShadow: "0 10px 28px rgba(0,0,0,0.38), 0 0 0 0.5px rgba(0,0,0,0.3)" }}
      >
        <div className="flex h-[18px] shrink-0 items-center gap-1.5 px-2" style={{ background: "var(--vnc-chrome)", borderBottom: "1px solid var(--vnc-line)" }}>
          {(["--traffic-close", "--traffic-minimize", "--traffic-zoom"] as const).map((v) => (
            <i key={v} className="block h-1.5 w-1.5 rounded-full" style={{ background: `var(${v})` }} />
          ))}
          <span className="ml-1 h-2.5 flex-1 rounded-[3px]" style={{ background: "var(--vnc-page)", boxShadow: "inset 0 0 0 0.5px var(--vnc-line)" }} />
        </div>
        <div className="flex min-h-0 flex-1">
          <div className="flex w-12 flex-col gap-1 p-1.5" style={{ borderRight: "1px solid var(--vnc-line)" }}>
            {[1, 2, 3, 4].map((i) => (
              <i key={i} className="block h-1 rounded" style={{ background: i === 1 ? "var(--vnc-bar)" : "var(--vnc-muted)" }} />
            ))}
          </div>
          <div className="flex min-w-0 flex-1 flex-col gap-1.5 p-2" style={{ color: "var(--vnc-ink)" }}>
            <div className="text-[8.5px] font-bold tracking-[-0.01em]">ERP · W51</div>
            <div className="flex gap-1">
              {["78%", "94.7%", "1"].map((v) => (
                <div key={v} className="flex-1 rounded-[4px] px-1.5 py-1" style={{ background: "var(--vnc-chrome)" }}>
                  <div className="text-[9px] font-bold tabular-nums">{v}</div>
                </div>
              ))}
            </div>
            <div className="flex min-h-0 flex-1 items-end gap-1 rounded-[4px] p-1.5" style={{ background: "var(--vnc-chrome)" }}>
              {[40, 54, 62, 70, 86, 58].map((h, i) => (
                <span
                  key={i}
                  className="block flex-1 rounded-t-[2px]"
                  style={{ height: `${h}%`, background: i === 4 ? "var(--vnc-bar-hi)" : i === 5 ? "var(--vnc-bar-warn)" : "var(--vnc-bar)" }}
                />
              ))}
            </div>
          </div>
        </div>
      </div>
      <span
        className="absolute left-[62%] top-[56%] rounded-[7px] px-1.5 text-[8px] font-semibold leading-[14px]"
        style={{ background: "var(--avatar-indigo)", color: "var(--avatar-fg)", boxShadow: "0 2px 6px rgba(0,0,0,0.25)" }}
      >
        {controlling ? "You" : "Atlas"}
      </span>
      <span
        className="absolute bottom-1.5 right-2 inline-flex items-center gap-1 rounded-[6px] px-1.5 py-0.5 text-[8px] font-bold tracking-[0.04em]"
        style={{ background: "rgba(0,0,0,0.42)", color: "var(--avatar-fg)" }}
      >
        <i className="block h-[5px] w-[5px] rounded-full" style={{ background: "var(--traffic-close)" }} />
        LIVE
      </span>
    </div>
  );
}
