import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { SignInFlow } from "../app/SignInFlow";
import { TooltipProvider } from "../components/ui";
import { useAuth } from "../stores/auth";

vi.mock("../stores/auth", () => ({ useAuth: vi.fn() }));

function open(phase: "welcome" | "setup" | "credentials", url = "https://target.example", version = 1, locale: "en-US" | "zh-CN" = "en-US") {
  const signIn = vi.fn();
  vi.mocked(useAuth).mockReturnValue({
    phase, signIn, demoModeAvailable: true, isHostedWeb: false, busy: false,
    probedServerUrl: phase === "welcome" ? null : url,
    probedConfig: phase === "welcome" ? null : {
      space: { spaceKind: "personal" },
      ownerSetup: phase === "setup" ? "remote" : undefined,
      setupVersion: version,
    },
  } as unknown as ReturnType<typeof useAuth>);
  render(<TooltipProvider><SignInFlow locale={locale} appearance="light" desktopHost
    onChangeLocale={vi.fn()} onChangeAppearance={vi.fn()} /></TooltipProvider>);
  return signIn;
}

describe("destination-first personal setup", () => {
  it("offers migration only inside local deployment", async () => {
    open("welcome");
    expect(screen.getByText("Try demo")).toBeInTheDocument();
    expect(screen.queryByText("Migrate existing data")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /Deploy local service/ }));
    expect(screen.getByRole("radio", { name: "Start fresh" })).toHaveAttribute("aria-checked", "true");
    fireEvent.click(screen.getByText("Migrate existing data"));
    expect(await screen.findByText(/Destination server.*127.0.0.1:8787/)).toBeInTheDocument();
    expect(screen.queryByLabelText("One-time setup code")).toBeNull();
    fireEvent.click(screen.getByText("Start fresh"));
    expect(await screen.findByTestId("local-deploy-wizard")).toBeInTheDocument();
  });

  it("binds both setup paths to the probed target and clears authorization on switch", async () => {
    const signIn = open("setup");
    fireEvent.change(screen.getByLabelText("One-time setup code"), { target: { value: "one-time" } });
    fireEvent.submit(screen.getByRole("button", { name: "Create and continue" }).closest("form")!);
    expect(signIn).toHaveBeenCalledWith("", "", "one-time");
    fireEvent.click(screen.getByText("Migrate existing data"));
    expect(await screen.findByText(/Destination server.*target.example/)).toBeInTheDocument();
    expect(screen.getByLabelText("One-time setup code")).toHaveValue("");
    expect(screen.queryByText("Create and continue")).toBeNull();
  });

  it("keeps the connected destination visible in Chinese during migration", async () => {
    open("setup", "https://target.example", 1, "zh-CN");
    expect(screen.getByRole("radio", { name: "全新创建" })).toHaveAttribute("aria-checked", "true");
    fireEvent.click(screen.getByRole("radio", { name: "迁移已有数据" }));
    expect(await screen.findByText(/目标服务器.*target.example/)).toBeInTheDocument();
    expect(screen.getByLabelText("一次性初始化码")).toBeRequired();
  });

  it("allows LAN HTTP remote initialization on desktop", () => {
    open("setup", "http://10.255.0.45:18787", 1, "zh-CN");
    expect(screen.getByRole("radio", { name: "全新创建" })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("button", { name: "创建并继续" })).toBeInTheDocument();
  });

  it.each([
    ["credentials", "https://target.example", 1],
    ["setup", "https://older.example", 0],
  ] as const)("keeps setup tools out of %s on %s", (phase, url, version) => {
    open(phase, url, version);
    expect(screen.queryByText("Migrate existing data")).toBeNull();
    expect(screen.queryByLabelText("One-time setup code")).toBeNull();
  });
});
