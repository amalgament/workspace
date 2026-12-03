import Newspaper from '@icon/system/regular/newspaper.svg';
import { BaseTool } from './BaseTool';
import { createToolRenderer } from './ToolRenderer';

/** The model reading on through a tool result too long to read at once. */
const handler = createToolRenderer({
  name: 'ReadToolResult',
  render: (ctx) => (
    <BaseTool icon={Newspaper} renderContext={ctx.renderContext} type="call">
      <span class="min-w-0 truncate">
        {ctx.response ? 'Read more of a result' : 'Reading more of a result'}
      </span>
    </BaseTool>
  ),
});

export const readToolResultHandler = handler;
