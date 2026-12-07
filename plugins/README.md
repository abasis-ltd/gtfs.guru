# GTFS validation for ChatGPT and Claude

Attach a GTFS Schedule ZIP to a chat and send `/gtfs`. The plugin runs gtfs.guru and returns error and warning counts, notice codes and examples from the feed. A chat with code execution and access to the uploaded file is required.

## Installation

- **ChatGPT** – Upload `gtfs-guru-chatgpt.zip` in the workspace admin console under Plugins → Add → Upload plugin, then enable it in the chat. Upload availability depends on workspace permissions. Send `/gtfs` as a message with the feed attached. To select the plugin explicitly, use the composer’s Plugins menu or mention `@gtfs-guru`. [ChatGPT plugin guide](https://help.openai.com/en/articles/20001256-plugins-in-chatgpt)
- **Claude** – Open Customize → Plugins and upload `gtfs-guru-claude.zip`. Enable code execution, attach the feed and select the `gtfs` skill from the slash menu. Cowork and Claude Code also expose the qualified command `/gtfs-guru:gtfs`. [Claude plugin guide](https://support.claude.com/en/articles/13837440-use-plugins-in-claude)

The skill runs the gtfs.guru MCP server inside the client's execution environment and calls `validate_gtfs` over stdio. The server can read a temporary directory containing the selected attachment and runs with URL fetching disabled. The chat provider still receives the upload. The package includes the v1.1.2 Linux x86-64 and arm64 engines. The runner needs Python 3.8+. Other platforms also need an installed `gtfs-guru-mcp` on PATH. Ask for a thorough check to enable the additional validation rules in the packaged engine.

## Building the ZIPs

From the repository root, run the following command with Python 3.8+.

```sh
python3 plugins/package.py
```

This writes both installable ZIPs to `output/chat-plugins/`. The builder verifies the SHA-256 digests of the pinned MCP release archives before packaging. Use `--assets-dir PATH` for an offline build with previously downloaded archives. [Pinned release](https://github.com/abasis-ltd/gtfs.guru/releases/tag/v1.1.2)

To exercise the packaged skill against the repository fixtures, run the smoke test in a supported Linux environment or with the MCP executable on PATH.

```sh
python3 plugins/smoke_test.py output/chat-plugins/*.zip
```
