import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SignInFlow } from "../app/SignInFlow";
import { TooltipProvider } from "../components/ui";
import { useAuth } from "../stores/auth";

vi.mock("../stores/auth", () => ({ useAuth: vi.fn() }));

function mockAuth() {
  vi.mocked(useAuth).mockReturnValue({
    phase: "welcome",
    probedConfig: null,
    probedServerUrl: null,
    connectToEnterprise: false,
    errorCode: null,
    errorMessage: null,
    busy: false,
    isHostedWeb: false,
    demoModeAvailable: false,
    probeServer: vi.fn().mockResolvedValue(undefined),
    signIn: vi.fn().mockResolvedValue(undefined),
    enterDemoMode: vi.fn(),
    resetToWelcome: vi.fn(),
  } as unknown as ReturnType<typeof useAuth>);
}

function mockPlatform(platform: string) {
  vi.spyOn(navigator, "platform", "get").mockReturnValue(platform);
}

function renderSignIn(locale: "en-US" | "zh-CN" = "en-US") {
  return render(
    <TooltipProvider>
      <SignInFlow
        locale={locale}
        appearance="light"
        desktopHost
        onChangeLocale={() => {}}
        onChangeAppearance={() => {}}
      />
    </TooltipProvider>,
  );
}

const SLOGAN = "A professional-grade AI bot matrix, all on your device";
const comparison = () => screen.queryByTestId("install-mode-comparison");
const card = (kind: "lightweight" | "professional") =>
  comparison()!.querySelector<HTMLElement>(`.bs-imc-card[data-kind="${kind}"]`)!;
const proDiagram = () => within(card("professional")).getByRole("img");
const proGuide = () =>
  card("professional").querySelector(".bs-imc-guide")!.textContent;

async function openDeploy() {
  fireEvent.click(screen.getByRole("button", { name: /Deploy local service/ }));
  // Lazy wizard has rendered its scenario switch.
  return screen.findByRole("radiogroup", { name: "Work scenario" });
}

async function chooseProfessional(scenarios: HTMLElement) {
  fireEvent.click(within(scenarios).getByRole("radio", { name: "Professional work" }));
  await waitFor(() =>
    expect(comparison()).toHaveAttribute("data-scenario", "professional"),
  );
  return screen.getByRole("radiogroup", { name: "Dedicated bot computer" });
}

describe("SignInFlow work scenario comparison", () => {
  beforeEach(() => {
    mockAuth();
    mockPlatform("Linux x86_64");
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("replaces the brand matrix only on the deploy view and shows both scenarios", async () => {
    renderSignIn();
    expect(comparison()).toBeNull();
    expect(screen.getByText(SLOGAN)).toBeInTheDocument();

    await openDeploy();
    const section = comparison()!;
    expect(section).toHaveAttribute("data-scenario", "lightweight");
    expect(section).toHaveAttribute("data-work-mode", "lightweight");
    expect(within(section).getByText("Two ways to work — which fits?")).toBeInTheDocument();
    expect(
      within(section).getByRole("article", { name: "Lightweight work" }),
    ).toHaveAttribute("aria-current", "true");
    const pro = within(section).getByRole("article", { name: "Professional work" });
    expect(pro).not.toHaveAttribute("aria-current");
    expect(
      within(section).getByRole("img", { name: /^Lightweight work:/ }),
    ).toBeInTheDocument();
    // The professional card previews Docker, the wizard's first professional choice.
    expect(pro).toHaveAttribute("data-variant", "docker");
    expect(proDiagram()).toHaveAccessibleName(/^Professional work with Docker:/);
    expect(screen.getByText("BotSeat")).toBeInTheDocument();
    expect(screen.queryByText(SLOGAN)).not.toBeInTheDocument();
    expect(document.querySelector(".bs-entry-hero-visual")).toBeNull();
    expect(document.querySelector(".bs-entry-chips")).toBeNull();
  });

  it("explains both scenarios in Chinese before the wizard reports a selection", async () => {
    renderSignIn("zh-CN");
    fireEvent.click(screen.getByRole("button", { name: /部署本地服务/ }));
    const section = within(screen.getByTestId("install-mode-comparison"));
    expect(section.getByText("两种工作场景，怎么选？")).toBeInTheDocument();
    expect(section.getByRole("article", { name: "轻量工作" })).toHaveAttribute(
      "aria-current",
      "true",
    );
    expect(section.getByRole("article", { name: "专业工作" })).toBeInTheDocument();
    expect(section.getByText(/日常对话、文档和文件处理/)).toBeInTheDocument();
    expect(section.getByText(/本地 Docker 容器中拥有独立的桌面和浏览器/)).toBeInTheDocument();
    await screen.findByRole("radiogroup", { name: "使用场景" });
  });

  it("follows Docker and cloud selections and provider changes without resetting input", async () => {
    renderSignIn();
    const scenarios = await openDeploy();
    const password = screen.getByLabelText(/Initial Owner Password/i) as HTMLInputElement;
    fireEvent.change(password, { target: { value: "SuperStrongPass99!" } });

    const computers = await chooseProfessional(scenarios);
    expect(comparison()).toHaveAttribute("data-work-mode", "docker");
    expect(card("professional")).toHaveAttribute("aria-current", "true");
    expect(card("lightweight")).not.toHaveAttribute("aria-current");
    expect(card("professional").querySelector(".bs-imc-engine")).not.toBeNull();
    expect(card("professional").querySelector(".bs-imc-remote")).toBeNull();
    expect(proGuide()).toMatch(/local Docker containers/);
    // No macOS option off macOS.
    expect(within(computers).queryByRole("radio", { name: "macOS container" })).toBeNull();

    fireEvent.click(within(computers).getByRole("radio", { name: "Cloud container" }));
    await waitFor(() =>
      expect(card("professional")).toHaveAttribute("data-variant", "cloud"),
    );
    expect(card("professional")).toHaveAttribute("data-provider", "e2b");
    expect(within(card("professional")).getByText("Cloud container · E2B")).toBeInTheDocument();
    expect(proDiagram()).toHaveAccessibleName(/E2B cloud containers/);
    expect(proGuide()).toMatch(/Uses your own E2B account/);
    expect(card("professional").querySelector(".bs-imc-remote")).not.toBeNull();
    expect(card("professional").querySelector(".bs-imc-engine")).toBeNull();

    const providers = screen.getByRole("radiogroup", { name: "Cloud provider" });
    for (const [value, label] of [
      ["daytona", "Daytona"],
      ["wuying", "Wuying"],
      ["boat", "Boat"],
    ] as const) {
      fireEvent.click(within(providers).getByRole("radio", { name: label }));
      await waitFor(() =>
        expect(card("professional")).toHaveAttribute("data-provider", value),
      );
      expect(proDiagram()).toHaveAccessibleName(new RegExp(`${label} cloud containers`));
      expect(proGuide()).toContain(`Uses your own ${label} account`);
      expect(card("professional").querySelector(".bs-imc-remote-name")).toHaveTextContent(label);
    }

    fireEvent.click(within(scenarios).getByRole("radio", { name: "Lightweight work" }));
    await waitFor(() =>
      expect(comparison()).toHaveAttribute("data-scenario", "lightweight"),
    );
    expect(card("professional")).toHaveAttribute("data-variant", "docker");
    expect(card("professional")).not.toHaveAttribute("data-provider");
    expect(password.value).toBe("SuperStrongPass99!");
  });

  it("shows the native macOS + Apple container layout on macOS", async () => {
    mockPlatform("MacIntel");
    renderSignIn();
    const computers = await chooseProfessional(await openDeploy());
    fireEvent.click(within(computers).getByRole("radio", { name: "macOS container" }));
    await waitFor(() =>
      expect(card("professional")).toHaveAttribute("data-variant", "macos-container"),
    );
    const pro = card("professional");
    expect(pro.querySelector(".bs-imc-apple")).not.toBeNull();
    expect(pro.querySelector(".bs-imc-engine")).toBeNull();
    expect(within(pro).getByText("Apple container")).toBeInTheDocument();
    expect(within(pro).getByText("BotSeat service")).toBeInTheDocument();
    expect(proDiagram()).toHaveAccessibleName(/No Docker needed/);
    expect(proGuide()).toMatch(/Apple silicon and macOS 26 or later/);
  });

  it("describes each professional variant in Chinese", async () => {
    mockPlatform("MacIntel");
    renderSignIn("zh-CN");
    fireEvent.click(screen.getByRole("button", { name: /部署本地服务/ }));
    const scenarios = await screen.findByRole("radiogroup", { name: "使用场景" });
    fireEvent.click(within(scenarios).getByRole("radio", { name: "专业工作" }));
    const computers = await screen.findByRole("radiogroup", { name: "机器人专属电脑" });
    expect(proGuide()).toMatch(/本地 Docker 容器/);

    fireEvent.click(within(computers).getByRole("radio", { name: "macOS 专属轻量容器" }));
    await waitFor(() => expect(proGuide()).toMatch(/需要 Apple 芯片和 macOS 26 及以上/));
    expect(within(card("professional")).getByText("macOS 专属轻量容器")).toBeInTheDocument();

    fireEvent.click(within(computers).getByRole("radio", { name: "云容器" }));
    const providers = await screen.findByRole("radiogroup", { name: "云服务商" });
    fireEvent.click(within(providers).getByRole("radio", { name: "Daytona" }));
    await waitFor(() => expect(proGuide()).toMatch(/Daytona 云容器中工作/));
    expect(proDiagram()).toHaveAccessibleName(/通过网络连接 Daytona 云容器/);
    expect(within(card("professional")).getByText("云容器 · Daytona")).toBeInTheDocument();
    expect(within(card("professional")).getByText("网络")).toBeInTheDocument();
  });

  it("restores the brand hero on back and resets to the default scenario on reentry", async () => {
    renderSignIn();
    const computers = await chooseProfessional(await openDeploy());
    fireEvent.click(within(computers).getByRole("radio", { name: "Cloud container" }));
    await waitFor(() =>
      expect(comparison()).toHaveAttribute("data-work-mode", "cloud"),
    );

    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    expect(comparison()).toBeNull();
    expect(screen.getByText(SLOGAN)).toBeInTheDocument();
    expect(document.querySelector(".bs-entry-chips")).not.toBeNull();

    const reopened = await openDeploy();
    expect(comparison()).toHaveAttribute("data-work-mode", "lightweight");
    expect(card("professional")).toHaveAttribute("data-variant", "docker");
    expect(within(reopened).getAllByRole("radio")[0]).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });
});
