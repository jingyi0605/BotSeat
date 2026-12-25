import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { SetupForm } from "../features/plugins/SetupForm";
import {
  localizeAccountLabel,
  localizeSetupInstructions,
} from "../features/plugins/setupLocale";
import type { PluginSetupField } from "../lib/types";

const emailField: PluginSetupField = {
  name: "EMAIL_ADDRESS",
  label: "Email Address",
  required: true,
  secret: false,
  format: "email",
  description: null,
  placeholder: "name@example.com",
  i18n: { "zh-CN": { label: "邮箱地址", description: "要接入的完整邮箱地址。" } },
};

function renderForm(locale: "zh-CN" | "en-US") {
  return render(
    <SetupForm
      connectionId="c1"
      fields={[emailField]}
      values={{}}
      secretsConfigured={{}}
      locale={locale}
      onSave={async () => {}}
    />,
  );
}

describe("plugin setup form localization", () => {
  it("shows plugin-directory Chinese label, description and neutral placeholder", () => {
    renderForm("zh-CN");
    expect(screen.getByText("邮箱地址")).toBeTruthy();
    expect(screen.getByText("要接入的完整邮箱地址。")).toBeTruthy();
    expect(screen.getByPlaceholderText("name@example.com")).toBeTruthy();
    expect(screen.queryByText("Email Address")).toBeNull();
  });

  it("falls back to the base English text for en-US", () => {
    renderForm("en-US");
    expect(screen.getByText("Email Address")).toBeTruthy();
    expect(screen.queryByText("邮箱地址")).toBeNull();
  });

  it("localizes instructions and untouched default account labels", () => {
    expect(localizeSetupInstructions("Base", { "zh-CN": "中文说明" }, "zh-CN")).toBe("中文说明");
    expect(localizeSetupInstructions("Base", { "zh-CN": "中文说明" }, "en-US")).toBe("Base");
    const plugin = { name: "邮箱（IMAP/SMTP）", nameEn: "Email (IMAP/SMTP)" };
    expect(localizeAccountLabel("Email (IMAP/SMTP)", plugin, "zh-CN")).toBe("邮箱（IMAP/SMTP）");
    expect(localizeAccountLabel("Email (IMAP/SMTP)", plugin, "en-US")).toBe("Email (IMAP/SMTP)");
    expect(localizeAccountLabel("工作邮箱", plugin, "zh-CN")).toBe("工作邮箱");
  });

  it("renders boolean setup fields as a toggle switch instead of a text input", async () => {
    const onSave = vi.fn(async () => {});
    const readOnlyField: PluginSetupField = {
      name: "WHATSAPP_READ_ONLY",
      label: "Read-only mode",
      required: false,
      secret: false,
      default: "false",
      format: "boolean",
      description: "Enable read-only mode.",
      i18n: { "zh-CN": { label: "只读模式", description: "启用后仅允许搜索与读取。" } },
    };
    render(
      <SetupForm
        connectionId="wa-1"
        fields={[readOnlyField]}
        values={{}}
        secretsConfigured={{}}
        locale="zh-CN"
        onSave={onSave}
      />,
    );

    const toggle = screen.getByRole("switch", { name: "只读模式" });
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    expect(screen.queryByDisplayValue("false")).toBeNull();

    fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-checked")).toBe("true");

    fireEvent.submit(toggle.closest("form")!);
    await waitFor(() => {
      expect(onSave).toHaveBeenCalledWith({
        values: { WHATSAPP_READ_ONLY: "true" },
        secrets: {},
      });
    });
  });
});
