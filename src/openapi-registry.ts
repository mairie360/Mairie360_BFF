import { OpenAPIRegistry, extendZodWithOpenApi } from '@asteasolutions/zod-to-openapi';
import { ErrorResponseSchema } from '@mairie360/bffs-lib';
import { z } from 'zod';

// Adds the .openapi() methods to Zod
extendZodWithOpenApi(z);

export const registry = new OpenAPIRegistry();

// The only credential accepted (`authorization()` / `bearerToken()` of `@mairie360/bffs-lib`) and forwarded
// to Core API: an `Authorization: Bearer <jwt>` header, which the fronts' proxy builds from the
// `accessToken` cookie. The document requires it on every operation (`openapi.ts`); public operations
// opt out with `security: []`. The ZAP OpenAPI coverage gate reads this to tell which operations must be
// reached authenticated.
export const bearerAuth = registry.registerComponent('securitySchemes', 'bearerAuth', {
    type: 'http',
    scheme: 'bearer',
    bearerFormat: 'JWT',
});

// Body of every error answer, shared by every BFF (`@mairie360/bffs-lib`): `{ error: { code, message, details } }`.
// clone(): the lib builds its schemas on import, before extendZodWithOpenApi() above, and zod 4 only
// adds .openapi() to schemas created after the extension.
export const ErrorResponse = registry.register('ErrorResponse', ErrorResponseSchema.clone());

/** 429 of every route that calls Core API: bffs-lib >= 2.4.0 relays a Core 429 with its Retry-After (MAIR-562). */
export const CoreApiRateLimited = {
    description: 'Core API rate limit reached: retry after the Retry-After header (seconds)',
    content: { 'application/json': { schema: ErrorResponse } },
};

/** 503 of every route that calls Core API: `CORE_API_URL` is missing or invalid on this instance (MAIR-431). */
export const CoreApiNotConfigured = {
    description: 'Instance misconfigured: CORE_API_URL or the session key (JWT_PUBLIC_KEY) is not set, or one of them is invalid',
    content: { 'application/json': { schema: ErrorResponse } },
};

const WEBAUTHN_CREDENTIAL_EXAMPLE = { id: 'k3m9x7p2', rawId: 'k3m9x7p2', type: 'public-key', response: { attestationObject: 'o2NmbXRkbm9uZQ', clientDataJSON: 'eyJ0eXBl' } };

export const PasskeyRegisterOptionsResponse = z.object({
    options: z.record(z.string(), z.unknown()).openapi({
        description: 'WebAuthn `PublicKeyCredentialCreationOptions` for `navigator.credentials.create` (discoverable credential and user verification required, no `authenticatorAttachment`: every password manager is accepted).',
        example: { publicKey: { challenge: 'q1w2e3r4t5y6u7i8o9p0a1s2d3f4g5h6j7k8l9z0x1c', rp: { id: 'mairie360-eip.fr', name: 'Mairie 360' }, user: { id: 'bWFpcmll', name: 'camille@mairie360.test', displayName: 'Camille Trois' }, pubKeyCredParams: [{ type: 'public-key', alg: -7 }, { type: 'public-key', alg: -257 }], authenticatorSelection: { residentKey: 'required', userVerification: 'required' } } },
    }),
}).openapi('PasskeyRegisterOptionsResponse');

export const PasskeyRegisterViewSchema = z.object({
    label: z.string().min(1).max(100).openapi({ description: 'Name of the passkey, to recognise it in the list. The front proposes the `provider` of a previous creation or the device.', example: 'Google Password Manager' }),
    credential: z.record(z.string(), z.unknown()).openapi({
        description: 'The `PublicKeyCredential` returned by `navigator.credentials.create`, in its WebAuthn JSON form (base64url binary fields). Forwarded as is: Core verifies it.',
        example: WEBAUTHN_CREDENTIAL_EXAMPLE,
    }),
}).openapi('PasskeyRegisterView');

export const PasskeyResponse = z.object({
    id: z.number().int().openapi({ example: 7 }),
    label: z.string().openapi({ example: 'Google Password Manager' }),
    provider: z.string().nullable().openapi({ description: 'Name of the passkey manager deduced by Core from the authenticator (iCloud Keychain, Google Password Manager, ...); `null` when unknown: the agent types a name.', example: 'Google Password Manager' }),
    created_at: z.string().openapi({ example: '2026-11-19T09:12:00Z' }),
    last_used_at: z.string().nullable().openapi({ description: '`null` until the passkey signs in.', example: null }),
}).openapi('PasskeyResponse');

export const PasskeyRenameViewSchema = z.object({
    label: PasskeyRegisterViewSchema.shape.label.openapi({ description: 'New name of the passkey. The Login screen proposes the `provider` Core answered at the creation.', example: 'Google Password Manager' }),
}).openapi('PasskeyRenameView');

export const PasskeyIdParams = z.object({
    passkeyId: z.coerce.number().int().positive().max(2147483647).openapi({ description: 'Numeric id of one of the caller\'s passkeys (the `id` of the creation answer).', example: 7 }),
}).openapi('PasskeyIdParams');

// Same password policy as the admin account creation (AdminUserCreateBody): the length rule of Core
// API's CNIL 2022 policy; Core also refuses common passwords and the account's e-mail or names, with a 400.
/** Minimum password length of Core API's policy (CNIL 2022). */
export const PASSWORD_MIN_LENGTH = 12;

/** Format of the reset token Core API e-mails (a UUID), as its `ResetPasswordView` declares it. */
export const AboutResponseViewSchema = z.object({
    email: z.email().openapi({
        description: 'E-mail address of the user',
        example: 'alice.dupont@mairie360.fr',
    }),
    first_name: z.string().openapi({
        description: 'First name of the user',
        example: 'Alice',
    }),
    last_name: z.string().openapi({
        description: 'Last name of the user',
        example: 'Dupont',
    }),
    phone: z.string().nullable().openapi({
        description: 'Phone number of the user (null if not set)',
        example: '+33123456789',
    }),
    status: z.string().openapi({
        description: 'Status of the user account',
        example: 'active',
    }),
}).openapi('AboutResponseView');
export type AboutResponseView = z.infer<typeof AboutResponseViewSchema>;

export const UserIdParams = z.object({
    userId: z.coerce.number().int().positive().openapi({
        description: 'Numeric id of the user',
        example: 42,
    }),
}).openapi('UserIdParams');

registry.register('PasskeyRegisterView', PasskeyRegisterViewSchema);
registry.register('PasskeyRenameView', PasskeyRenameViewSchema);
registry.register('AboutResponseView', AboutResponseViewSchema);
registry.register('UserIdParams', UserIdParams);

// Stolen-session alerts (MAIR-773).
export const SuspicionLevelSchema = z.enum(['certain', 'possible', 'ip_change']).openapi('SuspicionLevel', {
    description: '`certain`: the session is bound to a device key and the request came without a valid proof. `possible`: an '
        + 'unbound session was used from another network. `ip_change`: a bound session changed network with a valid proof.',
    example: 'possible',
});

export const ReportSessionViewSchema = registry.register('ReportSessionView', z.object({
    level: SuspicionLevelSchema,
    ip_address: z.union([z.ipv4(), z.ipv6()]).openapi({ description: 'Address of the browser that sent the request, as the front proxy saw it.', example: '203.0.113.7' }),
    device_info: z.string().max(255).optional().openapi({ description: 'User agent of that browser.', example: 'Mozilla/5.0 (X11; Linux x86_64) Firefox/140.0' }),
}));

export const ReportSessionResponseSchema = registry.register('ReportSessionResponse', z.object({
    revoked: z.boolean().openapi({ description: 'The session was active and is now closed: send the agent back to the sign-in.', example: true }),
}));

export const SecurityAlertSchema = registry.register('SecurityAlert', z.object({
    id: z.number().int().openapi({ example: 12 }),
    level: z.enum(['certain', 'possible']).openapi({ example: 'certain' }),
    ip_address: z.string().nullable().openapi({ description: 'Address the session was used from (the front shows only its beginning).', example: '203.0.113.7' }),
    device_info: z.string().nullable().openapi({ example: 'Mozilla/5.0 (X11; Linux x86_64) Firefox/140.0' }),
    created_at: z.string().openapi({ description: 'RFC 3339 date of the use.', example: '2026-11-23T08:12:00+00:00' }),
}));

export const AlertIdParams = z.object({
    alertId: z.coerce.number().int().positive().max(9007199254740991).openapi({ description: 'Id of the alert (`id` of `GET /user/me/security-alert`).', example: 12 }),
}).openapi('AlertIdParams');
