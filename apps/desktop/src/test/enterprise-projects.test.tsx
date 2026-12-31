import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { createEnterpriseClient } from "../features/enterprise/client";
import { ProjectSpacesPanel } from "../features/enterprise/ProjectSpacesPanel";
import { TooltipProvider } from "../components/ui/Tooltip";
import { fakeEnterpriseApi, T } from "./enterprise-fixtures";
import type { BotSummary } from "../lib/types";

const auth = "/api/v1/projects/p/seats/a/authorization";
const room = "/api/v1/projects/p/messages";

function mount(paused = false, authorized = false) {
  const fake = fakeEnterpriseApi({
    "GET /api/v1/me/workspaces": { workspaces: [
      { projectId: "other", participating: false, name: "Excluded" },
      { projectId: "p", participating: true, name: "Forecast", status: "ACTIVE", seats: [
        { seatId:"a", mine:true, version:3, displayName:"Alice", botName:"A", scope: authorized ? { operations:["message"] } : null, status:authorized ? "AUTHORIZED" : "PENDING_AUTHORIZATION" },
        { seatId:"b", mine:false, version:4, displayName:"Bob", status:"AUTHORIZED", botName:"B" },
      ] },
    ] },
    [`GET ${room}`]: { messages: [] },
    [`POST ${room}`]: { messageId:"m" },
    [`POST ${auth}`]: { version:4 },
  });
  render(<TooltipProvider><ProjectSpacesPanel t={T} paused={paused} refreshSeq={0} locale="en-US"
    primary={{ id:"bot", name:"A", isPrimary:true, ownershipEpoch:7 } as BotSummary} onOpenBot={() => {}}
    client={createEnterpriseClient(fake.api)!} /></TooltipProvider>);
  return fake;
}

describe("Project collaboration", () => {
  it("requires explicit scope and posts the current seat version", async () => {
    const api=mount();
    const authorize=await screen.findByText(T("projectAuthorize"));
    expect(authorize.closest("button")).toBeDisabled();
    expect(screen.queryByText("Excluded")).toBeNull();
    const change=(label:string,value:string)=>fireEvent.change(screen.getByLabelText(label),{target:{value}});
    change(T("projectPurpose"),"Forecast");
    change(T("projectResources"),"summary, totals");
    change(T("projectExpiration"),"2099-01-01T12:00");
    fireEvent.click(screen.getByRole("checkbox",{name:/Bob/}));
    fireEvent.click(screen.getByLabelText(T("op_receive")));
    expect(authorize.closest("button")).toBeDisabled();
    fireEvent.click(screen.getByLabelText(T("op_deliver")));
    fireEvent.click(authorize);
    await waitFor(()=>expect(api.find("POST",auth)).toHaveLength(1));
    expect(api.find("POST",auth)[0].body).toMatchObject({action:"authorize",version:3,botId:"bot",ownershipEpoch:7,
      scope:{purpose:"Forecast",resources:["summary","totals"],operations:["receive","deliver"],peers:["b"]}});
  });
  it("revokes the owner's seat without sending an empty grant", async()=>{
    const api=mount(false,true);
    fireEvent.click(await screen.findByText(T("projectScope")));
    fireEvent.click(screen.getByText(T("projectRevoke")));
    await waitFor(()=>expect(api.find("POST",auth)[0]?.body).toEqual({action:"revoke",version:3}));
  });
  it("can only wake the logged-in employee's approved primary", async () => {
    const api = mount(false, true);
    const mention = await screen.findByLabelText(T("projectMention"));
    expect(screen.queryByRole("option", {name:/Bob/})).toBeNull();
    fireEvent.change(mention, {target:{value:"a"}});
    fireEvent.change(screen.getByPlaceholderText(T("projectMessage")), {target:{value:"Request a cost summary"}});
    fireEvent.click(screen.getByText(T("send")));
    await waitFor(() => expect(api.find("POST", room)[0]?.body).toMatchObject({
      content:"Request a cost summary", targetSeatId:"a", clientRequestId:expect.any(String),
    }));
  });
  it("keeps project writes disabled during a pause", async()=>{
    const api=mount(true);
    expect(await screen.findByPlaceholderText(T("projectMessage"))).toBeDisabled();
    expect(api.find("POST",room)).toHaveLength(0);
  });
});
