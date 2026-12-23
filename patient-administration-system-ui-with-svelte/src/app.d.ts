// See https://svelte.dev/docs/kit/types#app
declare global {
  namespace App {
    interface Error {
      code?: string;
    }
    // BFF: the server holds the opaque OIDC session id from the httpOnly
    // `__Host-pas_oidc` cookie (resolved in `hooks.server.ts`); the browser
    // never sees a token.
    interface Locals {
      oidc: import("#lib/server/oidc-session.js").OidcSession | null;
      // The person has a session, but the sign-in service did not answer when it had to be renewed (FND-40).
      signInFault?: boolean;
      // The locale of this request: from the URL prefix, else negotiated. Always set by `hooks.server.ts`.
      locale: import("#lib/locales.js").Locale;
      // This request's id, carried to the PAS API as `X-Request-Id`. Always set by `hooks.server.ts`.
      requestId: string;
      // The person's light or dark choice, from the `theme` cookie (`device` when none). Always set by `hooks.server.ts`.
      theme: import("#lib/theme.js").Theme;
    }
    interface PageData {
      title?: string;
      locale?: import("#lib/locales.js").Locale;
    }
    interface PageState {}
    interface Platform {}
  }
}

export {};
