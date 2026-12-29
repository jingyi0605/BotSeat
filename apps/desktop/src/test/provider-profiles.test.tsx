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

it("shows custom context window and compaction inputs only when Custom is selected", async () => {
  const api = new DemoWorkspaceApi("personal");
  const getSettings = api.getInferenceSettings.bind(api);
  vi.spyOn(api, "getInferenceSettings").mockImplementation(async (id) => {
    const view = await getSettings(id);
    return {
      ...view,
      inference: {
        providerId: view.providers[0]?.id ?? "openai",
        modelId: view.models[0]?.id ?? "demo-chat",
        reasoning: "medium",
        contextWindowLimit: 256_000,
        compactionThresholdPercent: 90,
      },
    };
  });

  render(
    <TooltipProvider>
      <ModelSection api={api} settings={null} locale="en-US" onSettingsChange={vi.fn()} />
    </TooltipProvider>,
  );

  const contextSelect = await screen.findByLabelText("Context window limit");
  const compactionSelect = screen.getByLabelText("Auto-compaction threshold");
  await waitFor(() => expect(contextSelect).toHaveTextContent("256K (256,000)"));
  expect(compactionSelect).toHaveTextContent("90%");
  expect(screen.queryByLabelText("Context window limit · Custom")).toBeNull();
  expect(screen.queryByLabelText("Auto-compaction threshold · Custom")).toBeNull();

  // Switching to another preset keeps the custom inputs hidden.
  fireEvent.click(contextSelect);
  fireEvent.click(screen.getByRole("option", { name: "128K (128,000)" }));
  expect(contextSelect).toHaveTextContent("128K (128,000)");
  expect(screen.queryByLabelText("Context window limit · Custom")).toBeNull();

  fireEvent.click(compactionSelect);
  fireEvent.click(screen.getByRole("option", { name: "80%" }));
  expect(compactionSelect).toHaveTextContent("80%");
  expect(screen.queryByLabelText("Auto-compaction threshold · Custom")).toBeNull();

  // Selecting Custom reveals each custom numeric input and stays in Custom mode even for preset values.
  fireEvent.click(contextSelect);
  fireEvent.click(screen.getByRole("option", { name: "Custom" }));
  expect(contextSelect).toHaveTextContent("Custom");
  const customContextInput = screen.getByLabelText("Context window limit · Custom");
  expect(customContextInput).toHaveValue(128000);
  fireEvent.change(customContextInput, { target: { value: "160000" } });
  expect(customContextInput).toHaveValue(160000);

  fireEvent.click(compactionSelect);
  fireEvent.click(screen.getByRole("option", { name: "Custom" }));
  expect(compactionSelect).toHaveTextContent("Custom");
  const customCompactionInput = screen.getByLabelText("Auto-compaction threshold · Custom");
  expect(customCompactionInput).toHaveValue(80);
  fireEvent.change(customCompactionInput, { target: { value: "88" } });
  expect(customCompactionInput).toHaveValue(88);

  // Switching back to presets or Model default max hides the custom inputs again.
  fireEvent.click(contextSelect);
  fireEvent.click(screen.getByRole("option", { name: "256K (256,000)" }));
  expect(screen.queryByLabelText("Context window limit · Custom")).toBeNull();

  fireEvent.click(contextSelect);
  fireEvent.click(screen.getByRole("option", { name: "Model default max" }));
  expect(screen.queryByLabelText("Context window limit · Custom")).toBeNull();

  fireEvent.click(compactionSelect);
  fireEvent.click(screen.getByRole("option", { name: "85%" }));
  expect(screen.queryByLabelText("Auto-compaction threshold · Custom")).toBeNull();
});

it("opens custom context window and compaction inputs on load when saved values are not presets", async () => {
  const api = new DemoWorkspaceApi("personal");
  const getSettings = api.getInferenceSettings.bind(api);
  vi.spyOn(api, "getInferenceSettings").mockImplementation(async (id) => {
    const view = await getSettings(id);
    return {
      ...view,
      inference: {
        providerId: view.providers[0]?.id ?? "openai",
        modelId: view.models[0]?.id ?? "demo-chat",
        reasoning: "medium",
        contextWindowLimit: 100_000,
        compactionThresholdPercent: 88,
      },
    };
  });

  render(
    <TooltipProvider>
      <ModelSection api={api} settings={null} locale="en-US" onSettingsChange={vi.fn()} />
    </TooltipProvider>,
  );

  const contextSelect = await screen.findByLabelText("Context window limit");
  const compactionSelect = screen.getByLabelText("Auto-compaction threshold");
  await waitFor(() => expect(contextSelect).toHaveTextContent("Custom"));
  expect(compactionSelect).toHaveTextContent("Custom");
  expect(screen.getByLabelText("Context window limit · Custom")).toHaveValue(100000);
  expect(screen.getByLabelText("Auto-compaction threshold · Custom")).toHaveValue(88);
});

it("picks dedicated models from configured provider profiles instead of free text", async () => {
  const api = new DemoWorkspaceApi("personal");
  const { id: providerId } = await api.connectInferenceProvider({ presetId: "deepseek-api", name: "DeepSeek", apiKey: "fixture" });
  const patch = vi.spyOn(api, "patchFeatureSettings");
  render(
    <TooltipProvider>
      <ModelSection api={api} settings={null} locale="en-US" onSettingsChange={vi.fn()} />
    </TooltipProvider>,
  );
  const utilityProvider = await screen.findByLabelText("Background utility model · Provider");
  await waitFor(() => expect(utilityProvider).toHaveTextContent("Use global model"));
  await waitFor(() => expect(utilityProvider).toBeEnabled());
  fireEvent.click(utilityProvider);
  fireEvent.click(screen.getByRole("option", { name: /^DeepSeek/ }));
  const utilityModel = await screen.findByLabelText("Background utility model · Model");
  await waitFor(() => expect(utilityModel).toHaveTextContent("Demo Chat"));
  expect(screen.queryByLabelText("Default routine model · Model")).toBeNull();
  const group = within(utilityProvider.closest<HTMLElement>(".bs-settings-group")!);
  fireEvent.click(group.getByRole("button", { name: "Save" }));
  await group.findByText("Saved");
  expect(patch).toHaveBeenCalledWith({
    utilityModel: { providerId, modelId: "demo-chat" },
    routineModel: null,
  });
});
