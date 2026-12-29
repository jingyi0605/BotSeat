import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { isCardCaption } from "../features/chat/cardLabels";
import { ChatCardRenderer } from "../features/chat/ChatCards";
import { PresentationView } from "../features/rich/PresentationView";
import {
  BotSeatApiError,
  HttpWorkspaceApi,
  mapMetadataToInteractiveCard,
  mapMetadataToPresentation,
} from "../lib/api-client";

vi.mock("../features/rich/echartsRuntime", () => ({
  createSvgChart: vi.fn((container: HTMLElement) => {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    container.appendChild(svg);
    return {
      setOption: vi.fn(),
      resize: vi.fn(),
      dispose: vi.fn(),
    };
  }),
}));

describe("Spec 016 Task 5.2 — Presentation mapping and rendering", () => {
  it("maps metadata.type=presentation only for bot messages and renders all block kinds", async () => {
    const meta = {
      type: "presentation",
      presentation: {
        version: 1,
        title: "Weekly Digest",
        places: [
          {
            id: "p1",
            name: "Tokyo Tower",
            latitude: 35.65858,
            longitude: 139.74543,
            notes: "Sunset deck",
          },
        ],
        blocks: [
          { type: "markdown", content: "Summary intro" },
          {
            type: "chart",
            spec: {
              type: "hbar",
              unit: "GB",
              data: [{ label: "Mac Studio", value: 192, highlight: true }],
            },
          },
          {
            type: "data_table",
            spec: {
              columns: [{ key: "k", label: "Work" }],
              rows: [{ k: "Spec 016" }],
            },
          },
          {
            type: "stat_tiles",
            items: [{ label: "SLA", value: 99.9, unit: "%" }],
          },
          { type: "place_map", title: "Route", placeIds: ["p1"] },
          {
            type: "ranked_media_list",
            title: "Picks",
            items: [{ title: "Spot A", rating: 4.9 }],
          },
        ],
      },
    };

    // User messages MUST NOT map presentation
    expect(mapMetadataToPresentation(meta, "user")).toBeUndefined();

    const mapped = mapMetadataToPresentation(meta, "bot");
    expect(mapped).toBeDefined();

    render(<PresentationView presentation={mapped!} locale="zh-CN" />);
    expect(screen.getByTestId("rich-presentation-view")).toBeInTheDocument();
    expect(screen.getByText("Weekly Digest")).toBeInTheDocument();
    expect(screen.getByText("Summary intro")).toBeInTheDocument();
    expect(screen.getByTestId("rich-chart-block")).toBeInTheDocument();
    expect(screen.getByTestId("rich-datatable-block")).toBeInTheDocument();
    expect(screen.getByTestId("rich-stat-tiles")).toBeInTheDocument();
    expect(screen.getByTestId("presentation-place-list")).toBeInTheDocument();
    expect(screen.getByText("1. Tokyo Tower")).toBeInTheDocument();
    expect(screen.getByTestId("presentation-ranked-list")).toBeInTheDocument();
    expect(screen.getByText("1. Spot A")).toBeInTheDocument();
  });
});

describe("Spec 016 Tasks 6.1 & 6.2 — Real server metadata mapping & typed card submission", () => {
  it("maps exact server metadata shapes for question, user-form, secret, external-draft and ignores user/unknown", () => {
    // 1. question (multiSelect + respondedValue)
    const qMeta = {
      type: "question",
      widget: {
        kind: "question",
        prompt: "Choose targets",
        options: ["macOS", "Windows"],
        multiSelect: true,
        respondedValue: ["macOS", "Windows"],
        widgetDismissalReason: null,
      },
    };
    expect(mapMetadataToInteractiveCard(qMeta, "m1", "user", null)).toBeUndefined();
    const qCard = mapMetadataToInteractiveCard(qMeta, "m1", "bot", "bot-1");
    expect(qCard).toEqual({
      kind: "question",
      cardId: "m1",
      prompt: "Choose targets",
      options: ["macOS", "Windows"],
      multiSelect: true,
      status: "answered",
      answer: ["macOS", "Windows"],
      dismissalReason: null,
    });

    // 2. user-form with pending_host_fill receipt
    const formMeta = {
      type: "user-form",
      userForm: {
        title: "Login Form",
        instruction: "Fill account details",
        fields: [
          { id: "email", label: "Email", type: "email", required: true, secret: false },
          { id: "pwd", label: "Password", type: "password", required: true, secret: true },
        ],
        submitAfterFill: true,
      },
      userFormReceipt: {
        submitted: false,
        fields: [{ fieldId: "email", status: "pending", diagnostic: "pending_host_fill" }],
      },
    };
    const fCard = mapMetadataToInteractiveCard(formMeta, "m2", "bot", "bot-1");
    expect(fCard?.kind).toBe("user_form");
    if (fCard?.kind === "user_form") {
      expect(fCard.status).toBe("pending_host_fill");
      expect(fCard.fields[1]?.secret).toBe(true);
    }

    // 3. secret with redacted receipt
    const secMeta = {
      type: "secret",
      secretRequest: { name: "OPENAI_KEY", prompt: "Enter key" },
      secretReceipt: { name: "OPENAI_KEY", stored: true },
    };
    const sCard = mapMetadataToInteractiveCard(secMeta, "m3", "bot", "bot-1");
    expect(sCard?.kind).toBe("secret_input");
    if (sCard?.kind === "secret_input") {
      expect(sCard.status).toBe("submitted");
      expect(sCard.stored).toBe(true);
      expect(sCard.secretName).toBe("OPENAI_KEY");
    }

    // 4. external-draft with cardState=unknown
    const draftMeta = {
      type: "external-draft",
      cardState: "unknown",
      approvalId: "app-1",
      connectionId: "conn-1",
      draft: { from: "me@a.com", to: ["you@b.com"], subject: "Hello", body: "Draft body" },
    };
    const dCard = mapMetadataToInteractiveCard(draftMeta, "m4", "bot", "bot-1");
    expect(dCard?.kind).toBe("external_draft");
    if (dCard?.kind === "external_draft") {
      expect(dCard.cardState).toBe("unknown");
      expect(dCard.approvalId).toBe("app-1");
      expect(dCard.draft?.to).toEqual(["you@b.com"]);
    }

    // 5. bot-template, coordination-*, unknown types stay text (undefined card)
    expect(mapMetadataToInteractiveCard({ type: "bot-template" }, "m5", "bot", "b")).toBeUndefined();
    expect(
      mapMetadataToInteractiveCard({ type: "coordination-delegate" }, "m6", "bot", "b"),
    ).toBeUndefined();
    expect(mapMetadataToInteractiveCard({ type: "future-card" }, "m7", "bot", "b")).toBeUndefined();
  });

  it("sends exact typed HTTP requests matching server handlers for all 5 card endpoints", async () => {
    const calls: Array<{ url: string; method: string; body?: string }> = [];
    const mockFetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      calls.push({ url, method, body: typeof init?.body === "string" ? init.body : undefined });
      return new Response(
        JSON.stringify(url.includes("/history") ? { channelId: "ch1", messages: [] } : { ok: true, cardState: "sent" }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      );
    });

    const api = new HttpWorkspaceApi({
      baseUrl: "http://127.0.0.1:8787",
      getToken: () => "tok",
      fetchImpl: mockFetch as unknown as typeof fetch,
    });

    await api.answerQuestion("ch1", "m-q", ["Opt A", "Opt B"]);
    await api.dismissQuestion("ch1", "m-q");
    await api.submitUserForm("ch1", "m-f", { email: "a@b.com" });
    await api.actOnExternalDraft("ch1", "m-d", "save", {
      to: ["x@y.com"],
      subject: "Subj",
      body: "Body",
    });
    await api.submitChannelSecret("ch1", "m-s", {
      name: "TOKEN_1",
      value: "sec",
      botId: "bot-1",
      protected: true,
    });

    const posts = calls.filter((c) => c.method === "POST");
    expect(posts[0]).toEqual({
      url: "http://127.0.0.1:8787/api/v0/channel-messages/m-q/widget-response",
      method: "POST",
      body: JSON.stringify({ value: ["Opt A", "Opt B"] }),
    });
    expect(posts[1]).toEqual({
      url: "http://127.0.0.1:8787/api/v0/channel-messages/m-q/widget-dismiss",
      method: "POST",
      body: undefined,
    });
    expect(posts[2]).toEqual({
      url: "http://127.0.0.1:8787/api/v0/channel-messages/m-f/user-form",
      method: "POST",
      body: JSON.stringify({ values: { email: "a@b.com" } }),
    });
    expect(posts[3]).toEqual({
      url: "http://127.0.0.1:8787/api/v0/channel-messages/m-d/external-draft",
      method: "POST",
      body: JSON.stringify({
        action: "save",
        draft: { to: ["x@y.com"], subject: "Subj", body: "Body" },
      }),
    });
    expect(posts[4]).toEqual({
      url: "http://127.0.0.1:8787/api/v0/channel-messages/m-s/secret",
      method: "POST",
      body: JSON.stringify({
        name: "TOKEN_1",
        value: "sec",
        botId: "bot-1",
        protected: true,
      }),
    });
  });

  it("renders user_form pending_host_fill honestly, syncs on 409 conflict, and enforces refresh-only on unknown draft", async () => {
    // 1. user_form pending_host_fill
    const { rerender } = render(
      <ChatCardRenderer
        locale="zh-CN"
        card={{
          kind: "user_form",
          cardId: "f1",
          title: "填写表单",
          fields: [{ id: "u", key: "u", label: "账号", type: "text", required: true, value: "" }],
          status: "pending_host_fill",
        }}
      />,
    );
    expect(screen.getByTestId("user-form-pending-host-fill")).toHaveTextContent(
      "已收到你的信息，正在等待设备填入表单。",
    );

    // 2. user_form 409 conflict refreshes state instead of blind retry
    const onRefresh = vi.fn().mockResolvedValue(undefined);
    const onSubmit409 = vi
      .fn()
      .mockRejectedValue(new BotSeatApiError({ status: 409, code: "conflict", message: "Already submitted" }));
    rerender(
      <ChatCardRenderer
        locale="zh-CN"
        card={{
          kind: "user_form",
          cardId: "f2",
          title: "填写表单",
          fields: [{ id: "u", key: "u", label: "账号", type: "text", required: true, value: "alice" }],
          status: "pending",
        }}
        onSubmitUserForm={onSubmit409}
        onRefreshCard={onRefresh}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "提交表单" }));
    await waitFor(() => {
      expect(onRefresh).toHaveBeenCalledTimes(1);
    });

    // 3. external_draft in unknown state shows ONLY refresh button, zero approve/resend
    const onDraftAct = vi.fn().mockResolvedValue(undefined);
    rerender(
      <ChatCardRenderer
        locale="zh-CN"
        card={{
          kind: "external_draft",
          cardId: "d1",
          cardState: "unknown",
          channelLabel: "Mail",
          toolName: "external-draft",
          recipients: "a@b.com",
          preview: "Hi",
          pausedSteps: 0,
          status: "unknown",
        }}
        onActOnExternalDraft={onDraftAct}
      />,
    );
    expect(screen.getByTestId("draft-refresh-only-bar")).toBeInTheDocument();
    expect(screen.queryByTestId("draft-approve-send-btn")).toBeNull();
    expect(screen.queryByText(/永久/)).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "刷新状态" }));
    expect(onDraftAct).toHaveBeenCalledWith("refresh");
  });

  it("maps and renders imessage-send approval cards for 1:1, group, and unknown states", async () => {
    const imCard = mapMetadataToInteractiveCard({
      type: "imessage-send",
      cardState: "pending",
      approvalId: "appr-im-1",
      imessage: {
        text: "Running 10 minutes late!",
        to: "+14155550134",
        recipientName: "Maya Chen",
        recipientLabel: "Maya Chen",
        machineId: "mac-1",
        machineLabel: "Studio Mac",
        allowable: true,
        attachments: [{ assetId: "abc", fileName: "map.png", byteSize: 1024 }],
      },
    }, "m-im", "bot", "bot-1");
    expect(imCard?.kind).toBe("imessage_send");
    const onIMessageAct = vi.fn().mockResolvedValue(undefined);
    const { rerender } = render(
      <ChatCardRenderer
        locale="en-US"
        card={imCard!}
        onActOnIMessageSend={onIMessageAct}
      />,
    );
    expect(screen.getByTestId("card-imessage-send")).toHaveAttribute("data-card-state", "pending");
    expect(screen.getByTestId("imessage-allow-btn")).toHaveTextContent("Always allow Maya Chen");
    fireEvent.click(screen.getByTestId("imessage-allow-btn"));
    await waitFor(() => {
      expect(onIMessageAct).toHaveBeenCalledWith("allow");
    });

    // Group chat imessage-send hides "Always allow"
    const groupImCard = mapMetadataToInteractiveCard({
      type: "imessage-send",
      cardState: "pending",
      imessage: {
        text: "See you all at 7!",
        chatId: "any;+;chat123",
        recipientLabel: "Group chat",
        machineLabel: "Studio Mac",
        allowable: false,
      },
    }, "m-im-group", "bot", "bot-1");
    rerender(
      <ChatCardRenderer
        locale="en-US"
        card={groupImCard!}
        onActOnIMessageSend={onIMessageAct}
      />,
    );
    expect(screen.queryByTestId("imessage-allow-btn")).toBeNull();
    fireEvent.click(screen.getByTestId("imessage-cancel-btn"));
    await waitFor(() => {
      expect(onIMessageAct).toHaveBeenCalledWith("cancel");
    });

    // Unknown state shows refresh-only bar, zero Send button
    const unknownImCard = mapMetadataToInteractiveCard({
      type: "imessage-send",
      cardState: "unknown",
      imessage: {
        text: "Check in",
        to: "+14155550134",
        recipientLabel: "Maya Chen",
        machineLabel: "Studio Mac",
        allowable: true,
      },
    }, "m-im-unk", "bot", "bot-1");
    rerender(
      <ChatCardRenderer
        locale="en-US"
        card={unknownImCard!}
        onActOnIMessageSend={onIMessageAct}
      />,
    );
    expect(screen.getByTestId("imessage-refresh-only-bar")).toBeInTheDocument();
    expect(screen.queryByTestId("imessage-send-btn")).toBeNull();
  });
});

describe("Chat card translations", () => {
  const mapCard = (meta: Record<string, unknown>) =>
    mapMetadataToInteractiveCard(meta, "message", "bot", "bot-1")!;

  it("localizes the server storage summary and preserves custom captions and paths", () => {
    const summary = "Storage approval required on 'Team': storage_delete (/files/Q4 (final).pdf)";
    const card = mapCard({ cardType: "plugin-tool-write", toolName: "storage_delete", summary });
    expect(isCardCaption(card, summary)).toBe(true);
    expect(isCardCaption(card, "Check this path before approving.")).toBe(false);
    const { rerender } = render(<ChatCardRenderer card={card} locale="zh-CN" />);
    expect(screen.getByText("Team · 删除文件或文件夹 · /files/Q4 (final).pdf")).toBeInTheDocument();
    rerender(<ChatCardRenderer card={card} locale="en-US" />);
    expect(screen.getByText("Team · Delete a file or folder · /files/Q4 (final).pdf")).toBeInTheDocument();
  });

  it("translates a submission error in place without exposing sensitive details", async () => {
    const card = mapCard({ type: "secret", secretRequest: { name: "API_KEY" } });
    const submit = vi.fn().mockRejectedValue(new Error("test-value"));
    const { rerender } = render(<ChatCardRenderer card={card} locale="zh-CN" onSubmitSecret={submit} />);
    fireEvent.change(screen.getByPlaceholderText("请输入 API 密钥"), { target: { value: "test-value" } });
    fireEvent.click(screen.getByRole("button", { name: "安全提交" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("未能提交");
    rerender(<ChatCardRenderer card={card} locale="en-US" onSubmitSecret={submit} />);
    expect(screen.getByRole("alert")).toHaveTextContent("Couldn’t submit");
    expect(screen.getByRole("alert")).not.toHaveTextContent("test-value");
  });

  it.each(["unraid_root_password", "UNRAID_ROOT_PASSWORD"])(
    "localizes %s without changing the submitted name or showing the value",
    async (name) => {
      const secretRequest = { name, prompt: "Prompt from the bot" };
      const pending = mapCard({ type: "secret", secretRequest });
      const submit = vi.fn().mockResolvedValue(undefined);
      const { rerender } = render(
        <ChatCardRenderer card={pending} locale="zh-CN" onSubmitSecret={submit} />,
      );
      expect(screen.getByText("Unraid root 密码")).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "显示输入内容" })).toBeInTheDocument();
      const input = screen.getByPlaceholderText("请输入密码");
      fireEvent.change(input, { target: { value: "test-value" } });
      rerender(<ChatCardRenderer card={pending} locale="en-US" onSubmitSecret={submit} />);
      expect(screen.getByText("Unraid root password")).toBeInTheDocument();
      expect(screen.getByPlaceholderText("Enter your password")).toHaveValue("test-value");
      fireEvent.click(screen.getByRole("button", { name: "Submit securely" }));
      expect(submit).toHaveBeenCalledWith({ name, value: "test-value", protected: true, botId: "bot-1" });
      await waitFor(() => expect(input).toHaveValue(""));

      const saved = mapCard({
        type: "secret", secretRequest,
        secretReceipt: { name: name.toUpperCase(), stored: true, value: "test-value" },
      });
      expect(JSON.stringify(saved)).not.toContain("test-value");
      rerender(<ChatCardRenderer card={saved} locale="en-US" />);
      expect(screen.getByText(/Saved securely/)).toBeInTheDocument();
      rerender(<ChatCardRenderer card={saved} locale="zh-CN" />);
      expect(screen.getByText(/已安全保存/)).toBeInTheDocument();
      expect(screen.getByText("Prompt from the bot")).toBeInTheDocument();
      expect(screen.getByTestId("card-secret-input")).not.toHaveTextContent(/unraid_root_password|stored|test-value/i);

      const submitted = mapCard({ type: "secret", secretRequest, secretReceipt: { stored: false } });
      rerender(<ChatCardRenderer card={submitted} locale="zh-CN" />);
      expect(screen.getByTestId("card-secret-input")).not.toHaveTextContent(/保存|submitted/);
      rerender(<ChatCardRenderer card={submitted} locale="en-US" />);
      expect(screen.getByTestId("card-secret-input")).not.toHaveTextContent(/saved|stored/i);
      expect(screen.getByText(/Submitted securely\./)).toBeInTheDocument();
    },
  );

  it.each([
    [{ type: "user-form", userForm: { fields: [{ id: "email" }, {}, { id: "ssh_private_key", secret: true }] } },
      ["请填写表单", "邮箱地址", "第 2 项", "SSH 私钥"], ["Fill in the form", "Email address", "Field 2", "SSH private key"]],
    [{ type: "question", widget: { options: ["A", "B"], multiSelect: true } },
      ["可选择多项", "A", "B"], ["Select all that apply", "A", "B"]],
    [{ type: "imessage-send", imessage: { recipientLabel: "Group chat", attachments: [{}], text: "Hello!" } },
      ["群聊", "附件", "Hello!"], ["Group chat", "Attachment", "Hello!"]],
    [{ type: "external-draft", draft: { body: "Body as written" } },
      ["外部消息", "Body as written"], ["External message", "Body as written"]],
    [{ type: "plugin-tool-write", toolName: "storage_delete" },
      ["删除文件或文件夹"], ["Delete a file or folder"]],
  ] as const)("switches the labels for %o in place", (meta, zh, en) => {
    const card = mapCard(meta);
    const { rerender, container } = render(<ChatCardRenderer card={card} locale="zh-CN" />);
    for (const text of zh) expect(container).toHaveTextContent(text);
    rerender(<ChatCardRenderer card={card} locale="en-US" />);
    for (const text of en) expect(container).toHaveTextContent(text);
  });

  it("maps credential_read_approval (both type and legacy cardKind) and forwards allowInRoutines opt-in", async () => {
    const legacyMapped = mapCard({
      cardKind: "credential_read_approval",
      cardState: "pending",
      approvalId: "appr-cred-1",
      provider: "bitwarden",
      accountLabel: "Bitwarden / Vaultwarden",
      vaultAccount: "ops@example.com",
      itemId: "fb5cb1d5-1234-5678-9abc-def012345678",
      itemTitle: "10.255.0.75（Unraid 登录）",
      vaultItemTitle: "10.255.0.75",
      itemUris: ["http://10.255.0.75/login", "https://ua.jacksonz.cn:4443/login"],
      targetHostname: "10.255.0.75",
      fields: ["username", "password"],
    });
    expect(legacyMapped.kind).toBe("credential_read_approval");
    expect(
      isCardCaption(
        legacyMapped,
        "Approval requested to read [username, password] for '10.255.0.75（Unraid 登录）' (Bitwarden / Vaultwarden) to sign in on 10.255.0.75",
      ),
    ).toBe(true);
    expect(isCardCaption(legacyMapped, "Custom note from bot")).toBe(false);

    const card = mapCard({
      type: "credential-read-approval",
      cardKind: "credential_read_approval",
      cardState: "pending",
      approvalId: "appr-cred-2",
      provider: "bitwarden",
      accountLabel: "Bitwarden / Vaultwarden",
      vaultAccount: "ops@example.com",
      itemId: "fb5cb1d5-1234-5678-9abc-def012345678",
      itemTitle: "Unraid Web",
      vaultItemTitle: "10.255.0.75",
      itemUris: ["http://10.255.0.75/login"],
      targetHostname: "10.255.0.75",
      fields: ["password", "totp"],
    });

    const onAct = vi.fn().mockResolvedValue(undefined);
    const { rerender } = render(
      <ChatCardRenderer card={card} locale="zh-CN" onActOnCredentialApproval={onAct} />,
    );
    const cardEl = screen.getByTestId("card-credential-read-approval");
    expect(cardEl).toHaveTextContent("Unraid Web");
    expect(cardEl).toHaveTextContent("10.255.0.75");
    expect(cardEl).toHaveTextContent("http://10.255.0.75/login");
    expect(cardEl).toHaveTextContent("#fb5cb1d5…");
    expect(cardEl).toHaveTextContent("Bitwarden / Vaultwarden · ops@example.com");
    expect(cardEl).not.toHaveTextContent("Bitwarden · Bitwarden / Vaultwarden");

    // Default mode is "once"
    const onceRadio = screen.getByTestId("cred-approval-mode-once") as HTMLInputElement;
    const tempRadio = screen.getByTestId("cred-approval-mode-temporary") as HTMLInputElement;
    const permRadio = screen.getByTestId("cred-approval-mode-permanent") as HTMLInputElement;
    expect(onceRadio.checked).toBe(true);
    expect(tempRadio.checked).toBe(false);
    expect(permRadio.checked).toBe(false);
    expect(screen.queryByTestId("cred-approval-duration-select")).toBeNull();

    // Selecting "temporary" reveals the duration dropdown (default 1h = 3600s) and submits grantDurationSeconds
    fireEvent.click(tempRadio);
    expect(tempRadio.checked).toBe(true);
    const durTrigger = screen.getByTestId("cred-approval-duration-select");
    expect(durTrigger).toHaveTextContent("1 小时");
    fireEvent.click(durTrigger);
    fireEvent.click(screen.getByRole("option", { name: "8 小时" }));

    fireEvent.click(screen.getByRole("button", { name: "批准" }));
    await waitFor(() => {
      expect(onAct).toHaveBeenCalledWith("approve", "appr-cred-2", {
        grantMode: "temporary",
        allowInRoutines: false,
        grantDurationSeconds: 28800,
      });
    });

    // Selecting "permanent" submits grantMode="permanent" + allowInRoutines=true
    onAct.mockClear();
    fireEvent.click(permRadio);
    fireEvent.click(screen.getByRole("button", { name: "批准" }));
    await waitFor(() => {
      expect(onAct).toHaveBeenCalledWith("approve", "appr-cred-2", {
        grantMode: "permanent",
        allowInRoutines: true,
        grantDurationSeconds: undefined,
      });
    });

    const tempApprovedCard = mapCard({
      type: "credential-read-approval",
      cardState: "approved",
      approvalId: "appr-cred-2",
      provider: "1password",
      itemTitle: "Unraid Web",
      targetHostname: "10.255.0.75",
      fields: ["password", "totp"],
      grantMode: "temporary",
      allowInRoutines: false,
      grantExpiresAt: "2026-12-29T12:30:00Z",
      routineGrantId: "grant-temp",
    });
    rerender(
      <ChatCardRenderer card={tempApprovedCard} locale="zh-CN" onActOnCredentialApproval={onAct} />,
    );
    expect(screen.getByTestId("cred-approval-temp-badge")).toHaveTextContent("短期免审批");

    const approvedCard = mapCard({
      type: "credential-read-approval",
      cardState: "approved",
      approvalId: "appr-cred-2",
      provider: "1password",
      itemTitle: "Unraid Web",
      targetHostname: "10.255.0.75",
      fields: ["password", "totp"],
      grantMode: "permanent",
      allowInRoutines: true,
      routineGrantId: "grant-1",
    });
    rerender(<ChatCardRenderer card={approvedCard} locale="zh-CN" onActOnCredentialApproval={onAct} />);
    expect(screen.getByTestId("cred-approval-remembered-badge")).toHaveTextContent(
      "长期免审批 · 含定时任务",
    );
  });
});
