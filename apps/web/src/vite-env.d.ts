interface ImportMetaEnv {
  readonly __APP_VERSION__: string;
  /** When this build was made, in ms since the epoch. Unset outside app builds. */
  readonly __APP_BUILD_TIME__?: number;
  readonly __LOCAL_JWT__: string;
  readonly __GIT_BRANCH__: string;

  readonly VITE_SEGMENT_WRITE_KEY: string;
  readonly VITE_POSTHOG_API_KEY: string;
  /** `true` starts PostHog. Off unless set, even with a key. */
  readonly VITE_POSTHOG_ENABLED?: string;
  /** PostHog ingestion origin; required with a key, never a Macro host. */
  readonly VITE_POSTHOG_HOST?: string;
  /** Remote flag keys PostHog may serve (comma-separated, or `none`). Unset: all. */
  readonly VITE_POSTHOG_REMOTE_FLAGS?: string;

  /** Origin of the web app; share, invite and booking links are built on it. Defaults to the page origin. */
  readonly VITE_APP_ORIGIN?: string;
  /** Where people sign in (the platform). Set, the workspace's own sign-in
   *  and sign-up pages send the browser there. */
  readonly VITE_ACCOUNT_ORIGIN?: string;
  readonly VITE_GITHUB_APP_SLUG?: string;
  /** Extra hostnames (comma-separated) whose `/app` links open in the app. */
  readonly VITE_APP_LINK_HOSTS?: string;
  /** API gateway origin. Defaults to the app origin outside development. */
  readonly VITE_GATEWAY_ORIGIN?: string;
  /** Identity-provider logout URL. Defaults to the app's login page. */
  readonly VITE_AUTH_LOGOUT_URL?: string;
  readonly VITE_PDF_SERVICE_ORIGIN?: string;
  readonly VITE_WEBSOCKET_ORIGIN?: string;
  readonly VITE_STATIC_FILE_ORIGIN?: string;
  /** This build's source code page (https). Unset, the help menu links the
   *  repository at the commit `__APP_VERSION__` names. */
  readonly VITE_SOURCE_URL?: string;
  /** Public documentation site. Docs links are hidden when unset. */
  readonly VITE_DOCS_ORIGIN?: string;
  /** Hosted MCP server URL shown in setup instructions. */
  readonly VITE_MCP_SERVER_URL?: string;

  /** `true` in bundles `just stack` builds, which count as local (`LOCAL_ONLY`). */
  readonly VITE_LOCAL_ONLY?: string;
  /**
   * `true` when `run_local` / `just stack` serves the app: the backend is a
   * self-contained local stack whose proxy keeps each instance's cookies apart.
   * Unset for `run_dev`, whose proxy shares cookies with the dev gateway.
   */
  readonly VITE_LOCAL_STACK?: string;
  readonly VITE_OTEL_EXPORTER_URL?: string;
  readonly VITE_OTEL_ENV?: string;
  readonly VITE_ENABLE_BROWSER_OTEL?: string;
  /** `true` logs each `perfMark` as a `[perf]` console line. */
  readonly VITE_PERF_LOG?: string;
  readonly VITE_ENABLE_REMINDERS?: string;
  readonly VITE_ENABLE_OUTSIDE_ACTION_NOTICES?: string;
  readonly VITE_ENABLE_ENTITY_APPEARANCE?: string;
  readonly VITE_ENABLE_ROUTINE_SHARING?: string;
  readonly VITE_ENABLE_EVENT_ROUTINES?: string;
  readonly VITE_ENABLE_ROUTINE_STARTER_TEMPLATES?: string;
  readonly VITE_ENABLE_ROUTINE_CODE_STEPS?: string;
  readonly VITE_ENABLE_ROUTINE_BACKGROUND_DRAFTS?: string;
  readonly VITE_ENABLE_ROUTINE_SUGGESTIONS?: string;
  readonly VITE_ENABLE_SUGGESTIONS?: string;
  readonly VITE_ENABLE_CHAT_SIDEBAR_SECTIONS?: string;
  readonly VITE_ENABLE_CHAT_SIDEBAR_SECTION_RESIZE?: string;
  readonly VITE_DISABLE_BROWSER_TURSO_CACHE?: string;
  readonly VITE_DISABLE_CRM_CONTACT_SEARCH?: string;
  readonly VITE_ENABLE_WHATSAPP_LINKED?: string;
  readonly VITE_ENABLE_AD_TRACKING?: string;
  readonly VITE_ENABLE_APP_PUBLISHING?: string;
  /** `true` for the Amalgament build; see `amalgamentSurfaces`. */
  readonly VITE_ENABLE_AMALGAMENT_SURFACES?: string;
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}
