import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";

import { AppProviders } from "../../app/AppProviders";
import { MockClient } from "../../ipc/MockClient";
import type { EqSettingsView } from "../../ipc/schemas";
import { AdvancedPanel } from "./AdvancedPanel";

afterEach(cleanup);

/** Takes the folder, but cannot switch on its log. */
class ReadOnlyFolder extends MockClient {
  async browseEqExecutable(): Promise<string | null> {
    return "D:\\EverQuest";
  }

  async setEqDirectory(path: string): Promise<EqSettingsView> {
    await super.setEqDirectory(path);
    throw new Error("Could not enable Log=TRUE");
  }
}

it("shows the new folder even if its log could not be switched on", async () => {
  render(
    <AppProviders client={new ReadOnlyFolder()}>
      <AdvancedPanel />
    </AppProviders>,
  );
  fireEvent.click(screen.getByRole("button", { name: "Browse…" }));
  expect(await screen.findByText("Could not enable Log=TRUE")).toBeTruthy();
  expect(screen.getByText("D:\\EverQuest")).toBeTruthy();
});
