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

it("keeps the selected local model through the settings refresh until Apply", async () => {
  const baseUrl = "http://127.0.0.1:9010/v1";
  const api = Object.assign(new DemoWorkspaceApi("personal"), {
    detectLocalProviders: async () => [
      { baseUrl, presetIds: ["llama-cpp-local"], modelIds: ["demo-chat", "local-chat"] },
    ],
  });
  vi.spyOn(api, "listInferencePresets").mockResolvedValue([{
    id: "llama-cpp-local", group: "local", name: "llama.cpp", icon: "llama-cpp",
    endpoints: { openaiCompletions: "http://127.0.0.1:8080/v1" }, keyPolicy: "optional", keyUrl: "",
  }]);
  const getSettings = api.getInferenceSettings.bind(api);
  vi.spyOn(api, "getInferenceSettings").mockImplementation(async (id) => {
    const view = await getSettings(id);
    if (id) view.models.push({ id: "local-chat", name: "Local Chat" });
    return view;
  });
  const connect = vi.spyOn(api, "connectInferenceProvider");
  const apply = vi.spyOn(api, "selectInferenceModel");
  render(
    <TooltipProvider>
      <ModelSection api={api} settings={null} locale="en-US" onSettingsChange={vi.fn()} />
    </TooltipProvider>,
  );
  const add = screen.getByRole("button", { name: "Add profile" });
  await waitFor(() => expect(add).toBeEnabled());
  fireEvent.click(add);
  fireEvent.click(await screen.findByLabelText("Models found on the server"));
  fireEvent.click(screen.getByRole("option", { name: "local-chat" }));
  expect(connect).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Connect" }));
  await waitFor(() => expect(screen.getByLabelText("Model")).toHaveTextContent("Local Chat"));
  expect(connect).toHaveBeenCalledWith(expect.objectContaining({ baseUrl, noAuth: true }));
  expect(apply).not.toHaveBeenCalled();
  const primary = within(add.closest<HTMLElement>(".bs-settings-group")!);
  fireEvent.click(primary.getByRole("button", { name: "Apply" }));
  await primary.findByText("Saved");
  expect(apply).toHaveBeenCalledWith(expect.objectContaining({ modelId: "local-chat" }));
});
