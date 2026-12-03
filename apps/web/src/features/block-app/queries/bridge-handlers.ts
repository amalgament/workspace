/**
 * The bridge's production handlers. Each one calls a workspace API as the
 * signed-in viewer, so the server's own access checks decide what an app may
 * read or change; nothing here widens them. Row reads and writes and named
 * queries go through the app's own `/apps/{id}` routes, where the server
 * holds them to the app's manifest, the viewer's consent and a per-viewer
 * per-app limit; the bridge has already held every call to the manifest.
 * Answers are plain data: no token, signed URL or other secret ever reaches
 * the app. A workspace image reaches it as a Blob the host fetched as the
 * viewer; a created document's answer is its workspace link, which opens
 * only for people with access.
 */
import { QUERY_FILTERS_BASE } from '@app/features/next-soup/filters/query-filters';
import { toast } from '@core/component/Toast/Toast';
import { createMarkdownFile, createTask } from '@core/util/create';
import type { DateValue } from '@core/util/date';
import { isCrmCompanyEntity, isTaskEntity } from '@entity';
import type { SoupItemsQueryFilters } from '@queries/soup/items';
import { mapApiSoupItemToEntity } from '@queries/soup/transform-utils';
import type { AppsError } from '@service-storage/apps';
import { storageServiceClient } from '@service-storage/client';
import { fetchCrmContacts } from '@service-storage/crm-contacts';
import { fetchPresignedBlobWithProgress } from '@service-storage/util/fetchPresigned';
import { type BridgeHandlers, BridgeRefusal } from '../core/bridge';
import type { HostPrompts } from '../core/host-prompts';
import { type Cells, MAX_CRM_LIMIT, MAX_FILE_BYTES } from '../core/protocol';
import { copyText, printSnapshot, saveBlob } from './deliverables';

function iso(value: DateValue | null | undefined): string | null {
  if (value === null || value === undefined) return null;
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? null : date.toISOString();
}

/**
 * An `/apps` failure as the app sees it: the server's message when it
 * refused the call, and nothing else when it failed.
 */
function refusal(errors: AppsError[], unavailable: string): Error {
  const [error] = errors;
  if (error?.refusal && error.refusal !== 'internal')
    return new BridgeRefusal(error.message);
  return new Error(unavailable);
}

async function soupEntities(
  filters: Partial<SoupItemsQueryFilters>,
  limit: number
) {
  const page = await storageServiceClient.getSoupItems({
    params: { cursor: null },
    body: {
      ...QUERY_FILTERS_BASE,
      ...filters,
      limit,
      sort_method: 'updated_at',
    },
  });
  if (page.isErr()) throw new Error('listing unavailable');
  return page.value.items.map(mapApiSoupItemToEntity);
}

const cellWrites = (cells: Cells) =>
  cells.map(({ column, value }) => ({ column, value }));

/** What the host needs to act for an app outside its frame. */
export type HostActions = {
  /** Where the person agrees to a save or a print. */
  prompts: HostPrompts;
  /** The running version's declared image hosts, for printing. */
  imageHosts: () => readonly string[];
};

const NOT_HERE = 'This is not available here.';

/** The workspace link to a document; it opens only for people with access. */
export function documentLink(documentId: string): string {
  return `${window.location.origin}/app/md/${documentId}`;
}

/** Handlers for one app, as the viewer. */
export function productionHandlers(
  appId: string,
  host?: HostActions
): BridgeHandlers {
  const authorize = async (
    capability:
      | 'listTasks'
      | 'createTask'
      | 'listContacts'
      | 'listCompanies'
      | 'createDocument'
  ) => {
    const result = await storageServiceClient.apps.authorizeBridge({
      id: appId,
      capability,
    });
    if (result.isErr()) throw refusal(result.error, 'app access unavailable');
  };
  return {
    async runQuery({ name }) {
      const result = await storageServiceClient.apps.runQuery({
        id: appId,
        name,
      });
      if (result.isErr()) throw refusal(result.error, 'query unavailable');
      return result.value;
    },
    async readRows({ databaseId, sql }) {
      const result = await storageServiceClient.apps.readRows({
        id: appId,
        request: { databaseId, sql },
      });
      if (result.isErr()) throw refusal(result.error, 'rows unavailable');
      return result.value;
    },
    async addRow({ databaseId, tableId, cells }) {
      const result = await storageServiceClient.apps.addRow({
        id: appId,
        request: { databaseId, tableId, cells: cellWrites(cells) },
      });
      if (result.isErr())
        throw refusal(result.error, 'The row could not be saved.');
      return { rowId: result.value.rowId ?? null };
    },
    async updateRow({ databaseId, tableId, rowId, cells }) {
      const result = await storageServiceClient.apps.updateRow({
        id: appId,
        request: { databaseId, tableId, rowId, cells: cellWrites(cells) },
      });
      if (result.isErr())
        throw refusal(result.error, 'The row could not be saved.');
      return {};
    },
    async listTasks({ limit }) {
      await authorize('listTasks');
      const entities = await soupEntities(
        { document_filters: { sub_types: ['task'] } },
        limit
      );
      return entities.filter(isTaskEntity).map((task) => ({
        id: task.id,
        title: task.name,
        updatedAt: iso(task.updatedAt),
      }));
    },
    async createTask({ title }) {
      await authorize('createTask');
      const id = await createTask({ title });
      if (!id) throw new BridgeRefusal('The task could not be created.');
      return { id };
    },
    async listContacts({ limit, query }) {
      await authorize('listContacts');
      const { contacts } = await fetchCrmContacts({
        limit,
        search: query ?? undefined,
      });
      return contacts.slice(0, limit).map((contact) => ({
        id: contact.id,
        name: contact.crmContactName ?? contact.contactEmail,
        email: contact.contactEmail,
      }));
    },
    async listCompanies({ limit, query }) {
      await authorize('listCompanies');
      // A search reads the team's companies (the most recent page, as the
      // ListCompanies tool does) and keeps the names or domains that match.
      const entities = await soupEntities(
        { crm_company_filters: { hidden: false } },
        query ? MAX_CRM_LIMIT : limit
      );
      const companies = entities.filter(isCrmCompanyEntity);
      const needle = query?.toLowerCase();
      const matching = needle
        ? companies.filter(
            (company) =>
              company.name.toLowerCase().includes(needle) ||
              company.domains.some(({ domain }) =>
                domain.toLowerCase().includes(needle)
              )
          )
        : companies;
      return matching.slice(0, limit).map((company) => ({
        id: company.id,
        name: company.name,
        domain: company.domains[0]?.domain ?? null,
      }));
    },
    async me() {
      // The server says who is signed in; the page never names the viewer.
      const result = await storageServiceClient.apps.me({ id: appId });
      if (result.isErr()) throw refusal(result.error, 'unavailable');
      return {
        userId: result.value.userId,
        email: result.value.email,
        name: result.value.name ?? null,
      };
    },
    async runAction({ name, input }) {
      const result = await storageServiceClient.apps.runAction({
        id: appId,
        name,
        input,
      });
      if (result.isErr())
        throw refusal(result.error, 'The action could not be run.');
      return {
        action: result.value.action,
        rowId: result.value.rowId ?? null,
        changedRowId: result.value.changedRowId ?? null,
        taskId: result.value.taskId ?? null,
      };
    },
    async toast({ message, kind }) {
      if (kind === 'error') toast.failure(message);
      else toast.success(message);
      return null;
    },
    async showFile({ fileId }) {
      const allowed = await storageServiceClient.apps.authorizeFile({
        id: appId,
        fileId,
      });
      if (allowed.isErr()) throw refusal(allowed.error, 'file unavailable');
      // As the viewer: their own access to the file decides.
      const location = await storageServiceClient.getDocumentLocation({
        documentId: fileId,
      });
      if (location.isErr() || location.value.data.type !== 'presignedUrl')
        throw new BridgeRefusal('This file could not be opened.');
      const blob = await fetchPresignedBlobWithProgress(
        location.value.data.presignedUrl,
        () => {},
        undefined,
        MAX_FILE_BYTES
      ).catch(() => null);
      if (!blob || blob.isErr())
        throw new BridgeRefusal('This file could not be opened.');
      if (!blob.value.type.toLowerCase().startsWith('image/'))
        throw new BridgeRefusal('This file is not an image.');
      return blob.value;
    },
    async download({ name, data }) {
      if (!host) throw new BridgeRefusal(NOT_HERE);
      const allowed = await host.prompts.ask({
        kind: 'download',
        name,
        bytes: data.size,
      });
      if (!allowed) throw new BridgeRefusal('The file was not saved.');
      saveBlob(name, data);
      return null;
    },
    async print({ title, html, css }) {
      if (!host) throw new BridgeRefusal(NOT_HERE);
      const allowed = await host.prompts.ask({ kind: 'print', title });
      if (!allowed) throw new BridgeRefusal('Printing was cancelled.');
      await printSnapshot({ title, html, css }, host.imageHosts());
      return null;
    },
    async createDocument({ title, markdown }) {
      await authorize('createDocument');
      const documentId = await createMarkdownFile({
        title,
        content: markdown,
        source: 'app',
      });
      if (!documentId)
        throw new BridgeRefusal('The document could not be created.');
      return { documentId, url: documentLink(documentId) };
    },
    async copyText({ text }) {
      await copyText(text);
      toast.success('Copied');
      return null;
    },
  };
}
