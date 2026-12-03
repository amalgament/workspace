/**
 * The query key of a webhook set-up link, `/app/database/<id>?webhooks=<tableId>`,
 * which the AI's CreateDatabaseWebhook tool hands out: it opens that table's
 * Webhooks window, where the person creates the URL the AI never sees.
 */
export const WEBHOOKS_SEARCH_PARAM = 'webhooks';
