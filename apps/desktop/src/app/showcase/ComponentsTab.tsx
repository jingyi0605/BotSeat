import { useEffect, useRef, useState, type ReactNode } from "react";
import {
  AlertTriangle,
  ArrowRight,
  AppWindow,
  Bell,
  Building2,
  ChevronDown,
  Command,
  Copy,
  Download,
  Globe,
  Grid3x3,
  KeyRound,
  LayoutList,
  LogOut,
  PanelRight,
  Plus,
  RefreshCw,
  Rocket,
  Settings,
  Share2,
  Sparkles,
  Trash2,
  Unplug,
} from "lucide-react";
import {
  Badge,
  Banner,
  Button,
  Card,
  CardFooter,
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
  Input,
  Modal,
  PasswordInput,
  SearchInput,
  SegmentedControl,
  StatusDot,
  Switch,
  Textarea,
  Tooltip,
} from "../../components/ui";
import type { ShowcaseTranslate } from "../../i18n/showcase";

type SandboxId = "none" | "docker" | "local-vm" | "cloud";
type LazyPolicy = "auto" | "pin" | "lazy";

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="grid grid-cols-1 items-center gap-2 py-3 sm:grid-cols-[92px_1fr] sm:gap-4">
      <div className="text-[11px] font-semibold uppercase tracking-[0.06em] text-[var(--text-tertiary)]">{label}</div>
      <div className="flex flex-wrap items-center gap-2">{children}</div>
    </div>
  );
}

export function ComponentsTab({ t }: { t: ShowcaseTranslate }) {
  const [saving, setSaving] = useState(false);
  const saveTimer = useRef<number | undefined>(undefined);
  const [modalOpen, setModalOpen] = useState(false);
  const [dangerOpen, setDangerOpen] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [bannerVisible, setBannerVisible] = useState(true);
  const [workspaceName, setWorkspaceName] = useState("星河 ERP 升级");
  const [range, setRange] = useState<"24h" | "7d" | "30d" | "90d">("7d");
  const [density, setDensity] = useState<"list" | "grid">("list");
  const [segSize, setSegSize] = useState<"xs" | "sm" | "md">("sm");
  const [botDock, setBotDock] = useState(true);
  const [compact, setCompact] = useState(false);
  const [notify, setNotify] = useState(true);
  const [inspector, setInspector] = useState(true);
  const [sandbox, setSandbox] = useState<SandboxId>("docker");
  const [toolPolicies, setToolPolicies] = useState<Record<string, LazyPolicy>>({
    "feishu.message.send": "pin",
    "sheets.query": "auto",
    "openapi.erp.export": "lazy",
  });

  useEffect(() => () => window.clearTimeout(saveTimer.current), []);

  const simulateSave = () => {
    setSaving(true);
    window.clearTimeout(saveTimer.current);
    saveTimer.current = window.setTimeout(() => setSaving(false), 1800);
  };

  return (
    <section aria-label="Core Components and Operations" className="space-y-5">
      <div className="space-y-2.5">
        <Banner
          tone="danger"
          heading={t("bannerEnterpriseHeading")}
          icon={<Unplug strokeWidth={1.9} />}
          action={
            <Button variant="secondary" size="xs" leftIcon={<RefreshCw strokeWidth={1.9} />}>
              {t("retryConnect")}
            </Button>
          }
        >
          {t("enterpriseBanner")}
        </Banner>
        {bannerVisible && (
          <Banner
            tone="info"
            heading={t("bannerInfoHeading")}
            icon={<Rocket strokeWidth={1.9} />}
            action={
              <Button variant="primary" size="xs">
                {t("bannerRelaunch")}
              </Button>
            }
            onDismiss={() => setBannerVisible(false)}
            dismissLabel={t("dismiss")}
          >
            {t("bannerInfoBody")}
          </Banner>
        )}
      </div>

      <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
        {/* ── Buttons ─────────────────────────────────────────────── */}
        <Card>
          <CardHeader title={t("compButtonsHeading")} description={t("compButtonsDesc")} />
          <div className="mt-2 divide-y divide-[var(--border-hairline)]">
            <Row label={t("rowVariants")}>
              <Button variant="primary">Primary</Button>
              <Button variant="secondary">Secondary</Button>
              <Button variant="glass">Glass</Button>
              <Button variant="ghost">Ghost</Button>
              <Button variant="danger">Danger</Button>
              <Button variant="danger-solid">Danger Solid</Button>
            </Row>
            <Row label={t("rowSizes")}>
              <Button variant="primary" size="xs">XS · 26</Button>
              <Button variant="primary" size="sm">SM · 30</Button>
              <Button variant="primary" size="md">MD · 34</Button>
              <Button variant="primary" size="lg">LG · 40</Button>
            </Row>
            <Row label={t("rowIcons")}>
              <Button variant="primary" leftIcon={<Rocket strokeWidth={1.9} />}>
                {t("btnDeploy")}
              </Button>
              <Button variant="secondary" rightIcon={<ArrowRight strokeWidth={1.9} />}>
                {t("btnContinue")}
              </Button>
              <Button variant="secondary" leftIcon={<Download strokeWidth={1.9} />} rightIcon={<ChevronDown strokeWidth={1.9} />}>
                {t("btnExport")}
              </Button>
              <Button variant="glass" pill leftIcon={<Sparkles strokeWidth={1.9} />}>
                Glass Pill
              </Button>
            </Row>
            <Row label={t("rowStates")}>
              <Button variant="primary" loading={saving} loadingLabel={t("btnSaving")} onClick={simulateSave}>
                {t("btnSave")}
              </Button>
              <Button variant="secondary" loading loadingLabel={t("btnLoading")}>
                {t("btnExport")}
              </Button>
              <Button variant="primary" disabled>
                {t("btnDisabled")}
              </Button>
              <Button variant="secondary" disabled leftIcon={<Plus strokeWidth={1.9} />}>
                {t("btnDisabled")}
              </Button>
            </Row>
            <Row label={t("rowIconButtons")}>
              {(
                [
                  ["ghost", <Bell key="i" strokeWidth={1.75} />, "Ghost"],
                  ["secondary", <Settings key="i" strokeWidth={1.75} />, "Secondary"],
                  ["glass", <Share2 key="i" strokeWidth={1.75} />, "Glass"],
                  ["primary", <Plus key="i" strokeWidth={2} />, "Primary"],
                  ["danger", <Trash2 key="i" strokeWidth={1.75} />, "Danger"],
                ] as const
              ).map(([variant, icon, name]) => (
                <Tooltip key={variant} content={`${name} IconButton`}>
                  <IconButton label={`${name} IconButton`} nativeTitle={false} variant={variant}>
                    {icon}
                  </IconButton>
                </Tooltip>
              ))}
              <span className="mx-1 h-5 w-px bg-[var(--border-subtle)]" aria-hidden="true" />
              <IconButton label="Loading" variant="secondary" loading>
                <RefreshCw strokeWidth={1.75} />
              </IconButton>
              <IconButton label="Send" variant="primary" size="lg" pill>
                <ArrowRight strokeWidth={2} />
              </IconButton>
            </Row>
          </div>
        </Card>

        {/* ── Inputs ──────────────────────────────────────────────── */}
        <Card>
          <CardHeader title={t("compInputsHeading")} description={t("compInputsDesc")} />
          <div className="mt-4 grid grid-cols-1 gap-4 sm:grid-cols-2">
            <Input
              label={t("inputServerLabel")}
              hint={t("inputServerHint")}
              leftIcon={<Globe strokeWidth={1.75} />}
              placeholder="https://botseat.example.com"
            />
            <PasswordInput
              label={t("inputKeyLabel")}
              hint={t("inputKeyHint")}
              leftIcon={<KeyRound strokeWidth={1.75} />}
              defaultValue="bs_live_7f3a9c2e81d4"
              showLabel={t("showPassword")}
              hideLabel={t("hidePassword")}
            />
            <Input
              label={t("inputClearLabel")}
              clearable
              clearLabel={t("clear")}
              value={workspaceName}
              onChange={(e) => setWorkspaceName(e.target.value)}
              onClear={() => setWorkspaceName("")}
            />
            <Input label={t("inputSsrfLabel")} defaultValue="http://169.254.169.254" error={t("inputSsrfError")} />
          </div>
          <div className="mt-4 flex flex-wrap items-center gap-3">
            <SearchInput className="max-w-[280px]" placeholder={t("searchPlaceholder")} clearLabel={t("clear")} />
            <SearchInput className="max-w-[320px]" size="md" shortcutHint="⇧⌘F" placeholder={t("searchPlaceholder")} clearLabel={t("clear")} />
          </div>
          <Textarea
            className="mt-4"
            label={t("inputNotesLabel")}
            hint={t("inputNotesHint")}
            placeholder={t("inputNotesPlaceholder")}
          />
        </Card>

        {/* ── Segmented & Switch ──────────────────────────────────── */}
        <Card>
          <CardHeader title={t("compSelectionHeading")} description={t("compSelectionDesc")} />
          <div className="mt-2 divide-y divide-[var(--border-hairline)]">
            <Row label={t("rowSizes")}>
              <SegmentedControl<"xs" | "sm" | "md">
                ariaLabel="Segmented size"
                size={segSize}
                value={segSize}
                onChange={setSegSize}
                options={[
                  { value: "xs", label: "Extra small" },
                  { value: "sm", label: "Small" },
                  { value: "md", label: "Medium" },
                ]}
              />
            </Row>
            <Row label="Pill">
              <SegmentedControl<"list" | "grid">
                ariaLabel="Density"
                pill
                value={density}
                onChange={setDensity}
                options={[
                  { value: "list", label: "List", icon: <LayoutList strokeWidth={1.75} /> },
                  { value: "grid", label: "Grid", icon: <Grid3x3 strokeWidth={1.75} /> },
                ]}
              />
            </Row>
            <Row label="Full width">
              <SegmentedControl<"24h" | "7d" | "30d" | "90d">
                ariaLabel="Usage window"
                size="md"
                fullWidth
                value={range}
                onChange={setRange}
                options={[
                  { value: "24h", label: "24h" },
                  { value: "7d", label: "7d" },
                  { value: "30d", label: "30d" },
                  { value: "90d", label: "90d", disabled: true },
                ]}
              />
            </Row>
          </div>
          <div className="mt-1 divide-y divide-[var(--border-hairline)] border-t border-[var(--border-hairline)]">
            <SwitchRow
              label={t("switchBotDock")}
              description={t("switchBotDockDesc")}
              control={<Switch checked={botDock} onCheckedChange={setBotDock} ariaLabel="Toggle BotDock" />}
            />
            <SwitchRow
              label={t("switchCompact")}
              control={<Switch size="sm" checked={compact} onCheckedChange={setCompact} ariaLabel={t("switchCompact")} />}
            />
            <SwitchRow
              label={t("switchLocked")}
              control={
                <span className="flex items-center gap-3">
                  <Switch checked disabled onCheckedChange={() => undefined} ariaLabel={`${t("switchLocked")} on`} />
                  <Switch checked={false} disabled onCheckedChange={() => undefined} ariaLabel={`${t("switchLocked")} off`} />
                </span>
              }
            />
          </div>
        </Card>

        {/* ── Badges ─────────────────────────────────────────────── */}
        <Card>
          <CardHeader title={t("compBadgesHeading")} />
          <div className="mt-2 divide-y divide-[var(--border-hairline)]">
            <Row label="Status">
              <Badge tone="neutral">Neutral</Badge>
              <Badge tone="success" dot>
                {t("toneSuccess")}
              </Badge>
              <Badge tone="warning" dot>
                {t("toneWarning")}
              </Badge>
              <Badge tone="danger" dot>
                {t("toneDanger")}
              </Badge>
              <Badge tone="info" pulse>
                {t("toneInfo")}
              </Badge>
              <Badge tone="accent">Accent</Badge>
            </Row>
            <Row label="Compact">
              <Badge tone="enterprise" size="sm" icon={<Building2 strokeWidth={2} />}>
                Enterprise
              </Badge>
              <Badge tone="success" size="sm" pulse>
                Running
              </Badge>
              <Badge tone="neutral" size="sm">
                Composio
              </Badge>
              <Badge tone="warning" size="sm">
                Write
              </Badge>
            </Row>
            <Row label="Counts">
              <CountBadge count={3} />
              <CountBadge count={12} tone="warning" />
              <CountBadge count={2} tone="info" />
              <CountBadge count={7} tone="neutral" />
              <CountBadge count={128} />
              <span className="mx-1 h-5 w-px bg-[var(--border-subtle)]" aria-hidden="true" />
              <span className="inline-flex items-center gap-3 text-[12px] text-[var(--text-secondary)]">
                <span className="inline-flex items-center gap-1.5">
                  <StatusDot tone="success" pulse /> Online
                </span>
                <span className="inline-flex items-center gap-1.5">
                  <StatusDot tone="info" pulse /> Running
                </span>
                <span className="inline-flex items-center gap-1.5">
                  <StatusDot tone="warning" /> Idle
                </span>
                <span className="inline-flex items-center gap-1.5">
                  <StatusDot tone="neutral" /> Offline
                </span>
              </span>
            </Row>
          </div>
        </Card>

        {/* ── Overlays ───────────────────────────────────────────── */}
        <Card className="lg:col-span-2">
          <CardHeader title={t("compOverlaysHeading")} description={t("compOverlaysDesc")} />
          <div className="mt-4 flex flex-wrap items-center gap-2">
            <Tooltip content={t("tipCommandPalette")} shortcut="⌘K">
              <Button variant="secondary" leftIcon={<Command strokeWidth={1.75} />}>
                {t("tipCommandPalette")}
              </Button>
            </Tooltip>
            <Tooltip content={t("tipNewWindow")} shortcut="⇧⌘N" side="bottom">
              <IconButton label={t("tipNewWindow")} nativeTitle={false} variant="secondary">
                <AppWindow strokeWidth={1.75} />
              </IconButton>
            </Tooltip>
            <Tooltip content={t("tipShare")} shortcut="⌥⌘C" side="right">
              <IconButton label={t("tipShare")} nativeTitle={false} variant="glass">
                <Copy strokeWidth={1.75} />
              </IconButton>
            </Tooltip>

            <span className="mx-1.5 h-6 w-px bg-[var(--border-subtle)]" aria-hidden="true" />

            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="secondary" rightIcon={<ChevronDown strokeWidth={1.9} />}>
                  {t("menuOpen")}
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent>
                <DropdownMenuLabel>{t("menuSpaceLabel")}</DropdownMenuLabel>
                <DropdownMenuItem icon={<Command strokeWidth={1.75} />} shortcut="⌘K">
                  {t("menuCommandPalette")}
                </DropdownMenuItem>
                <DropdownMenuItem icon={<Settings strokeWidth={1.75} />} shortcut="⌘,">
                  {t("menuOpenSettings")}
                </DropdownMenuItem>
                <DropdownMenuItem icon={<RefreshCw strokeWidth={1.75} />} shortcut="⇧⌘P">
                  {t("menuSwitchSpace")}
                </DropdownMenuItem>
                <DropdownMenuSeparator />
                <DropdownMenuCheckboxItem checked={inspector} onCheckedChange={setInspector} shortcut="⌥⌘I">
                  {t("menuShowInspector")}
                </DropdownMenuCheckboxItem>
                <DropdownMenuCheckboxItem checked={notify} onCheckedChange={setNotify}>
                  {t("switchBotDock")}
                </DropdownMenuCheckboxItem>
                <DropdownMenuSeparator />
                <DropdownMenuItem danger icon={<LogOut strokeWidth={1.75} />} shortcut="⇧⌘Q">
                  {t("menuSignOut")}
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>

            <span className="mx-1.5 h-6 w-px bg-[var(--border-subtle)]" aria-hidden="true" />

            <Button variant="primary" leftIcon={<PanelRight strokeWidth={1.75} />} onClick={() => setModalOpen(true)}>
              {t("openModal")}
            </Button>
            <Button variant="danger" leftIcon={<Trash2 strokeWidth={1.75} />} onClick={() => setDangerOpen(true)}>
              {t("openDangerModal")}
            </Button>
          </div>
        </Card>

        {/* ── Multi-sandbox selector ─────────────────────────────── */}
        <Card>
          <CardHeader title={t("sandboxHeading")} />
          <div role="radiogroup" aria-label={t("sandboxHeading")} className="mt-4 grid grid-cols-1 gap-2.5 sm:grid-cols-2">
            {(
              [
                { id: "none", title: t("sandboxNone"), desc: t("sandboxNoneDesc"), status: "Ready" },
                { id: "docker", title: t("sandboxDocker"), desc: t("sandboxDockerDesc"), status: "Detected" },
                { id: "local-vm", title: t("sandboxLocalVm"), desc: t("sandboxLocalVmDesc"), status: "macOS 26+" },
                { id: "cloud", title: t("sandboxCloud"), desc: t("sandboxCloudDesc"), status: "BYO Key" },
              ] as const
            ).map((item) => {
              const selected = sandbox === item.id;
              return (
                <Card
                  key={item.id}
                  interactive
                  selected={selected}
                  role="radio"
                  aria-checked={selected}
                  onClick={() => setSandbox(item.id)}
                  className="!rounded-[12px] !p-3"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[13px] font-medium text-[var(--text-primary)]">{item.title}</span>
                    <Badge tone={selected ? "success" : "neutral"} size="sm" dot={selected}>
                      {item.status}
                    </Badge>
                  </div>
                  <p className="mt-1 text-[12px] leading-[17px] text-[var(--text-secondary)]">{item.desc}</p>
                </Card>
              );
            })}
          </div>
          <CardFooter>
            <Button variant="ghost" size="sm">
              {t("modalCancel")}
            </Button>
            <Button variant="primary" size="sm" rightIcon={<ArrowRight strokeWidth={1.9} />}>
              {t("btnContinue")}
            </Button>
          </CardFooter>
        </Card>

        {/* ── LazyToolCatalog ────────────────────────────────────── */}
        <Card>
          <CardHeader title={t("lazyHeading")} />
          <div className="mt-2 divide-y divide-[var(--border-hairline)]">
            {[
              { name: "feishu.message.send", source: "Pipedream", mode: "Write" as const },
              { name: "sheets.query", source: "Composio", mode: "Read" as const },
              { name: "openapi.erp.export", source: "OpenAPI 3.1", mode: "Write" as const },
            ].map((tool) => (
              <div key={tool.name} className="flex flex-wrap items-center justify-between gap-2 py-3">
                <div className="flex min-w-0 items-center gap-2">
                  <span className="text-code truncate text-[var(--text-primary)]">{tool.name}</span>
                  <Badge tone="neutral" size="sm">
                    {tool.source}
                  </Badge>
                  <Badge tone={tool.mode === "Read" ? "success" : "warning"} size="sm">
                    {tool.mode}
                  </Badge>
                </div>
                <SegmentedControl<LazyPolicy>
                  ariaLabel={`Policy for ${tool.name}`}
                  size="xs"
                  value={toolPolicies[tool.name]}
                  onChange={(next) => setToolPolicies((prev) => ({ ...prev, [tool.name]: next }))}
                  options={[
                    { value: "auto", label: "Auto" },
                    { value: "pin", label: "Pin" },
                    { value: "lazy", label: "Lazy" },
                  ]}
                />
              </div>
            ))}
          </div>
        </Card>

        {/* ── Enterprise read-only usage ─────────────────────────── */}
        <Card className="lg:col-span-2">
          <CardHeader title={t("usageHeading")} icon={<Building2 strokeWidth={1.75} />} iconTone="accent" />
          <div className="mt-4 grid grid-cols-1 gap-3 sm:grid-cols-3">
            <UsageTile label={t("usageMonth")}>
              <span className="text-display tabular-nums text-[var(--text-primary)]">{t("usageReady")}</span>
            </UsageTile>
            <UsageTile label={`${t("usageWeek")} · ${t("usageSyncing")}`} badge={<StatusDot tone="info" pulse />}>
              <span className="text-display text-[var(--text-tertiary)]">{t("usageUnknown")}</span>
            </UsageTile>
            <UsageTile label="Hub quota">
              <span className="text-display tabular-nums text-[var(--text-primary)]">64%</span>
              <span className="mt-2 block h-1.5 overflow-hidden rounded-full bg-[var(--bg-surface-active)]">
                <span className="block h-full w-[64%] rounded-full bg-[var(--accent)]" />
              </span>
            </UsageTile>
          </div>
        </Card>
      </div>

      <Modal
        open={modalOpen}
        onOpenChange={setModalOpen}
        icon={<RefreshCw strokeWidth={1.75} />}
        title={t("modalTitle")}
        description={t("modalDesc")}
        closeLabel={t("modalCancel")}
        footer={
          <>
            <Button variant="secondary" size="sm" onClick={() => setModalOpen(false)}>
              {t("modalCancel")}
            </Button>
            <Button variant="primary" size="sm" onClick={() => setModalOpen(false)}>
              {t("modalConfirm")}
            </Button>
          </>
        }
      >
        <p className="text-body-sm text-[var(--text-secondary)]">{t("modalBody")}</p>
      </Modal>

      <Modal
        open={dangerOpen}
        onOpenChange={setDangerOpen}
        size="sm"
        icon={<AlertTriangle strokeWidth={1.75} />}
        title={t("dangerModalTitle")}
        description={t("dangerModalDesc")}
        closeLabel={t("modalCancel")}
        footer={
          <>
            <Button variant="secondary" size="sm" onClick={() => setDangerOpen(false)}>
              {t("modalCancel")}
            </Button>
            <Button
              variant="danger-solid"
              size="sm"
              loading={deleting}
              onClick={() => {
                setDeleting(true);
                window.setTimeout(() => {
                  setDeleting(false);
                  setDangerOpen(false);
                }, 1200);
              }}
            >
              {t("dangerModalConfirm")}
            </Button>
          </>
        }
      />
    </section>
  );
}

function SwitchRow({ label, description, control }: { label: string; description?: string; control: ReactNode }) {
  return (
    <div className="flex items-center justify-between gap-4 py-3">
      <div className="min-w-0">
        <div className="text-[13px] font-medium text-[var(--text-primary)]">{label}</div>
        {description && <div className="text-[12px] leading-[17px] text-[var(--text-secondary)]">{description}</div>}
      </div>
      {control}
    </div>
  );
}

function UsageTile({ label, badge, children }: { label: string; badge?: ReactNode; children: ReactNode }) {
  return (
    <div
      className="rounded-[14px] p-3.5"
      style={{ background: "var(--bg-surface-subtle)", boxShadow: "inset 0 0 0 1px var(--border-hairline)" }}
    >
      <div className="flex items-center gap-1.5 text-[12px] text-[var(--text-secondary)]">
        {badge}
        {label}
      </div>
      <div className="mt-1.5">{children}</div>
    </div>
  );
}

