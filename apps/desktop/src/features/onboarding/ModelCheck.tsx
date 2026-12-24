import { useEffect, useRef, useState } from "react";
import { ArrowLeft, ArrowRight, CircleAlert, CircleCheck, Search } from "lucide-react";
import { Button, Input, Modal, Select } from "../../components/ui";
import type { AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { setupError, type AiSummary, type ModelSource, type Translate } from "./providers";

interface Props {
  api: WorkspaceApi;
  source: ModelSource;
  t: Translate;
  onBack: () => void;
  onReconnect: () => void;
  onFinish: (summary: AiSummary | null) => void;
  onStatus: (key: AppMessageKey) => void;
}

function ModelPicker({
  source,
  t,
  selected,
  pick,
  close,
}: {
  source: ModelSource;
  t: Translate;
  selected: string;
  pick: (id: string) => void;
  close: () => void;
}) {
  const [search, setSearch] = useState("");
  const [index, setIndex] = useState(0);
  const words = search.toLowerCase().trim().split(/\s+/);
  const matches = source.models.filter((m) => {
    const text = [m.id, m.name, source.displayName].join(" ").toLowerCase();
    return words.every((word) => text.includes(word));
  });
  const rows = matches.slice(0, 60);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    document.getElementById(`ai-model-${index}`)?.scrollIntoView?.({ block: "nearest" });
  }, [index]);
  return (
    <Modal open onOpenChange={close} title={t("aiSelect")} initialFocusRef={input} closeLabel={t("cancel")}>
      <Input
        ref={input}
        leftIcon={<Search />}
        aria-label={t("aiSearch")}
        placeholder={t("aiSearch")}
        value={search}
        role="combobox"
        aria-expanded
        aria-controls="ai-models"
        aria-activedescendant={rows.length ? `ai-model-${index}` : undefined}
        onChange={(e) => {
          setSearch(e.target.value);
          setIndex(0);
        }}
        onKeyDown={(e) => {
          if (!rows.length || e.nativeEvent.isComposing) return;
          if (e.key === "Enter") pick(rows[index].id);
          if (e.key === "ArrowDown" || e.key === "ArrowUp") {
            e.preventDefault();
            setIndex((index + (e.key === "ArrowDown" ? 1 : -1) + rows.length) % rows.length);
          }
        }}
      />
      <div id="ai-models" role="listbox" aria-label={t("onbModelLabel")} className="bs-ai-results">
        {rows.map((m, i) => (
          <button
            type="button"
            tabIndex={-1}
            role="option"
            id={`ai-model-${i}`}
            key={m.id}
            aria-selected={selected === m.id}
            data-active={i === index}
            onClick={() => pick(m.id)}
          >
            <span>
              {m.name || m.id}
              {m.name !== m.id && <small>{m.id}</small>}
            </span>
            {source.recommended?.includes(m.id) && <small>{t("aiRecommended")}</small>}
          </button>
        ))}
      </div>
      {!rows.length && <p className="bs-ai-note">{t("aiNoMatches")}</p>}
      {matches.length > 60 && <p className="bs-ai-note">{t("aiNarrow")}</p>}
    </Modal>
  );
}

export function ModelCheck({ api, source, t, onBack, onReconnect, onFinish, onStatus }: Props) {
  const { models, saved, pinned, recommended = [] } = source;
  const has = (id: string) => models.some((m) => m.id === id);
  const initial = pinned || saved?.modelId || recommended.find(has) || models[0]?.id || recommended[0] || "";
  const [model, setModel] = useState(initial);
  const [picker, setPicker] = useState(false);
  const [state, setState] = useState<"idle" | "running" | "passed" | "failed">("idle");
  const [rejected, setRejected] = useState(false);
  const [message, setMessage] = useState("");
  const active = useRef<AbortController | null>(null);
  const persisted = useRef(saved?.modelId);
  const missing = pinned && !has(pinned);
  const busy = state === "running";
  const passed = state === "passed";
  const reconnect = missing || (state === "failed" && rejected);

  async function test(id: string) {
    if (!id || active.current) return;
    const controller = new AbortController();
    active.current = controller;
    setRejected(false);
    setState("running");
    onStatus("onbTesting");
    setMessage("");
    const selection = { providerId: source.id, modelId: id };
    const levels = models.find((m) => m.id === id)?.reasoningLevels ?? [];
    const reasoning = levels.includes("medium") ? "medium" : (levels[0] ?? "off");
    const timer = window.setTimeout(() => controller.abort(), 90_000);
    try {
      if (id !== persisted.current) {
        const preferences =
          id === saved?.modelId
            ? saved
            : {
                ...selection,
                reasoning,
                compactionThresholdPercent: saved?.compactionThresholdPercent,
              };
        await api.selectInferenceModel(preferences, controller.signal);
        controller.signal.throwIfAborted();
        persisted.current = id;
      }
      controller.signal.throwIfAborted();
      const result = await api.testInference(selection, controller.signal);
      controller.signal.throwIfAborted();
      if (!result.ok) {
        if (result.rejected || /\b(401|403)\b|invalid (api )?key/i.test(result.error ?? "")) {
          setRejected(true);
          throw new Error(t("aiRejected"));
        }
        throw new Error(result.error || t("onbTestFailed"));
      }
      setState("passed");
      onStatus("aiVerified");
      setMessage(
        result.latencyMs == null
          ? t("aiVerified")
          : t("onbTestPassed").replace("{ms}", String(result.latencyMs)),
      );
    } catch (err) {
      if (active.current !== controller) return;
      setState("failed");
      onStatus("onbTestFailed");
      setMessage(controller.signal.aborted ? t("aiTimeout") : setupError(err, t));
    } finally {
      window.clearTimeout(timer);
      active.current = null;
    }
  }

  useEffect(() => {
    const timer = window.setTimeout(() => {
      if (source.autoTest && !missing) void test(initial);
    }, 0);
    return () => {
      window.clearTimeout(timer);
      active.current?.abort();
      active.current = null;
    };
  }, [source]);

  function select(id: string) {
    setPicker(false);
    if (id === model) return;
    setModel(id);
    if (state !== "idle") void test(id);
  }

  const finish = () =>
    onFinish({ providerName: source.displayName, modelId: model.trim(), verified: passed });
  const label = t("onbModelsFound").replace("{count}", String(models.length));
  return (
    <>
      <header className="mb-6">
        <h1 className="bs-entry-title">{t(saved && !pinned ? "aiSaved" : "aiSelect")}</h1>
        <p className="bs-entry-subtitle">
          {source.displayName}
          {models.length > 0 && !pinned && ` · ${label}`}
        </p>
      </header>
      {pinned ? (
        <strong className="bs-ai-note">{pinned}</strong>
      ) : !models.length ? (
        <Input
          label={t("onbModelLabel")}
          placeholder={t("onbModelPlaceholder")}
          hint={t("aiManual")}
          value={model}
          disabled={busy}
          onChange={(e) => {
            setModel(e.target.value);
            setState("idle");
            setMessage("");
            onStatus("aiSelect");
          }}
        />
      ) : models.length > 10 ? (
        <>
          <span className="bs-onb-label">{t("onbModelLabel")}</span>
          <button
            type="button"
            className="bs-onb-select text-left truncate"
            disabled={busy}
            onClick={() => setPicker(true)}
          >
            {model}
          </button>
          {picker && (
            <ModelPicker
              source={source}
              t={t}
              selected={model}
              pick={select}
              close={() => setPicker(false)}
            />
          )}
        </>
      ) : (
        <div>
          <span className="bs-onb-label">{t("onbModelLabel")}</span>
          <Select
            aria-label={t("onbModelLabel")}
            className="bs-onb-select"
            value={model}
            disabled={busy}
            searchable
            searchPlaceholder={t("aiSearch")}
            emptyText={t("aiNoMatches")}
            options={[
              ...(!has(model) && model ? [{ value: model, label: model }] : []),
              ...models.map((m) => ({
                value: m.id,
                label: `${m.name || m.id}${recommended.includes(m.id) ? ` · ${t("aiRecommended")}` : ""}`,
                description: m.name && m.name !== m.id ? m.id : undefined,
                keywords: m.id,
              })),
            ]}
            onValueChange={select}
          />
        </div>
      )}
      {(missing || message || busy) && (
        <div
          className="bs-onb-status mt-4"
          role={busy || passed ? "status" : "alert"}
          data-tone={busy ? "neutral" : passed ? "success" : "danger"}
        >
          {passed ? <CircleCheck /> : !busy && <CircleAlert />}
          {missing ? t("aiMissing") : busy ? t("onbTesting") : message}
        </div>
      )}
      <div className="bs-onb-footer flex-wrap">
        <Button variant="ghost" leftIcon={<ArrowLeft />} onClick={onBack}>
          {t("onbChangeProvider")}
        </Button>
        {state === "failed" && !rejected && persisted.current === model.trim() && (
          <Button variant="ghost" onClick={finish}>
            {t("onbContinueAnyway")}
          </Button>
        )}
        {reconnect && (
          <Button variant="primary" onClick={onReconnect}>
            {t("aiReconnect")}
          </Button>
        )}
        {!reconnect && (
          <Button
            variant="primary"
            loading={busy}
            disabled={!model.trim()}
            rightIcon={passed && <ArrowRight />}
            onClick={() => (passed ? finish() : void test(model.trim()))}
          >
            {t(passed ? "onbContinue" : state === "failed" ? "retry" : "aiTest")}
          </Button>
        )}
      </div>
    </>
  );
}
