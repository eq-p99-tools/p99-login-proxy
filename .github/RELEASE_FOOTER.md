### Installing and updating

- **Windows** — Extract the ZIP and rename the signed executable to `P99LoginProxy.exe`. Point your shortcut to that filename so it keeps working after updates. If WebView2 is missing, the proxy installs it on first launch. That step needs internet access.
- **Coming from v1?** Back up `proxyconfig.ini`, `local_accounts.csv`, `local_characters.csv` and your old executable before starting v2. Keep these backups private. After moving your API tokens to the system keyring, v2 removes them from the INI. To roll back, quit the proxy, restore your saved files and run the old executable.
