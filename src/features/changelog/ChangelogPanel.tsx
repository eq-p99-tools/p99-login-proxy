import { useEffect, useState, type MouseEvent } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";

import { ErrorAlert, GroupBox } from "../../components";
import { useDesktopClient } from "../../app/AppProviders";

/** Without this, the page a link leads to would replace the app. */
function openLinkInBrowser(event: MouseEvent) {
  const link = (event.target as Element).closest("a");
  if (!link) return;
  event.preventDefault();
  void openUrl(link.href);
}

export function ChangelogPanel() {
  const client = useDesktopClient();
  const [html, setHtml] = useState<string>("Loading…");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    void client
      .fetchGithubChangelog()
      .then(setHtml)
      .catch(async () => {
        try {
          setHtml(await client.getChangelog());
        } catch (e) {
          setError(String(e));
        }
      });
  }, [client]);

  return (
    <section className="panel changelog-panel">
      <GroupBox title="Version History">
        <div
          className="changelog-view"
          onClick={openLinkInBrowser}
          dangerouslySetInnerHTML={{ __html: html }}
        />
      </GroupBox>
      {error ? <ErrorAlert message={error} /> : null}
    </section>
  );
}
