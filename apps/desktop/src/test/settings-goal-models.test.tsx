import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { GoalsSection } from "../features/settings/GoalsSection";
import { DemoWorkspaceApi } from "../lib/demo-adapter";

function renderGoals(api: DemoWorkspaceApi, isEnterprise = false) {
  return render(
    <TooltipProvider>
      <GoalsSection api={api} locale="en-US" isEnterprise={isEnterprise} bots={[]} />
    </TooltipProvider>,
  );
}

it("searches provider catalogs and saves or clears only the selected goal role", async () => {
  const api = new DemoWorkspaceApi("personal");
  const first = await api.connectInferenceProvider({ name: "Primary" });
  const second = await api.connectInferenceProvider({ name: "Secondary" });
  const primary = { providerId: first.id, modelId: "vendor/chat" };
  await api.selectInferenceModel(primary);
  const catalog = vi.spyOn(api, "getInferenceSettings");
  const { unmount } = renderGoals(api);
  const planner = screen.getByRole("combobox", { name: "Planner independent model" });
  const reviewer = screen.getByRole("combobox", { name: "Reviewer independent model" });
  await waitFor(() => expect(planner).toBeEnabled());
  expect(catalog).toHaveBeenCalledTimes(2);
  expect(catalog).toHaveBeenLastCalledWith(second.id);

  fireEvent.click(planner);
  fireEvent.change(screen.getByLabelText("Search model name or ID"), {
    target: { value: "secondary demo-chat" },
  });
  fireEvent.click(screen.getByRole("option", { name: /Demo Chat/ }));
  await waitFor(() => expect(planner).toHaveTextContent("Demo Chat · Secondary"));
  expect(reviewer).toHaveTextContent("Use global model");

  fireEvent.click(reviewer);
  fireEvent.click(screen.getByRole("option", { name: /vendor\/chat/ }));
  await waitFor(() => expect(reviewer).toHaveTextContent("vendor/chat"));
  expect(await api.getFeatureSettings()).toMatchObject({
    plannerModel: { providerId: second.id, modelId: "demo-chat" },
    reviewerModel: primary,
  });

  unmount();
  renderGoals(api);
  const restored = screen.getByRole("combobox", { name: "Planner independent model" });
  await waitFor(() => expect(restored).toHaveTextContent("Demo Chat · Secondary"));
  fireEvent.click(restored);
  fireEvent.click(screen.getByRole("option", { name: "Use global model" }));
  await waitFor(() => expect(restored).toHaveTextContent("Use global model"));
  expect(await api.getFeatureSettings()).toMatchObject({ plannerModel: null, reviewerModel: primary });
});

it("preserves an uncatalogued model if clearing it fails", async () => {
  const api = new DemoWorkspaceApi("personal");
  await api.patchFeatureSettings({ reviewerModel: "legacy/model" });
  vi.spyOn(api, "patchFeatureSettings").mockRejectedValueOnce(new Error("offline"));
  renderGoals(api);
  const reviewer = screen.getByRole("combobox", { name: "Reviewer independent model" });
  await waitFor(() => expect(reviewer).toBeEnabled());
  fireEvent.click(reviewer);
  expect(screen.getByRole("option", { name: /No models available/ })).toBeDisabled();
  fireEvent.click(screen.getByRole("option", { name: "Use global model" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("Could not update model settings");
  expect(reviewer).toHaveTextContent("legacy/model");
});

it("disables both model selectors when goal management is off", async () => {
  const api = new DemoWorkspaceApi("personal");
  await api.patchFeatureSettings({ outcomesEnabled: false });
  renderGoals(api);
  await waitFor(() => expect(screen.getByRole("switch", { name: /goal management/i })).toBeEnabled());
  expect(screen.getByRole("combobox", { name: "Planner independent model" })).toBeDisabled();
  expect(screen.getByRole("combobox", { name: "Reviewer independent model" })).toBeDisabled();
});

it("does not load or expose personal model choices in enterprise spaces", async () => {
  const api = new DemoWorkspaceApi("enterprise");
  const catalog = vi.spyOn(api, "getInferenceSettings");
  renderGoals(api, true);
  await waitFor(() => expect(screen.getByRole("switch", { name: /goal management/i })).toBeEnabled());
  expect(screen.queryByRole("combobox", { name: /independent model/i })).toBeNull();
  expect(catalog).not.toHaveBeenCalled();
});
