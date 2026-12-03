import Plug from '@phosphor-icons/core/regular/plug.svg';
import { BaseTool } from './BaseTool';
import { createToolRenderer } from './ToolRenderer';

export const shareMcpServerHandler = createToolRenderer({
  name: 'ShareMcpServer',
  render: (ctx) => (
    <BaseTool icon={Plug} renderContext={ctx.renderContext} type="call">
      <span>{ctx.response ? 'Shared MCP server' : 'Share MCP server'}</span>
    </BaseTool>
  ),
});

export const unshareMcpServerHandler = createToolRenderer({
  name: 'UnshareMcpServer',
  render: (ctx) => (
    <BaseTool icon={Plug} renderContext={ctx.renderContext} type="call">
      <span>
        {ctx.response
          ? 'Stopped sharing MCP server'
          : 'Stop sharing MCP server'}
      </span>
    </BaseTool>
  ),
});
