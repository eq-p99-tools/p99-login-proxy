import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import { AppProviders } from "../../app/AppProviders";
import { MockClient } from "../../ipc/MockClient";
import type { LogSnapshot } from "../../ipc/Client";
import { LogsPanel } from "./LogsPanel";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

/** Full at two lines: a new line pushes out the oldest. */
class FullLog extends MockClient {
  first = 1;

  async getRecentLogs(): Promise<LogSnapshot> {
    const lines = [this.first, this.first + 1].map((n) => ({
      timestamp: `2026-07-13 20:00:0${n}`,
      level: "INFO",
      target: "mock",
      message: `line ${n}`,
    }));
    return { lines, file_path: null };
  }
}

it("follows new lines in a full log and stays put without any", async () => {
  vi.useFakeTimers();
  const client = new FullLog();
  const poll = () => act(() => vi.advanceTimersByTimeAsync(1500));
  render(
    <AppProviders client={client}>
      <LogsPanel />
    </AppProviders>,
  );
  await poll();
  const log = screen.getByRole("log");
  Object.defineProperty(log, "scrollHeight", { value: 500 });

  client.first = 2;
  await poll();
  expect(screen.getByText("line 3")).toBeTruthy();
  expect(log.scrollTop).toBe(500);

  log.scrollTop = 100;
  await poll();
  expect(log.scrollTop).toBe(100);
});
