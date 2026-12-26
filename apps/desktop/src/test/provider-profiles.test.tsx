import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import deepSeekLogo from "../assets/provider-icons/deepseek-color.svg?url";
import { TooltipProvider } from "../components/ui";
import { ModelSection } from "../features/settings/ModelSection";
import { DemoWorkspaceApi } from "../lib/demo-adapter";

it("adds two profiles from the same template and applies only the selected profile", async () => {
  const api = new DemoWorkspaceApi("personal");
  const connect = vi.spyOn(api, "connectInferenceProvider");
  const apply = vi.spyOn(api, "selectInferenceModel");
  render(
    <TooltipProvider>
      <ModelSection api={api} settings={null} locale="en-US" onSettingsChange={vi.fn()} />
    </TooltipProvider>,
  );
  const add = screen.getByRole("button", { name: "Add profile" });
  const picker = screen.getByLabelText("Provider profile");
  for (const name of ["DeepSeek", "DeepSeek 2"]) {
    await waitFor(() => expect(add).toBeEnabled());
    fireEvent.click(add);
    const dialog = within(screen.getByRole("dialog"));
    const template = dialog.getByLabelText("Provider template");
    fireEvent.click(template);
    const option = screen.getByRole("option", { name: "DeepSeek" });
    expect(option.querySelector("img")).toHaveAttribute("src", deepSeekLogo);
    fireEvent.click(option);
    expect(template.querySelector("img")).toHaveAttribute("src", deepSeekLogo);
    expect(dialog.getByLabelText("Service name")).toHaveValue(name);
    const key = dialog.getByPlaceholderText("Paste your API key");
    expect(key).toHaveValue("");
    fireEvent.change(key, { target: { value: "fixture" } });
    fireEvent.click(dialog.getByRole("button", { name: "Connect" }));
    await waitFor(() => expect(picker).toHaveTextContent(name));
    expect(picker.querySelector("img")).toHaveAttribute("src", deepSeekLogo);
    expect(connect).toHaveBeenLastCalledWith(expect.objectContaining({ name, presetId: "deepseek-api" }));
  }
  expect(apply).not.toHaveBeenCalled();
  const { providers } = await api.getInferenceSettings();
  expect(providers).toHaveLength(2);
  expect(providers[0].id).not.toEqual(providers[1].id);
  fireEvent.click(picker);
  fireEvent.click(screen.getByRole("option", { name: /^DeepSeek https/ }));
  await waitFor(() => expect(picker).toHaveTextContent(/^DeepSeek$/));
  const primary = within(picker.closest<HTMLElement>(".bs-settings-group")!);
  fireEvent.click(primary.getByRole("button", { name: "Apply" }));
  await primary.findByText("Saved");
  expect(apply).toHaveBeenCalledWith(
    expect.objectContaining({ providerId: providers[0].id, modelId: "demo-chat" }),
  );
});
