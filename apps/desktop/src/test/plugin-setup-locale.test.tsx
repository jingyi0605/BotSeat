import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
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
});
