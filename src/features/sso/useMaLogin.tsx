import { useEffect, useState } from "react";

import { Button, ModalDialog } from "../../components";
import type { DesktopClient, MaLoginTarget, MaWorld } from "../../ipc/Client";

// Survive tab switches, but require consent again when the proxy restarts.
const accepted = new WeakSet<DesktopClient>();

type LoginState =
  | { step: "idle" | "sending" | "sent" }
  | { step: "warning" | "world"; target: MaLoginTarget }
  | { step: "error"; message: string };

export function useMaLogin(client: DesktopClient, backend: string | undefined, stale: boolean) {
  const [state, setState] = useState<LoginState>({ step: "idle" });
  const reset = () => setState({ step: "idle" });

  useEffect(() => {
    if (state.step !== "sent") return;
    const id = window.setTimeout(reset, 2000);
    return () => window.clearTimeout(id);
  }, [state.step]);

  async function send(target: MaLoginTarget, world?: MaWorld) {
    if ("backend" in target && (stale || !backend || target.backend !== backend)) {
      setState({ step: "error", message: "Reconnect to SSO and choose a row from the current roster." });
      return;
    }
    if (!accepted.has(client)) {
      setState({ step: "warning", target });
      return;
    }
    setState({ step: "sending" });
    try {
      await client.launchMaLogin(target, world);
      setState({ step: "sent" });
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e);
      if (message === "choose-world" && !world) {
        setState({ step: "world", target });
      } else {
        setState({ step: "error", message: message === "choose-world" ? "Server unavailable." : message });
      }
    }
  }

  function activate(target: MaLoginTarget) {
    if (state.step === "idle" || state.step === "error") void send(target);
  }

  function dialog() {
    if (state.step !== "warning" && state.step !== "world") return null;
    const { target } = state;
    const warning = state.step === "warning";
    return (
      <ModalDialog
        open
        title={warning ? "Use MA Client at your own risk" : "Choose a Project 1999 server"}
        onClose={reset}
        footer={
          <>
            <Button variant="secondary" autoFocus onClick={reset}>Cancel</Button>
            {warning ? (
              <Button variant="danger" onClick={() => {
                accepted.add(client);
                void send(target);
              }}>
                Accept risk and log in
              </Button>
            ) : (
              <>
                <Button onClick={() => void send(target, "blue")}>Blue</Button>
                <Button onClick={() => void send(target, "green")}>Green</Button>
              </>
            )}
          </>
        }
      >
        <div className="ma-login-message">
          <p>
            {"character" in target
              ? `Enter the world as ${target.character} on account ${target.account}.`
              : `Open character selection for account ${target.account}.`}
          </p>
          {warning ? (
            <p>
              MA Client is a third-party client. Do not assume it is safe. Using it may result in
              account suspension or a permanent ban. You accept all risk. We are not responsible
              for what happens to your accounts or characters.
            </p>
          ) : null}
        </div>
      </ModalDialog>
    );
  }

  return {
    activate,
    dialog: dialog(),
    error: state.step === "error" ? state.message : null,
    clearError: () => { if (state.step === "error") reset(); },
    feedback: state.step === "sending" ? "Requesting login…" : state.step === "sent" ? "Login request sent to MA Client." : null,
  };
}
