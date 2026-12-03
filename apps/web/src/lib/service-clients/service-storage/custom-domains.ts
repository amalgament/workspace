/**
 * The `/domains` routes of `crates/customer_domains`, mounted by the document
 * storage service: hostnames a team connects so its published apps are served
 * at `https://<host>/a/<slug>`. Team owners and admins only; the server
 * enforces it. Written by hand until the routes are in the service's OpenAPI
 * document.
 */
import { SERVER_HOSTS } from '@core/constant/servers';
import { fetchWithToken } from '@core/util/fetchWithToken';
import type { ObjectLike } from '@core/util/result';
import { errAsync, okAsync, ResultAsync } from 'neverthrow';
import { z } from 'zod';
import { type CodedError, codedErrorResponse } from './coded-errors';

/** The codes the domain routes answer with, beside a message. */
export const domainErrorCodes = [
  'disabled',
  'forbidden',
  'invalid',
  'not_allowed',
  'taken',
  'too_many',
  'not_connected',
  'not_ready',
  'internal',
] as const;
export type DomainErrorCode = (typeof domainErrorCodes)[number];

export type DomainError = CodedError<DomainErrorCode>;

const domainRecord = z.object({
  kind: z.enum(['CNAME', 'TXT']),
  name: z.string(),
  value: z.string(),
});

const domainView = z.object({
  hostname: z.string(),
  state: z.enum(['pending', 'active']),
  primary: z.boolean(),
  ready: z.boolean(),
  records: z.array(domainRecord),
  lines: z.array(z.string()),
});

const dnsProvider = z.object({
  provider: z.string(),
  name: z.string(),
  appSlug: z.string(),
});

const dnsHost = z.object({
  hostname: z.string(),
  zone: z.string().nullish(),
  nameservers: z.array(z.string()),
  hostName: z.string().nullish(),
  provider: dnsProvider.nullish(),
  connectable: z.array(dnsProvider),
});

/** A DNS provider the AI can add records at once it is connected. */
export type DnsProviderView = z.infer<typeof dnsProvider>;
/** Where a hostname's DNS is managed, told from its nameservers. */
export type DnsHostView = z.infer<typeof dnsHost>;

/** A hostname the team connected, and what its DNS still needs. */
export type DomainView = z.infer<typeof domainView>;
export type DomainRecord = z.infer<typeof domainRecord>;

const documentStorageHost = SERVER_HOSTS['document-storage-service'];

const domainErrorResponse = codedErrorResponse(domainErrorCodes);

function domainsFetch<Schema extends z.ZodType>(
  schema: Schema,
  path: string,
  init: { method: 'GET' | 'POST' | 'DELETE'; body?: string }
): ResultAsync<z.infer<Schema>, DomainError[]> {
  return new ResultAsync(
    fetchWithToken<ObjectLike, DomainErrorCode>(
      `${documentStorageHost}${path}`,
      { ...init, errorResponseHandler: domainErrorResponse }
    )
  ).andThen((body) => {
    const parsed = schema.safeParse(body);
    if (parsed.success) return okAsync(parsed.data);
    return errAsync<z.infer<Schema>, DomainError[]>([
      { code: 'INVALID_JSON', message: 'Unexpected domain response' },
    ]);
  });
}

const path = (hostname: string) => `/domains/${encodeURIComponent(hostname)}`;

export const customDomainsClient = {
  /** The team's hostnames. */
  list() {
    return domainsFetch(z.array(domainView), '/domains', { method: 'GET' });
  },
  /** Connect a hostname; it waits for DNS until a check finds the records. */
  connect({ hostname }: { hostname: string }) {
    return domainsFetch(domainView, '/domains', {
      method: 'POST',
      body: JSON.stringify({ hostname }),
    });
  },
  /** Look up the hostname's DNS again. */
  check({ hostname }: { hostname: string }) {
    return domainsFetch(domainView, `${path(hostname)}/check`, {
      method: 'POST',
    });
  },
  /** Serve published apps from this live hostname. */
  makePrimary({ hostname }: { hostname: string }) {
    return domainsFetch(domainView, `${path(hostname)}/primary`, {
      method: 'POST',
    });
  },
  /** Where the hostname's DNS is managed. */
  dnsHost({ hostname }: { hostname: string }) {
    return domainsFetch(dnsHost, `${path(hostname)}/dns-host`, {
      method: 'GET',
    });
  },
  /** Disconnect the hostname. Answers 204 with no body. */
  remove({ hostname }: { hostname: string }) {
    return new ResultAsync(
      fetchWithToken<ObjectLike, DomainErrorCode>(
        `${documentStorageHost}${path(hostname)}`,
        { method: 'DELETE', errorResponseHandler: domainErrorResponse }
      )
    ).map(() => undefined);
  },
};
