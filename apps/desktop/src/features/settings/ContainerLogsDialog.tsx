import { useEffect, useMemo, useState } from "react";
import { Check, Copy, RefreshCw } from "lucide-react";
import { Badge, Button, Input, Modal, SegmentedControl, Spinner } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { formatDesktopError, hostBridge, type HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";

export interface ContainerLogsDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  serverUrl: string;
  service: string;
  isEnterprise: boolean;
  locale: Locale;
  bridge?: HostBridge;
}

export function ContainerLogsDialog({
  open,
  onOpenChange,
  serverUrl,
  service,
  isEnterprise,
  locale,
  bridge = hostBridge,
}: ContainerLogsDialogProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [tail, setTail] = useState<"100" | "200" | "500">("200");
  const [filter, setFilter] = useState("");
  const [loading, setLoading] = useState(false);
  const [lines, setLines] = useState<string[]>([]);
  const [truncated, setTruncated] = useState(false);
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const loadLogs = async () => {
    if (!bridge.localServerLogs) return;
    setLoading(true);
    setError(null);
    try {
      const res = await bridge.localServerLogs(serverUrl, service, Number(tail), isEnterprise);
      if (res.ok) {
        // Parse real Spec 003 CLI JSON `{ schemaVersion, service, lines, truncated }`
        if (res.json && Array.isArray(res.json.lines)) {
          setLines(res.json.lines.map((l) => String(l)));
          setTruncated(Boolean(res.json.truncated));
        } else {
          const raw = (res.stdout || res.stderr || "").trim();
          setLines(raw ? raw.split(/\r?\n/) : []);
          setTruncated(false);
        }
      } else {
        setError(res.stderr || res.stdout || t("error"));
      }
    } catch (err) {
      setError(formatDesktopError(err));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    if (open && service) {
      void loadLogs();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, service, tail]);

  const filteredLines = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return lines;
    return lines.filter((line) => line.toLowerCase().includes(q));
  }, [lines, filter]);

  const handleCopy = () => {
    const text = filteredLines.join("\n");
    void navigator.clipboard?.writeText(text).catch(() => {});
    setCopied(true);
    setTimeout(() => setCopied(false), 1800);
  };

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      title={`${t("localServicesLogsTitle")} · ${service}`}
      maxWidthClass="max-w-[780px]"
    >
      <div className="space-y-3" data-testid="container-logs-dialog">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-caption text-[var(--text-secondary)]">
              {t("localServicesLogsTailLabel")}
            </span>
            <SegmentedControl<"100" | "200" | "500">
              ariaLabel={t("localServicesLogsTailLabel")}
              size="xs"
              value={tail}
              onChange={setTail}
              options={[
                { value: "100", label: "100" },
                { value: "200", label: "200" },
                { value: "500", label: "500" },
              ]}
            />
            {truncated && (
              <Badge tone="neutral" size="sm">
                {t("localServicesLogsTruncatedHint")}
              </Badge>
            )}
          </div>
          <div className="flex items-center gap-1.5">
            <Button
              variant="secondary"
              size="xs"
              disabled={filteredLines.length === 0}
              leftIcon={copied ? <Check strokeWidth={1.75} /> : <Copy strokeWidth={1.75} />}
              onClick={handleCopy}
            >
              {copied ? t("localServicesLogsCopied") : t("localServicesLogsCopyBtn")}
            </Button>
            <Button
              variant="secondary"
              size="xs"
              loading={loading}
              leftIcon={<RefreshCw strokeWidth={1.75} />}
              onClick={() => void loadLogs()}
            >
              {t("localServicesRefreshBtn")}
            </Button>
          </div>
        </div>

        <Input
          placeholder={t("localServicesLogsFilterPlaceholder")}
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          clearable
          onClear={() => setFilter("")}
        />

        {loading && lines.length === 0 ? (
          <div className="py-10 flex items-center justify-center gap-2 text-body-sm text-[var(--text-secondary)]">
            <Spinner size={16} />
            <span>{t("loading")}</span>
          </div>
        ) : error ? (
          <div className="p-3 rounded-[var(--radius-sm)] bg-[var(--status-danger-bg)] text-[var(--status-danger-fg)] text-body-sm">
            {error}
          </div>
        ) : (
          <pre
            data-testid="container-logs-output"
            className="max-h-[420px] overflow-auto rounded-[var(--radius-md)] bg-[var(--bg-canvas)] border border-[var(--border-hairline)] p-3 text-code text-[var(--text-primary)] whitespace-pre-wrap"
          >
            {filteredLines.length > 0 ? filteredLines.join("\n") : t("localServicesLogsEmpty")}
          </pre>
        )}
      </div>
    </Modal>
  );
}
