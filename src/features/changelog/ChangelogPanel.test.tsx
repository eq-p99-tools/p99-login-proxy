import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { afterEach, expect, it, vi } from "vitest";

import { AppProviders } from "../../app/AppProviders";
import { MockClient } from "../../ipc/MockClient";
import { ChangelogPanel } from "./ChangelogPanel";

vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));

afterEach(() => cleanup());

it("opens links in the browser and not in the app", async () => {
  const client = new MockClient();
  client.fetchGithubChangelog = async () =>
    '<p>See <a href="https://example.com/notes"><b>all changes</b></a>.</p>';
  render(
    <AppProviders client={client}>
      <ChangelogPanel />
    </AppProviders>,
  );

  const followed = fireEvent.click(await screen.findByText("all changes"));

  expect(followed).toBe(false);
  expect(openUrl).toHaveBeenCalledWith("https://example.com/notes");
});
