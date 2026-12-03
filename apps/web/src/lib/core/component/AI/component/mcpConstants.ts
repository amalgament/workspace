import { brand, configuredAppOrigin } from '@core/constant/brand';

/** The hosted MCP server: `VITE_MCP_SERVER_URL`, else `/mcp` on the app origin. */
export const MACRO_MCP_URL: string =
  import.meta.env.VITE_MCP_SERVER_URL || `${configuredAppOrigin()}/mcp`;

/** The server name agents register the MCP server under. */
const MCP_SERVER_NAME = brand()
  .name.toLowerCase()
  .replace(/[^a-z0-9-]+/g, '-');

export const MACRO_MCP_CONFIG = JSON.stringify(
  {
    mcpServers: {
      [MCP_SERVER_NAME]: {
        type: 'http',
        url: MACRO_MCP_URL,
      },
    },
  },
  null,
  2
);

export const CLI_COMMANDS = [
  {
    key: 'claude-cli',
    label: 'Claude Code',
    command: `claude mcp add --transport http ${MCP_SERVER_NAME} ${MACRO_MCP_URL}`,
  },
  {
    key: 'codex-cli',
    label: 'Codex CLI',
    command: `codex mcp add ${MCP_SERVER_NAME} --url ${MACRO_MCP_URL}`,
  },
] as const;

export const WEB_CLIENTS = [
  {
    key: 'claude-web',
    label: 'Claude.ai',
    hint: 'Settings → Connectors → Add custom connector',
  },
  {
    key: 'chatgpt-web',
    label: 'ChatGPT',
    hint: 'Settings → Apps → Advanced settings → enable Developer mode, then Create App',
  },
] as const;
