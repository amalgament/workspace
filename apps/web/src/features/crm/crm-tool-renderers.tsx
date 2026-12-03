import { BaseTool } from '@core/component/AI/component/tool/BaseTool';
import { Tool } from '@core/component/AI/component/tool/Tool';
import { createToolRenderer } from '@core/component/AI/component/tool/ToolRenderer';
import { ItemPreview } from '@core/component/ItemPreview';
import Buildings from '@icon/system/regular/buildings.svg';
import User from '@icon/system/regular/user.svg';
import UserPlus from '@icon/system/regular/user-plus.svg';
import Users from '@icon/system/regular/users.svg';
import { createSignal, For, Show, Suspense } from 'solid-js';
import {
  GetCompanyToolResponse,
  ListCompaniesToolResponse,
  pluralize,
} from './components/tool-companies';

const listCompaniesHandler = createToolRenderer({
  name: 'ListCompanies',
  render: (ctx) => {
    const companies = () => ctx.response?.data.companies ?? [];
    const statusText = () => {
      if (!ctx.response) return undefined;
      if (companies().length === 0) return 'No results';
      return pluralize(companies().length, 'company', 'companies');
    };

    return (
      <BaseTool
        icon={Buildings}
        renderContext={ctx.renderContext}
        type="call"
        response={
          ctx.response ? (
            <ListCompaniesToolResponse {...ctx.response.data} />
          ) : undefined
        }
      >
        <div class="flex min-w-0 flex-1 items-center justify-between gap-3 overflow-hidden">
          <span class="min-w-0 truncate">
            List CRM companies
            <Show when={ctx.tool.data.search}>
              {(search) => <> matching "{search()}"</>}
            </Show>
            <Show when={ctx.tool.data.stage}>
              {(stage) => <> in stage {stage()}</>}
            </Show>
          </span>
          <Show when={statusText()}>
            {(text) => (
              <span class="shrink-0 whitespace-nowrap text-xs text-ink-extra-muted">
                {text()}
              </span>
            )}
          </Show>
        </div>
      </BaseTool>
    );
  },
});

const getCompanyHandler = createToolRenderer({
  name: 'GetCompany',
  render: (ctx) => {
    const statusText = () => {
      if (!ctx.response) return undefined;
      const data = ctx.response.data;
      return data.stage?.label ?? data.domains[0];
    };

    return (
      <BaseTool
        icon={Buildings}
        renderContext={ctx.renderContext}
        type="call"
        response={
          ctx.response ? (
            <GetCompanyToolResponse {...ctx.response.data} />
          ) : undefined
        }
      >
        <div class="flex min-w-0 flex-1 items-center justify-between gap-3 overflow-hidden">
          <span class="min-w-0 truncate">
            Read CRM company
            <Show when={ctx.response?.data.name}>
              {(name) => <> {name()}</>}
            </Show>
          </span>
          <Show when={statusText()}>
            {(text) => (
              <span class="shrink-0 whitespace-nowrap text-xs text-ink-extra-muted">
                {text()}
              </span>
            )}
          </Show>
        </div>
      </BaseTool>
    );
  },
});

function CompanyPreview(props: { companyId: string }) {
  return (
    <Suspense>
      <ItemPreview
        class="inline-flex align-middle ring-0"
        id={props.companyId}
        type="crm_company"
      />
    </Suspense>
  );
}

const createCompanyHandler = createToolRenderer({
  name: 'CreateCompany',
  render: (ctx) => (
    <BaseTool icon={Buildings} renderContext={ctx.renderContext} type="call">
      <div class="min-w-0 flex-1">
        <Show
          when={ctx.response?.data.companyId}
          fallback={
            <>
              Add CRM company <span class="text-ink">{ctx.tool.data.name}</span>
              <Show when={ctx.tool.data.domain}>
                {(domain) => <> ({domain()})</>}
              </Show>
            </>
          }
        >
          {(companyId) => (
            <>
              Added CRM company <CompanyPreview companyId={companyId()} />
            </>
          )}
        </Show>
      </div>
    </BaseTool>
  ),
});

const createContactHandler = createToolRenderer({
  name: 'CreateContact',
  render: (ctx) => (
    <BaseTool icon={UserPlus} renderContext={ctx.renderContext} type="call">
      <div class="min-w-0 flex-1">
        {ctx.response ? 'Added' : 'Add'} contact{' '}
        <span class="text-ink">{ctx.tool.data.name}</span>
        <Show when={ctx.tool.data.email}>{(email) => <> ({email()})</>}</Show>
        <Show when={ctx.tool.data.companyId}>
          {(companyId) => (
            <>
              {' '}
              to <CompanyPreview companyId={companyId()} />
            </>
          )}
        </Show>
      </div>
    </BaseTool>
  ),
});

function contactLabel(contact: {
  name?: string | null;
  email?: string | null;
}) {
  if (contact.name && contact.email)
    return `${contact.name} (${contact.email})`;
  return contact.name ?? contact.email ?? '';
}

const getContactHandler = createToolRenderer({
  name: 'GetContact',
  render: (ctx) => (
    <BaseTool icon={User} renderContext={ctx.renderContext} type="call">
      <div class="min-w-0 flex-1 truncate">
        Read CRM contact{' '}
        <span class="text-ink">
          {ctx.response
            ? contactLabel(ctx.response.data)
            : (ctx.tool.data.email ?? '')}
        </span>
      </div>
    </BaseTool>
  ),
});

const searchContactsHandler = createToolRenderer({
  name: 'SearchContacts',
  render: (ctx) => {
    const [expanded, setExpanded] = createSignal(false);
    const contacts = () => ctx.response?.data.contacts ?? [];
    const statusText = () => {
      if (!ctx.response) return undefined;
      if (contacts().length === 0) return 'No results';
      return pluralize(contacts().length, 'contact', 'contacts');
    };

    return (
      <BaseTool
        icon={Users}
        renderContext={ctx.renderContext}
        type="call"
        response={
          expanded() && contacts().length > 0 ? (
            <Tool.List>
              <For each={contacts()}>
                {(contact) => (
                  <Tool.ListItem>
                    <span class="text-ink">{contactLabel(contact)}</span>
                  </Tool.ListItem>
                )}
              </For>
            </Tool.List>
          ) : undefined
        }
      >
        <div class="flex min-w-0 flex-1 items-center justify-between gap-3 overflow-hidden">
          <span class="min-w-0 truncate">
            <Show when={ctx.tool.data.query} fallback="List CRM contacts">
              {(query) => <>Search CRM contacts for "{query()}"</>}
            </Show>
          </span>
          <Tool.ResultToggle
            expanded={expanded()}
            onToggle={() => setExpanded((open) => !open)}
            showToggle={contacts().length > 0}
            status={statusText()}
          />
        </div>
      </BaseTool>
    );
  },
});

const editContactHandler = createToolRenderer({
  name: 'EditContact',
  render: (ctx) => {
    const change = () => {
      const hidden = ctx.tool.data.hidden;
      const renamed = ctx.tool.data.name != null;
      if (hidden == null) return ctx.response ? 'Renamed' : 'Rename';
      const verb = hidden
        ? ctx.response
          ? 'Hid'
          : 'Hide'
        : ctx.response
          ? 'Showed'
          : 'Show';
      return renamed ? `${verb} and renamed` : verb;
    };
    return (
      <BaseTool icon={User} renderContext={ctx.renderContext} type="call">
        <div class="min-w-0 flex-1 truncate">
          {change()} CRM contact{' '}
          <span class="text-ink">
            {ctx.response
              ? contactLabel(ctx.response.data)
              : (ctx.tool.data.name ?? '')}
          </span>
        </div>
      </BaseTool>
    );
  },
});

export {
  createCompanyHandler,
  createContactHandler,
  editContactHandler,
  getCompanyHandler,
  getContactHandler,
  listCompaniesHandler,
  searchContactsHandler,
};
