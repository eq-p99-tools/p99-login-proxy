import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { AppProviders } from "../../app/AppProviders";
import { SsoPanel } from "./SsoPanel";
import { MockClient } from "../../ipc/MockClient";

afterEach(() => cleanup());

describe("SsoPanel", () => {
  it("handles null account_tree without crashing", async () => {
    const client = new MockClient();
    client.setMockAccounts({ account_tree: null as unknown as Record<string, unknown>, account_count: 0 });
    render(
      <AppProviders client={client}>
        <SsoPanel />
      </AppProviders>,
    );
    expect(await screen.findByText(/SSO Accounts:/i)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Characters" })).toBeTruthy();
  });

  it("shows search on accounts subtab", async () => {
    const client = new MockClient();
    render(
      <AppProviders client={client}>
        <SsoPanel />
      </AppProviders>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Accounts" }));
    expect(await screen.findByPlaceholderText("Type to filter...")).toBeTruthy();
  });

  it("sorts SSO accounts by every displayed column", async () => {
    const client = new MockClient();
    client.setMockAccounts({
      account_tree: {
        zeta: { aliases: ["Second"], tags: ["Alpha"], group_roles: ["Member"] },
        alpha: { aliases: ["First"], tags: ["Zulu"], group_roles: ["Officer"] },
      },
      account_count: 2,
    });
    render(
      <AppProviders client={client}>
        <SsoPanel />
      </AppProviders>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Accounts" }));
    const table = await screen.findByRole("table");
    const accountRows = () => within(table).getAllByRole("row").slice(1);

    expect(accountRows()[0].textContent).toContain("alpha");
    fireEvent.click(within(table).getByRole("button", { name: "Tags" }));
    expect(accountRows()[0].textContent).toContain("zeta");
    fireEvent.click(within(table).getByRole("button", { name: /Tags/ }));
    expect(accountRows()[0].textContent).toContain("alpha");

    for (const header of ["Account Name", "Aliases", "Access Roles"]) {
      expect(within(table).getByRole("button", { name: new RegExp(header) })).toBeTruthy();
    }
  });

  it("shows integer levels as integers and fractional levels to two decimals", async () => {
    const client = new MockClient();
    client.setMockAccounts({
      account_tree: {
        main: {
          characters: {
            Int: { class: "Cleric", level: 60 },
            Frac: { class: "Wizard", level: 60.5 },
          },
        },
      },
      account_count: 1,
    });
    render(
      <AppProviders client={client}>
        <SsoPanel />
      </AppProviders>,
    );
    const table = await screen.findByRole("table");
    expect(within(table).getByText("60")).toBeTruthy();
    expect(within(table).getByText("60.50")).toBeTruthy();
    expect(within(table).queryByText("60.00")).toBeNull();
  });

  it("shows and searches SSO character names on the aliases and tags subtabs", async () => {
    const client = new MockClient();
    client.setMockAccounts({
      account_tree: {
        main: { aliases: ["Bank"], tags: ["raid"], characters: { Zed: {}, Abe: {} } },
        alt: { aliases: ["Port"], tags: ["raid"], characters: { Cleo: {} } },
      },
      account_count: 2,
    });
    render(
      <AppProviders client={client}>
        <SsoPanel />
      </AppProviders>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Aliases" }));
    const aliasTable = await screen.findByRole("table");
    expect(within(aliasTable).getByRole("button", { name: "Characters" })).toBeTruthy();
    const search = screen.getByPlaceholderText("Type to filter...");
    fireEvent.change(search, { target: { value: "cleo" } });
    const aliasRows = within(aliasTable).getAllByRole("row").slice(1);
    expect(aliasRows).toHaveLength(1);
    expect(aliasRows[0].textContent).toContain("Port");

    fireEvent.click(screen.getByRole("button", { name: "Tags" }));
    const tagTable = await screen.findByRole("table");
    const tagCell = within(tagTable).getByText("alt (Cleo); main (Abe, Zed)");
    expect(tagCell).toBeTruthy();
  });

  it("flags cached SSO data as stale, but not on the local subtabs", async () => {
    const client = new MockClient();
    client.setMockAccounts({
      account_tree: { alpha: { aliases: [], tags: [] } },
      account_count: 1,
      stale: true,
    });
    render(
      <AppProviders client={client}>
        <SsoPanel />
      </AppProviders>,
    );

    expect(await screen.findByText(/Not connected to the SSO service/i)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Local Accounts" }));
    expect(screen.queryByText(/Not connected to the SSO service/i)).toBeNull();
  });

  it("omits the stale notice while connected", async () => {
    const client = new MockClient();
    client.setMockAccounts({
      account_tree: { alpha: { aliases: [], tags: [] } },
      account_count: 1,
    });
    render(
      <AppProviders client={client}>
        <SsoPanel />
      </AppProviders>,
    );

    expect(await screen.findByText(/SSO Accounts:/i)).toBeTruthy();
    expect(screen.queryByText(/Not connected to the SSO service/i)).toBeNull();
  });

  it("shows local account CRUD buttons on local accounts subtab", async () => {
    const client = new MockClient();
    render(
      <AppProviders client={client}>
        <SsoPanel />
      </AppProviders>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Local Accounts" }));
    expect(await screen.findByRole("button", { name: "Add Account" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Edit Account" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Delete Account" })).toBeTruthy();
  });

  it("preserves accounts hidden by the search when saving", async () => {
    const client = new MockClient();
    client.setMockLocalData({
      accounts: [
        { alias: "alpha", username: "alpha", password: "one" },
        { alias: "beta", username: "beta", password: "two" },
      ],
      characters: [],
    });
    const save = vi.spyOn(client, "saveLocalData");
    render(
      <AppProviders client={client}>
        <SsoPanel />
      </AppProviders>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Local Accounts" }));
    const search = await screen.findByPlaceholderText("Type to filter...");
    fireEvent.change(search, { target: { value: "alpha" } });
    expect(screen.queryByText("beta")).toBeNull();

    fireEvent.click(screen.getByText("alpha").closest("tr")!);
    fireEvent.click(screen.getByRole("button", { name: "Edit Account" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(save).toHaveBeenCalled());
    const savedNames = save.mock.calls[0][0].map((account) => account.name).sort();
    expect(savedNames).toEqual(["alpha", "beta"]);
  });

  it("does not replace an account when one with the same name is added", async () => {
    const client = new MockClient();
    client.setMockLocalData({
      accounts: [{ alias: "alpha", username: "Alpha", password: "one" }],
      characters: [],
    });
    const save = vi.spyOn(client, "saveLocalData");
    render(
      <AppProviders client={client}>
        <SsoPanel />
      </AppProviders>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Local Accounts" }));
    await screen.findByText("Alpha");
    expect(screen.queryByText("alpha")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Add Account" }));
    fireEvent.change(screen.getByPlaceholderText("myaccount1"), { target: { value: "alpha" } });
    fireEvent.change(screen.getByPlaceholderText("myPassword1"), { target: { value: "two" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect(await screen.findByText(/Account "alpha" already exists/)).toBeTruthy();
    expect(save).not.toHaveBeenCalled();
  });
});
