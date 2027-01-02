import { useEffect, useState } from "react";

import { Button, ModalDialog } from "../../components";
import type { DesktopClient, MaLoginTarget, MaWorld } from "../../ipc/Client";

type LoginState =
  | { step: "unavailable" | "idle" | "sending" | "sent" }
  | { step: "world"; target: MaLoginTarget }
  | { step: "error"; message: string };

export function useMaLogin(client: DesktopClient, backend: string | undefined, stale: boolean) {
  const [state, setState] = useState<LoginState>({ step: "unavailable" });
  const reset = () => setState({ step: "idle" });

  // Keep launcher disk access independent of roster refreshes and local editing.
  useEffect(() => {
    let stopped = false;
    let checking = false;
    const refresh = async () => {
      if (checking) return;
      checking = true;
      const found = await client.maClientAvailable().catch(() => false);
      checking = false;
      if (stopped) return;
      setState((current) => {
        if (found === (current.step !== "unavailable")) return current;
        return { step: found ? "idle" : "unavailable" };
      });
    };
    void refresh();
    const id = window.setInterval(refresh, 5000);
    window.addEventListener("focus", refresh);
    return () => {
      stopped = true;
      window.clearInterval(id);
      window.removeEventListener("focus", refresh);
    };
  }, [client]);

  useEffect(() => {
    if (state.step !== "sent") return;
    const id = window.setTimeout(reset, 3000);
    return () => window.clearTimeout(id);
  }, [state.step]);

  async function send(target: MaLoginTarget, world?: MaWorld) {
    if ("backend" in target && (stale || !backend || target.backend !== backend)) {
      setState({ step: "error", message: "Reconnect to SSO and choose a row from the current roster." });
      return;
    }
    setState({ step: "sending" });
    const finish = (next: LoginState) =>
      setState((current) => current.step === "sending" ? next : current);
    try {
      await client.launchMaLogin(target, world);
      finish({ step: "sent" });
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e);
      if (message === "ma-unavailable") {
        finish({ step: "unavailable" });
      } else if (message === "choose-world" && !world) {
        finish({ step: "world", target });
      } else {
        finish({ step: "error", message: message === "choose-world" ? "Server unavailable." : message });
      }
    }
  }

  function activate(target: MaLoginTarget) {
    if (state.step === "idle" || state.step === "error") void send(target);
  }

  function dialog() {
    if (state.step !== "world") return null;
    const { target } = state;
    return (
      <ModalDialog
        open
        title="Choose a Project 1999 server"
        onClose={reset}
        footer={
          <>
            <Button variant="secondary" autoFocus onClick={reset}>Cancel</Button>
            <Button onClick={() => void send(target, "blue")}>Blue</Button>
            <Button onClick={() => void send(target, "green")}>Green</Button>
          </>
        }
      >
        <div className="ma-login-message">
          <p>
            {"character" in target
              ? `Enter the world as ${target.character} on account ${target.account}.`
              : `Open character selection for account ${target.account}.`}
          </p>
        </div>
      </ModalDialog>
    );
  }

  return {
    available: state.step !== "unavailable",
    activate,
    dialog: dialog(),
    error: state.step === "error" ? state.message : null,
    clearError: () => { if (state.step === "error") reset(); },
    feedback: state.step === "sending" ? "Requesting login…" : state.step === "sent" ? "Login request sent to MA Client." : null,
  };
}
