import Tag from '@icon/system/regular/tag.svg';
import { BaseTool } from './BaseTool';
import { createToolRenderer } from './ToolRenderer';

const handler = createToolRenderer({
  name: 'CreatePropertyDefinition',
  render: (ctx) => (
    <BaseTool icon={Tag} renderContext={ctx.renderContext} type="call">
      <div class="flex min-w-0 flex-1 items-center gap-1.5">
        <span class="shrink-0">
          {ctx.response ? 'Created property' : 'Create property'}
        </span>
        <span class="truncate text-ink">
          {ctx.response?.data.name ?? ctx.tool.data.name}
        </span>
      </div>
    </BaseTool>
  ),
});

export const createPropertyDefinitionHandler = handler;
