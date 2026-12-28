import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import {
  Badge,
  Banner,
  Button,
  Card,
  CountBadge,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  IconButton,
  Input,
  Modal,
  PasswordInput,
  SearchInput,
  SegmentedControl,
  Select,
  Switch,
  Textarea,
  Tooltip,
  TooltipProvider,
  splitShortcut,
} from "../components/ui";

describe("Button & IconButton", () => {
  it("renders variant/size data attributes and icon slots", () => {
    render(
      <Button variant="primary" size="lg" leftIcon={<svg data-testid="left" />} rightIcon={<svg data-testid="right" />}>
        Deploy
      </Button>,
    );
    const button = screen.getByRole("button", { name: "Deploy" });
    expect(button).toHaveAttribute("data-variant", "primary");
    expect(button).toHaveAttribute("data-size", "lg");
    expect(button).toHaveAttribute("data-left-icon");
    expect(button).toHaveAttribute("data-right-icon");
    expect(screen.getByTestId("left")).toBeInTheDocument();
    expect(screen.getByTestId("right")).toBeInTheDocument();
  });

  it("loading state is busy, blocks clicks, keeps the label for width and announces a status", () => {
    const onClick = vi.fn();
    render(
      <Button loading loadingLabel="Saving" onClick={onClick}>
        Save changes
      </Button>,
    );
    const button = screen.getByRole("button", { name: /Save changes/ });
    expect(button).toBeDisabled();
    expect(button).toHaveAttribute("aria-busy", "true");
    expect(button).toHaveAttribute("data-loading");
    expect(screen.getByRole("status", { name: "Saving" })).toBeInTheDocument();
    fireEvent.click(button);
    expect(onClick).not.toHaveBeenCalled();
  });

  it("IconButton exposes an accessible name and can drop the native title", () => {
    render(
      <>
        <IconButton label="Settings">
          <svg />
        </IconButton>
        <IconButton label="Share" nativeTitle={false}>
          <svg />
        </IconButton>
      </>,
    );
    expect(screen.getByRole("button", { name: "Settings" })).toHaveAttribute("title", "Settings");
    expect(screen.getByRole("button", { name: "Share" })).not.toHaveAttribute("title");
  });
});

describe("SegmentedControl", () => {
  function Harness({ onChange }: { onChange?: (v: string) => void }) {
    const [value, setValue] = useState<"a" | "b" | "c" | "d">("a");
    return (
      <SegmentedControl
        ariaLabel="Range"
        value={value}
        onChange={(v) => {
          setValue(v);
          onChange?.(v);
        }}
        options={[
          { value: "a", label: "24h" },
          { value: "b", label: "7d" },
          { value: "c", label: "30d", disabled: true },
          { value: "d", label: "90d" },
        ]}
      />
    );
  }

  it("is a radiogroup with roving tabindex and a sliding indicator element", () => {
    const { container } = render(<Harness />);
    expect(screen.getByRole("radiogroup", { name: "Range" })).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "24h" })).toHaveAttribute("tabindex", "0");
    expect(screen.getByRole("radio", { name: "7d" })).toHaveAttribute("tabindex", "-1");
    expect(container.querySelector(".bs-segmented-thumb")).not.toBeNull();
  });

  it("supports arrow-key selection and skips disabled options", () => {
    const onChange = vi.fn();
    render(<Harness onChange={onChange} />);
    const first = screen.getByRole("radio", { name: "24h" });
    first.focus();
    fireEvent.keyDown(first, { key: "ArrowRight" });
    expect(screen.getByRole("radio", { name: "7d" })).toHaveAttribute("aria-checked", "true");
    fireEvent.keyDown(screen.getByRole("radio", { name: "7d" }), { key: "ArrowRight" });
    expect(screen.getByRole("radio", { name: "90d" })).toHaveAttribute("aria-checked", "true");
    expect(document.activeElement).toBe(screen.getByRole("radio", { name: "90d" }));
    fireEvent.keyDown(screen.getByRole("radio", { name: "90d" }), { key: "Home" });
    expect(screen.getByRole("radio", { name: "24h" })).toHaveAttribute("aria-checked", "true");
    expect(onChange).toHaveBeenCalledTimes(3);
    expect(onChange).not.toHaveBeenCalledWith("c");
  });

  it("positions the indicator from the active item's offset box", () => {
    const widths: Record<string, number> = { "24h": 40, "7d": 30, "30d": 36, "90d": 38 };
    const lefts: Record<string, number> = { "24h": 3, "7d": 45, "30d": 77, "90d": 115 };
    const originalWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetWidth");
    const originalLeft = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetLeft");
    Object.defineProperty(HTMLElement.prototype, "offsetWidth", {
      configurable: true,
      get(this: HTMLElement) {
        return widths[this.textContent ?? ""] ?? 0;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "offsetLeft", {
      configurable: true,
      get(this: HTMLElement) {
        return lefts[this.textContent ?? ""] ?? 0;
      },
    });
    try {
      const { container } = render(<Harness />);
      const thumb = container.querySelector<HTMLElement>(".bs-segmented-thumb")!;
      expect(thumb.style.width).toBe("40px");
      expect(thumb.style.transform).toContain("translate3d(3px");
      fireEvent.click(screen.getByRole("radio", { name: "90d" }));
      expect(thumb.style.width).toBe("38px");
      expect(thumb.style.transform).toContain("translate3d(115px");
      expect(container.querySelector(".bs-segmented")).toHaveAttribute("data-measured");
    } finally {
      if (originalWidth) Object.defineProperty(HTMLElement.prototype, "offsetWidth", originalWidth);
      if (originalLeft) Object.defineProperty(HTMLElement.prototype, "offsetLeft", originalLeft);
    }
  });
});

describe("Input family", () => {
  it("associates label, hint and error with the input", () => {
    render(
      <>
        <Input label="Server address" hint="Direct connection" placeholder="https://" />
        <Input label="Callback" error="Blocked by SSRF guard" defaultValue="http://169.254.169.254" />
      </>,
    );
    const server = screen.getByLabelText("Server address");
    expect(server).toHaveAccessibleDescription("Direct connection");
    const callback = screen.getByLabelText("Callback");
    expect(callback).toHaveAttribute("aria-invalid", "true");
    expect(callback).toHaveAccessibleDescription("Blocked by SSRF guard");
    expect(screen.getByRole("alert")).toHaveTextContent("Blocked by SSRF guard");
  });

  it("clearable uncontrolled input clears text and refocuses", () => {
    const onClear = vi.fn();
    render(<Input label="Name" clearable clearLabel="Clear" defaultValue="Atlas" onClear={onClear} />);
    const input = screen.getByLabelText<HTMLInputElement>("Name");
    fireEvent.click(screen.getByRole("button", { name: "Clear" }));
    expect(input.value).toBe("");
    expect(onClear).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(input);
    expect(screen.queryByRole("button", { name: "Clear" })).toBeNull();
    fireEvent.change(input, { target: { value: "Nova" } });
    expect(screen.getByRole("button", { name: "Clear" })).toBeInTheDocument();
  });

  it("PasswordInput toggles visibility", () => {
    render(<PasswordInput label="API key" defaultValue="secret" showLabel="Show" hideLabel="Hide" />);
    const input = screen.getByLabelText<HTMLInputElement>("API key");
    expect(input.type).toBe("password");
    fireEvent.click(screen.getByRole("button", { name: "Show" }));
    expect(input.type).toBe("text");
    expect(screen.getByRole("button", { name: "Hide" })).toHaveAttribute("aria-pressed", "true");
  });

  it("SearchInput swaps the ⌘K keycap for a clear button and clears on Escape", () => {
    render(<SearchInput placeholder="Search" clearLabel="Clear search" />);
    const input = screen.getByPlaceholderText<HTMLInputElement>("Search");
    expect(screen.getByText("⌘K")).toBeInTheDocument();
    fireEvent.change(input, { target: { value: "erp" } });
    expect(screen.queryByText("⌘K")).toBeNull();
    expect(screen.getByRole("button", { name: "Clear search" })).toBeInTheDocument();
    fireEvent.keyDown(input, { key: "Escape" });
    expect(input.value).toBe("");
    expect(screen.getByText("⌘K")).toBeInTheDocument();
  });

  it("Textarea supports label and hint", () => {
    render(<Textarea label="Notes" hint="Markdown supported" />);
    expect(screen.getByLabelText("Notes")).toHaveAccessibleDescription("Markdown supported");
  });
});

describe("Switch, Badge, Card, Banner", () => {
  it("Switch toggles and reflects state for the liquid thumb", () => {
    function Harness() {
      const [on, setOn] = useState(false);
      return <Switch checked={on} onCheckedChange={setOn} ariaLabel="BotDock" />;
    }
    render(<Harness />);
    const sw = screen.getByRole("switch", { name: "BotDock" });
    expect(sw).toHaveAttribute("data-state", "unchecked");
    fireEvent.click(sw);
    expect(sw).toHaveAttribute("data-state", "checked");
    expect(sw.querySelector(".bs-switch-thumb")).toHaveAttribute("data-state", "checked");
  });

  it("Badge pulse implies a dot; CountBadge caps at max", () => {
    const { container } = render(
      <>
        <Badge tone="info" pulse>
          Running
        </Badge>
        <CountBadge count={128} label="128 unread" />
      </>,
    );
    expect(container.querySelector(".bs-dot.bs-status-pulse")).not.toBeNull();
    expect(screen.getByLabelText("128 unread")).toHaveTextContent("99+");
  });

  it("interactive Card becomes keyboard pressable", () => {
    const onClick = vi.fn();
    render(
      <Card interactive onClick={onClick}>
        Docker
      </Card>,
    );
    const card = screen.getByRole("button", { name: "Docker" });
    expect(card).toHaveAttribute("tabindex", "0");
    fireEvent.keyDown(card, { key: "Enter" });
    expect(onClick).toHaveBeenCalledTimes(1);
  });

  it("Banner renders heading, action and dismiss", () => {
    const onDismiss = vi.fn();
    render(
      <Banner tone="danger" heading="Hub disconnected" action={<button type="button">Retry</button>} onDismiss={onDismiss}>
        Tasks paused
      </Banner>,
    );
    expect(screen.getByRole("alert")).toHaveTextContent("Hub disconnected");
    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(onDismiss).toHaveBeenCalled();
  });
});

describe("Overlays", () => {
  it("Modal opens with title/description, traps focus and closes on Escape", async () => {
    function Harness() {
      const [open, setOpen] = useState(false);
      return (
        <>
          <button type="button" onClick={() => setOpen(true)}>
            Open
          </button>
          <Modal
            open={open}
            onOpenChange={setOpen}
            title="Switch space"
            description="Clears caches"
            footer={<button type="button">Confirm</button>}
          >
            Body
          </Modal>
        </>
      );
    }
    render(<Harness />);
    fireEvent.click(screen.getByRole("button", { name: "Open" }));
    const dialog = await screen.findByRole("dialog", { name: "Switch space" });
    expect(dialog).toHaveAccessibleDescription("Clears caches");
    const body = dialog.querySelector(".bs-dialog-body");
    expect(body).not.toBeNull();
    expect(body?.className).not.toMatch(/\bflex-1\b/);
    expect(body).toHaveTextContent("Body");
    expect(dialog.firstElementChild?.className).toContain("shrink-0");
    expect(dialog.contains(document.activeElement)).toBe(true);
    fireEvent.keyDown(dialog, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("Tooltip shows content with shortcut keycaps on focus", async () => {
    render(
      <TooltipProvider delayDuration={0}>
        <Tooltip content="Command palette" shortcut="⇧⌘P">
          <button type="button">Trigger</button>
        </Tooltip>
      </TooltipProvider>,
    );
    act(() => {
      screen.getByRole("button", { name: "Trigger" }).focus();
    });
    expect(await screen.findByRole("tooltip")).toHaveTextContent("Command palette");
    expect(splitShortcut("⇧⌘P")).toEqual(["⇧", "⌘", "P"]);
    expect(splitShortcut("⌥Space")).toEqual(["⌥", "Space"]);
  });

  it("DropdownMenu opens from the keyboard and renders shortcut + danger items", async () => {
    const onDelete = vi.fn();
    render(
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <button type="button">Menu</button>
        </DropdownMenuTrigger>
        <DropdownMenuContent>
          <DropdownMenuItem shortcut="⌘K">Command palette</DropdownMenuItem>
          <DropdownMenuItem danger onSelect={onDelete}>
            Delete
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>,
    );
    fireEvent.keyDown(screen.getByRole("button", { name: "Menu" }), { key: "Enter" });
    const menu = await screen.findByRole("menu");
    expect(menu.className).toContain("bs-glass-overlay");
    expect(screen.getByRole("menuitem", { name: /Command palette/ })).toHaveTextContent("⌘K");
    const del = screen.getByRole("menuitem", { name: "Delete" });
    expect(del).toHaveAttribute("data-danger");
    fireEvent.click(del);
    expect(onDelete).toHaveBeenCalled();
  });

  it("Select renders a liquid glass menu with optional search and keyboard selection", async () => {
    const onValueChange = vi.fn();
    render(
      <Select
        aria-label="Model"
        value="gpt-5"
        onValueChange={onValueChange}
        searchable
        searchPlaceholder="Search models"
        options={[
          { value: "gpt-5", label: "GPT-5", group: "OpenAI" },
          { value: "claude-sonnet", label: "Claude Sonnet", group: "Anthropic", description: "claude-3-7-sonnet" },
        ]}
      />,
    );

    const trigger = screen.getByRole("combobox", { name: "Model" });
    expect(trigger).toHaveTextContent("GPT-5");
    fireEvent.click(trigger);

    const listbox = await screen.findByRole("listbox");
    expect(listbox.parentElement?.className).toContain("bs-menu");
    expect(listbox.parentElement?.className).toContain("bs-glass-overlay");

    const search = screen.getByPlaceholderText("Search models");
    fireEvent.change(search, { target: { value: "claude" } });
    const option = screen.getByRole("option", { name: /Claude Sonnet/ });
    expect(option.className).toContain("bs-menu-item");
    fireEvent.click(option);
    expect(onValueChange).toHaveBeenCalledWith("claude-sonnet");
  });
});
