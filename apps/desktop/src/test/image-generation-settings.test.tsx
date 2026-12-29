import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ModelSection } from "../features/settings/ModelSection";
import type { WorkspaceApi } from "../lib/api-client";
import type { ImageCandidateModelView, ImageGenerationSettingsView } from "../lib/types";

function makeModelSectionApi(
  initial: ImageGenerationSettingsView,
  opts: {
    listModels?: (providerId: string) => Promise<ImageCandidateModelView[]>;
  } = {},
) {
  let stored: ImageGenerationSettingsView = structuredClone(initial);
  const putCalls: Array<{
    enabled?: boolean;
    model: { providerId: string; modelId: string } | null;
    editModel: { providerId: string; modelId: string } | null;
    maxCallsPerTurn: number | null;
  }> = [];
  const testCalls: Array<{ providerId: string; modelId: string; mode: "generate" | "edit" }> = [];
  const listModelsMock = vi.fn(
    opts.listModels ??
      (async (providerId: string): Promise<ImageCandidateModelView[]> => {
        if (providerId === "openai-3425") {
          return [
            {
              id: "qwen-image-21/qwen-image-2.1-turbo",
              name: "qwen-image-21/qwen-image-2.1-turbo",
              textToImage: true,
              editing: true,
              likelyImage: true,
            },
            {
              id: "doubao-seedream-3-0-t2i",
              name: "doubao-seedream-3-0-t2i",
              textToImage: true,
              editing: true,
              likelyImage: true,
            },
            {
              id: "gpt-4o",
              name: "gpt-4o",
              textToImage: true,
              editing: true,
              likelyImage: false,
            },
          ];
        }
        return [
          {
            id: "gpt-image-1",
            name: "GPT Image 1",
            textToImage: true,
            editing: true,
            likelyImage: true,
          },
          {
            id: "gpt-image-1-edit",
            name: "GPT Image 1 Edit",
            textToImage: true,
            editing: true,
            likelyImage: true,
          },
        ];
      }),
  );

  const api = {
    getInferenceSettings: vi.fn(async () => ({
      inference: { providerId: "openai", modelId: "gpt-5", reasoning: "medium" },
      providers: [
        {
          id: "openai",
          displayName: "OpenAI",
          apiFormat: "openai-responses",
          baseUrl: "https://api.openai.com/v1",
          icon: "openai",
          authKind: "api_key",
          isCustom: false,
          connected: true,
          enabled: true,
        },
      ],
      models: [{ id: "gpt-5", name: "GPT-5" }],
      modelProviderId: "openai",
    })),
    listInferencePresets: vi.fn(async () => []),
    getFeatureSettings: vi.fn(async () => ({
      utilityModel: null,
      routineModel: null,
      environmentNote: "",
      taskPolicy: {},
      updatedAt: "2026-12-29T00:00:00Z",
    })),
    getPersonalTokenUsageDetails: vi.fn(async () => ({
      period: "30d",
      summary: {
        totalTokens: 0,
        inputTokens: 0,
        outputTokens: 0,
        invocationCount: 0,
        knownInvocationCount: 0,
      },
      byModel: [],
      byBot: [],
      timeline: [],
    })),
    getTaskSettings: vi.fn(async () => ({
      executorProfiles: [],
      graphicalAvailable: true,
      disabledToolIdentifiers: [],
    })),
    getImageGenerationSettings: vi.fn(async () => structuredClone(stored)),
    putImageGenerationSettings: vi.fn(async (input) => {
      putCalls.push(input);
      stored = {
        ...stored,
        enabled: input.enabled ?? Boolean(input.model),
        model: input.model,
        editModel: input.model ? input.editModel : null,
        effectiveEditModel: input.model ? (input.editModel ?? input.model) : null,
        maxCallsPerTurn: input.maxCallsPerTurn,
      };
      return structuredClone(stored);
    }),
    listImageGenerationModels: listModelsMock,
    testImageGeneration: vi.fn(async (input) => {
      testCalls.push(input);
      return { ok: true, durationMs: 420, message: "OK" };
    }),
  } as unknown as WorkspaceApi;

  return { api, putCalls, testCalls, listModelsMock, getStored: () => stored };
}

describe("Desktop ModelSection — Image generation settings", () => {
  it("discovers OpenAI-compatible models into a searchable Select, persists selection and edit model, and reflects state after reload", async () => {
    const { api, putCalls, testCalls, listModelsMock } = makeModelSectionApi({
      enterpriseManaged: false,
      enabled: false,
      model: null,
      editModel: null,
      effectiveEditModel: null,
      maxCallsPerTurn: null,
      providers: [
        { id: "openai-3425", displayName: "OpenAI Compatible", apiFormat: "openai-completions" },
        { id: "openai", displayName: "OpenAI", apiFormat: "openai-responses" },
      ],
    });

    const { unmount } = render(
      <TooltipProvider>
        <ModelSection api={api} locale="en-US" settings={null} onSettingsChange={() => {}} />
      </TooltipProvider>,
    );

    const group = await screen.findByTestId("image-generation-settings-group");
    await waitFor(() => expect(listModelsMock).toHaveBeenCalledWith("openai-3425"));

    const enableSwitch = within(group).getByRole("switch", { name: "Enable image generation" });
    expect(enableSwitch).toHaveAttribute("aria-checked", "false");
    fireEvent.click(enableSwitch);
    expect(enableSwitch).toHaveAttribute("aria-checked", "true");

    // Open searchable model picker and choose discovered OpenAI-compatible model
    const modelSelect = within(group).getByTestId("image-gen-model-select");
    fireEvent.click(modelSelect);
    const qwenOption = await screen.findByRole("option", {
      name: /qwen-image-21\/qwen-image-2\.1-turbo/,
    });
    expect(screen.getByText("Likely image models")).toBeInTheDocument();
    expect(screen.getByText("All provider models")).toBeInTheDocument();
    fireEvent.click(qwenOption);
    expect(modelSelect).toHaveTextContent("qwen-image-21/qwen-image-2.1-turbo");

    // Refresh button re-fetches models for the selected provider
    fireEvent.click(within(group).getByTestId("image-gen-refresh-btn"));
    await waitFor(() => expect(listModelsMock).toHaveBeenCalledTimes(2));

    // Enable separate edit model and pick from the discovered list
    const editToggle = within(group).getByRole("switch", { name: "Separate edit model" });
    fireEvent.click(editToggle);
    const editModelSelect = within(group).getByTestId("image-edit-model-select");
    fireEvent.click(editModelSelect);
    fireEvent.click(await screen.findByRole("option", { name: /doubao-seedream-3-0-t2i/ }));
    expect(editModelSelect).toHaveTextContent("doubao-seedream-3-0-t2i");

    const maxCallsInput = within(group).getByLabelText("Image calls per turn");
    fireEvent.change(maxCallsInput, { target: { value: "6" } });

    fireEvent.click(within(group).getByRole("button", { name: "Apply" }));

    await waitFor(() => expect(putCalls).toHaveLength(1));
    expect(putCalls[0]).toEqual({
      enabled: true,
      model: { providerId: "openai-3425", modelId: "qwen-image-21/qwen-image-2.1-turbo" },
      editModel: { providerId: "openai-3425", modelId: "doubao-seedream-3-0-t2i" },
      maxCallsPerTurn: 6,
    });

    // Test edit button targets the separate edit model
    fireEvent.click(within(group).getByRole("button", { name: "Test editing" }));
    await waitFor(() => expect(testCalls).toHaveLength(1));
    expect(testCalls[0]).toEqual({
      providerId: "openai-3425",
      modelId: "doubao-seedream-3-0-t2i",
      mode: "edit",
    });

    // Toggling off persists enabled: false while keeping model & editModel intact
    fireEvent.click(enableSwitch);
    await waitFor(() => expect(putCalls).toHaveLength(2));
    expect(putCalls[1]).toEqual({
      enabled: false,
      model: { providerId: "openai-3425", modelId: "qwen-image-21/qwen-image-2.1-turbo" },
      editModel: { providerId: "openai-3425", modelId: "doubao-seedream-3-0-t2i" },
      maxCallsPerTurn: 6,
    });

    // Unmount and remount to verify reload reflects persisted server state
    unmount();
    render(
      <TooltipProvider>
        <ModelSection api={api} locale="en-US" settings={null} onSettingsChange={() => {}} />
      </TooltipProvider>,
    );

    const reloadedGroup = await screen.findByTestId("image-generation-settings-group");
    await waitFor(() =>
      expect(within(reloadedGroup).getByTestId("image-gen-model-select")).toHaveTextContent(
        "qwen-image-21/qwen-image-2.1-turbo",
      ),
    );
    expect(
      within(reloadedGroup).getByRole("switch", { name: "Enable image generation" }),
    ).toHaveAttribute("aria-checked", "false");
    expect(within(reloadedGroup).getByTestId("image-edit-model-select")).toHaveTextContent(
      "doubao-seedream-3-0-t2i",
    );
    expect(within(reloadedGroup).getByLabelText("Image calls per turn")).toHaveValue(6);
  });

  it("shows error/empty discovery states and allows falling back to custom model ID", async () => {
    let call = 0;
    const { api, putCalls } = makeModelSectionApi(
      {
        enterpriseManaged: false,
        enabled: true,
        model: null,
        editModel: null,
        effectiveEditModel: null,
        maxCallsPerTurn: null,
        providers: [{ id: "openai-3425", displayName: "OpenAI Compatible", apiFormat: "openai-completions" }],
      },
      {
        listModels: async () => {
          call += 1;
          if (call === 1) throw new Error("Upstream HTTP 502");
          return [];
        },
      },
    );

    render(
      <TooltipProvider>
        <ModelSection api={api} locale="en-US" settings={null} onSettingsChange={() => {}} />
      </TooltipProvider>,
    );

    const group = await screen.findByTestId("image-generation-settings-group");
    await waitFor(() =>
      expect(within(group).getByTestId("image-gen-models-status")).toHaveTextContent(
        "Failed to load models: Upstream HTTP 502",
      ),
    );

    // Refresh returns empty list -> shows empty state
    fireEvent.click(within(group).getByTestId("image-gen-refresh-btn"));
    await waitFor(() =>
      expect(within(group).getByTestId("image-gen-models-status")).toHaveTextContent(
        "No models returned by this provider. Retry or enter a custom model ID.",
      ),
    );

    // Secondary "Custom model ID..." option reveals custom input
    fireEvent.click(within(group).getByTestId("image-gen-model-select"));
    fireEvent.click(await screen.findByRole("option", { name: "Custom model ID…" }));
    const customInput = within(group).getByTestId("image-gen-custom-input");
    fireEvent.change(customInput, { target: { value: "custom-art-v2" } });
    fireEvent.click(within(group).getByRole("button", { name: "Apply" }));

    await waitFor(() => expect(putCalls).toHaveLength(1));
    expect(putCalls[0].model).toEqual({ providerId: "openai-3425", modelId: "custom-art-v2" });
  });

  it("rejects out-of-range max calls per turn before calling the server", async () => {
    const { api, putCalls } = makeModelSectionApi({
      enterpriseManaged: false,
      enabled: true,
      model: { providerId: "openai", modelId: "gpt-image-1" },
      editModel: null,
      effectiveEditModel: { providerId: "openai", modelId: "gpt-image-1" },
      maxCallsPerTurn: 3,
      providers: [{ id: "openai", displayName: "OpenAI", apiFormat: "openai-responses" }],
    });

    render(
      <TooltipProvider>
        <ModelSection api={api} locale="en-US" settings={null} onSettingsChange={() => {}} />
      </TooltipProvider>,
    );

    const group = await screen.findByTestId("image-generation-settings-group");
    await waitFor(() =>
      expect(within(group).getByTestId("image-gen-model-select")).toHaveTextContent("GPT Image 1"),
    );

    fireEvent.change(within(group).getByLabelText("Image calls per turn"), {
      target: { value: "101" },
    });
    fireEvent.click(within(group).getByRole("button", { name: "Apply" }));

    expect(
      within(group).getByText(
        "Image calls per turn must be an integer between 1 and 100, or empty for no cap.",
      ),
    ).toBeInTheDocument();
    expect(putCalls).toHaveLength(0);
  });
});
