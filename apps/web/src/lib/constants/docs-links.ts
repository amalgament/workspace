import type { ListView } from '@app/constants/list-views';

/**
 * Base URL for the public documentation site, from `VITE_DOCS_ORIGIN`. Unset
 * means there is no docs site, and every docs link is hidden.
 */
const DOCS_ORIGIN: string | undefined =
  import.meta.env.VITE_DOCS_ORIGIN?.replace(/\/+$/, '') || undefined;

/** The docs page at `path`, or undefined when no docs site is configured. */
export function docsUrl(path: string): string | undefined {
  return DOCS_ORIGIN ? `${DOCS_ORIGIN}${path}` : undefined;
}

/**
 * Public documentation page for each list view. Views without an entry have no
 * docs page yet, so callers should render no link for them.
 */
export const LIST_VIEW_DOCS_URL: Partial<Record<ListView, string>> = DOCS_ORIGIN
  ? {
      home: `${DOCS_ORIGIN}/product/home`,
      agents: `${DOCS_ORIGIN}/product/agents`,
      mail: `${DOCS_ORIGIN}/product/email`,
      documents: `${DOCS_ORIGIN}/product/docs`,
      tasks: `${DOCS_ORIGIN}/product/tasks`,
      channels: `${DOCS_ORIGIN}/product/channels`,
      calls: `${DOCS_ORIGIN}/product/calls`,
      companies: `${DOCS_ORIGIN}/product/crm`,
      folders: `${DOCS_ORIGIN}/product/drive`,
      search: `${DOCS_ORIGIN}/product/search`,
    }
  : {};
