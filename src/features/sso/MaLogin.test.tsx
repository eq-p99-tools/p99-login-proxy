import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { AppProviders } from "../../app/AppProviders";
import { MockClient } from "../../ipc/MockClient";
import { LocalDataSchema } from "../../ipc/schemas";
import { SsoPanel } from "./SsoPanel";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

function roster(stale = false, installed = true) {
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
  const available = vi.spyOn(client, "maClientAvailable").mockResolvedValue(installed);
  render(<AppProviders client={client}><SsoPanel /></AppProviders>);
  return { launch, available };
}

const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const hint = /Double-click a row or press Enter/;

describe("MA Client roster login", () => {
  it("leaves all four lists alone without a client, including local keyboard selection", async () => {
    const { launch } = roster(false, false);
    for (const [tab, name] of [
      ["Characters", "Maple"], ["Accounts", "guildbank"],
      ["Local Characters", "Ash"], ["Local Accounts", "local"],
    ]) {
      click(tab);
      const row = (await screen.findByText(name)).closest("tr")!;
      expect(row.hasAttribute("aria-keyshortcuts")).toBe(false);
      expect(row.hasAttribute("tabindex")).toBe(tab.startsWith("Local"));
      fireEvent.keyDown(row, { key: "Enter" });
      fireEvent.doubleClick(row);
      expect(screen.queryByText(hint)).toBeNull();
      expect(screen.queryByRole("dialog")).toBeNull();
    }
    expect((screen.getByRole("button", { name: "Edit Account" }) as HTMLButtonElement).disabled).toBe(false);
    expect(launch).not.toHaveBeenCalled();
  });

  it("notices an install while open and drops the world picker on removal", async () => {
    vi.useFakeTimers();
    const { launch, available } = roster(false, false);
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(screen.queryByText(hint)).toBeNull();
    available.mockResolvedValue(true);
    await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
    expect(screen.getByText(hint)).toBeTruthy();
    launch.mockRejectedValueOnce("choose-world");
    const cell = screen.getByText("Maple");
    await act(async () => { fireEvent.doubleClick(cell); });
    expect(screen.getByRole("button", { name: "Blue" })).toBeTruthy();
    available.mockResolvedValue(false);
    await act(async () => { fireEvent.focus(window); });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByText(hint)).toBeNull();
    fireEvent.doubleClick(cell);
    expect(launch).toHaveBeenCalledTimes(1);
  });

  it("quietly disables login if the executable disappears between checks", async () => {
    const { launch } = roster();
    launch.mockRejectedValueOnce("ma-unavailable");
    const row = (await screen.findByText("Maple")).closest("tr")!;
    expect(row.getAttribute("aria-keyshortcuts")).toBe("Enter");
    fireEvent.doubleClick(row);
    await waitFor(() => expect(row.hasAttribute("aria-keyshortcuts")).toBe(false));
    fireEvent.keyDown(row, { key: "Enter" });
    expect(launch).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("launches the selected character directly and suppresses duplicate launches", async () => {
    const { launch } = roster();
    const cell = await screen.findByText("Maple");
    fireEvent.click(cell);
    expect(launch).not.toHaveBeenCalled();
    fireEvent.doubleClick(cell);
    expect(launch).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();
    fireEvent.doubleClick(cell);
    expect(await screen.findByText("Login request sent to MA Client.")).toBeTruthy();
    fireEvent.doubleClick(cell);
    expect(launch.mock.calls).toEqual([
      [{ kind: "ssoCharacter", backend: "Good Guys", account: "guildbank", character: "Maple" }, undefined],
    ]);
  });

  it("uses Enter on an account without a character, and never retries a failed request automatically", async () => {
    const { launch } = roster();
    launch.mockRejectedValueOnce("MA Client is busy.");
    click("Accounts");
    const row = (await screen.findByText("guildbank")).closest("tr")!;
    fireEvent.keyDown(row, { key: "Enter", repeat: true });
    expect(launch).not.toHaveBeenCalled();
    fireEvent.keyDown(row, { key: "Enter" });
    expect((await screen.findByRole("alert")).textContent).toContain("MA Client is busy.");
    expect(launch.mock.calls).toEqual([
      [{ kind: "ssoAccount", backend: "Good Guys", account: "guildbank" }, undefined],
    ]);
    fireEvent.keyDown(row, { key: "Enter" });
    expect(await screen.findByText("Login request sent to MA Client.")).toBeTruthy();
    expect(launch).toHaveBeenCalledTimes(2);
  });

  it("keeps local editing and sends only the local username, asking for a server only on request", async () => {
    const { launch } = roster();
    launch.mockRejectedValueOnce("choose-world");
    click("Local Accounts");
    const cell = await screen.findByText("local");
    fireEvent.click(cell);
    expect((screen.getByRole("button", { name: "Edit Account" }) as HTMLButtonElement).disabled).toBe(false);
    expect(launch).not.toHaveBeenCalled();
    fireEvent.doubleClick(cell);
    expect(await screen.findByText("Choose a Project 1999 server")).toBeTruthy();
    const target = { kind: "localAccount", account: "local" };
    expect(launch.mock.calls).toEqual([[target, undefined]]);
    click("Green");
    expect(await screen.findByText("Login request sent to MA Client.")).toBeTruthy();
    expect(launch.mock.calls).toEqual([[target, undefined], [target, "green"]]);
  });

  it("keeps stale SSO data read-only and identifies local characters by alias, name and server", async () => {
    const { launch } = roster(true);
    launch.mockRejectedValueOnce(new Error("choose-world"));
    fireEvent.doubleClick(await screen.findByText("Maple"));
    click("Accounts");
    fireEvent.doubleClick(screen.getByText("guildbank"));
    expect(launch).not.toHaveBeenCalled();
    click("Local Characters");
    fireEvent.doubleClick(screen.getByText("Ash"));
    expect(await screen.findByText("Choose a Project 1999 server")).toBeTruthy();
    click("Cancel");
    expect(launch.mock.calls).toEqual([
      [{ kind: "localCharacter", account: "main", character: "Ash", server: "project1999" }, undefined],
    ]);
  });
});
