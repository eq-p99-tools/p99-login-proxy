import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { AppProviders } from "../../app/AppProviders";
import { MockClient } from "../../ipc/MockClient";
import { LocalDataSchema } from "../../ipc/schemas";
import { SsoPanel } from "./SsoPanel";

afterEach(cleanup);

function roster(stale = false) {
  const client = new MockClient();
  client.setMockAccounts({
    account_tree: { guildbank: { characters: { Maple: {} } } },
    account_count: 1,
    stale,
  });
  client.setMockLocalData(LocalDataSchema.parse({
    accounts: [{ username: "local", alias: "main", password: "fixture" }],
    characters: [{ name: "Ash", account_alias: "main", server: "project1999" }],
  }));
  const launch = vi.spyOn(client, "launchMaLogin");
  render(<AppProviders client={client}><SsoPanel /></AppProviders>);
  return launch;
}

const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const accept = () => click("Accept risk and log in");

describe("MA Client roster login", () => {
  it("requires explicit acceptance, targets the selected character and suppresses duplicate launches", async () => {
    const launch = roster();
    const cell = await screen.findByText("Maple");
    fireEvent.click(cell);
    expect(screen.queryByRole("dialog")).toBeNull();
    fireEvent.doubleClick(cell);
    expect(screen.getByRole("dialog").textContent).toContain("third-party client");
    click("Cancel");
    expect(launch).not.toHaveBeenCalled();
    fireEvent.doubleClick(cell);
    accept();
    fireEvent.doubleClick(cell);
    expect(await screen.findByText("Login request sent to MA Client.")).toBeTruthy();
    fireEvent.doubleClick(cell);
    expect(launch.mock.calls).toEqual([
      [{ kind: "ssoCharacter", backend: "Good Guys", account: "guildbank", character: "Maple" }, undefined],
    ]);
  });

  it("uses Enter on an account without a character, and never retries a failed request automatically", async () => {
    const launch = roster().mockRejectedValueOnce("MA Client is busy.");
    click("Accounts");
    const row = (await screen.findByText("guildbank")).closest("tr")!;
    fireEvent.keyDown(row, { key: "Enter", repeat: true });
    expect(screen.queryByRole("dialog")).toBeNull();
    fireEvent.keyDown(row, { key: "Enter" });
    accept();
    expect((await screen.findByRole("alert")).textContent).toContain("MA Client is busy.");
    expect(launch.mock.calls).toEqual([
      [{ kind: "ssoAccount", backend: "Good Guys", account: "guildbank" }, undefined],
    ]);
    fireEvent.keyDown(row, { key: "Enter" });
    expect(await screen.findByText("Login request sent to MA Client.")).toBeTruthy();
    expect(launch).toHaveBeenCalledTimes(2);
  });

  it("keeps local editing and sends only the local username, asking for a server only on request", async () => {
    const launch = roster().mockRejectedValueOnce("choose-world");
    click("Local Accounts");
    const cell = await screen.findByText("local");
    fireEvent.click(cell);
    expect((screen.getByRole("button", { name: "Edit Account" }) as HTMLButtonElement).disabled).toBe(false);
    expect(launch).not.toHaveBeenCalled();
    fireEvent.doubleClick(cell);
    accept();
    expect(await screen.findByText("Choose a Project 1999 server")).toBeTruthy();
    const target = { kind: "localAccount", account: "local" };
    expect(launch.mock.calls).toEqual([[target, undefined]]);
    click("Green");
    expect(await screen.findByText("Login request sent to MA Client.")).toBeTruthy();
    expect(launch.mock.calls).toEqual([[target, undefined], [target, "green"]]);
  });

  it("keeps stale SSO data read-only and identifies local characters by alias, name and server", async () => {
    const launch = roster(true).mockRejectedValueOnce(new Error("choose-world"));
    fireEvent.doubleClick(await screen.findByText("Maple"));
    click("Accounts");
    fireEvent.doubleClick(screen.getByText("guildbank"));
    expect(screen.queryByRole("dialog")).toBeNull();
    click("Local Characters");
    fireEvent.doubleClick(screen.getByText("Ash"));
    accept();
    expect(await screen.findByText("Choose a Project 1999 server")).toBeTruthy();
    click("Cancel");
    expect(launch.mock.calls).toEqual([
      [{ kind: "localCharacter", account: "main", character: "Ash", server: "project1999" }, undefined],
    ]);
  });
});
