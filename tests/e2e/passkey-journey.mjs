/* global console, fetch */
// Passkey journey of Mairie360_BFF on the integration stack (docker-compose-integration.yml, `passkey-journey` service).
//
// Newman cannot sign a WebAuthn answer, so the creation of a passkey is replayed here with a software authenticator
// (ES256, `none` attestation, discoverable credential, user verification) written with node:crypto: the creation and
// the rename go through the real BFF to the real Core API, exactly as a browser's would.
//
// This BFF serves no sign-in route: the passkey is proved usable by signing in on Core API, where the Login front
// signs in. An agent with a session creates a passkey (challenge, then label + answer), renames it, signs in with it
// on Core, reads its public card through the BFF with that session, and is refused once the passkey is deleted.
//
// Environment: BFF_URL, CORE_URL (merged API), AUTH_URL (authentication API), JWT_ADMIN, JWT_AGENT (EdDSA tokens of the run; the journey signs its own account in), RP_ID and RP_ORIGIN (those of Core).

import { Buffer } from 'node:buffer';
import { createHash, generateKeyPairSync, randomBytes, sign } from 'node:crypto';
import process from 'node:process';

const { BFF_URL, CORE_URL, AUTH_URL, JWT_ADMIN, JWT_AGENT, RP_ID = 'localhost', RP_ORIGIN = 'http://localhost' } = process.env;
for (const [name, value] of Object.entries({ BFF_URL, CORE_URL, AUTH_URL, JWT_ADMIN, JWT_AGENT })) {
  if (!value) throw new Error(`${name} must be set`);
}

// Password of the journey's own account (the seeded accounts have none the journey knows).
const PASSWORD = 'Newman!Pass123';
const OPTIONAL_POLICY = { required: false, totp_allowed: true, passkey_allowed: false, backup_codes_allowed: true };

// ---------------------------------------------------------------------------------------------------------------
// Software authenticator
// ---------------------------------------------------------------------------------------------------------------
const b64url = (buffer) => Buffer.from(buffer).toString('base64url');
const sha256 = (data) => createHash('sha256').update(data).digest();

/** The few CBOR types an attestation object and a COSE key use. Maps are `Map` instances, byte strings `Buffer`s. */
function cbor(value) {
  const head = (major, length) => {
    if (length < 24) return Buffer.from([(major << 5) | length]);
    if (length < 256) return Buffer.from([(major << 5) | 24, length]);
    return Buffer.from([(major << 5) | 25, length >> 8, length & 255]);
  };
  if (typeof value === 'number') return value >= 0 ? head(0, value) : head(1, -1 - value);
  if (Buffer.isBuffer(value)) return Buffer.concat([head(2, value.length), value]);
  if (typeof value === 'string') {
    const text = Buffer.from(value);
    return Buffer.concat([head(3, text.length), text]);
  }
  if (value instanceof Map) return Buffer.concat([head(5, value.size), ...[...value].flatMap(([k, v]) => [cbor(k), cbor(v)])]);
  throw new Error(`unsupported CBOR value ${typeof value}`);
}

class SoftAuthenticator {
  #privateKey;
  #publicJwk;
  #credentialId = randomBytes(32);
  #userHandle;
  counter = 0;

  constructor() {
    const { privateKey, publicKey } = generateKeyPairSync('ec', { namedCurve: 'P-256' });
    this.#privateKey = privateKey;
    this.#publicJwk = publicKey.export({ format: 'jwk' });
  }

  get credentialId() {
    return b64url(this.#credentialId);
  }

  #clientData(type, challenge) {
    return Buffer.from(JSON.stringify({ type, challenge, origin: RP_ORIGIN, crossOrigin: false }));
  }

  /** `navigator.credentials.create` of the options Core sent: a discoverable credential, user verified. */
  create(creationOptions) {
    const { publicKey } = creationOptions;
    if (publicKey.rp.id !== RP_ID) throw new Error(`rp.id is ${publicKey.rp.id}, expected ${RP_ID}`);
    this.#userHandle = publicKey.user.id;
    const coseKey = new Map([[1, 2], [3, -7], [-1, 1], [-2, Buffer.from(this.#publicJwk.x, 'base64url')], [-3, Buffer.from(this.#publicJwk.y, 'base64url')]]);
    const credentialIdLength = Buffer.alloc(2);
    credentialIdLength.writeUInt16BE(this.#credentialId.length);
    const authData = Buffer.concat([
      sha256(RP_ID),
      Buffer.from([0x45]), // user present, user verified, attested credential data
      Buffer.alloc(4),
      Buffer.alloc(16), // AAGUID: unknown authenticator, so Core finds no manager name
      credentialIdLength,
      this.#credentialId,
      cbor(coseKey),
    ]);
    const attestationObject = cbor(new Map([['fmt', 'none'], ['attStmt', new Map()], ['authData', authData]]));
    return {
      id: this.credentialId,
      rawId: this.credentialId,
      type: 'public-key',
      response: { attestationObject: b64url(attestationObject), clientDataJSON: b64url(this.#clientData('webauthn.create', publicKey.challenge)) },
      extensions: {},
    };
  }

  /** `navigator.credentials.get` of the options Core sent. `counter` overrides the signature counter (a clone). */
  get(requestOptions, counter = ++this.counter) {
    const { publicKey } = requestOptions;
    if (publicKey.rpId !== RP_ID) throw new Error(`rpId is ${publicKey.rpId}, expected ${RP_ID}`);
    const counterBytes = Buffer.alloc(4);
    counterBytes.writeUInt32BE(counter);
    const authData = Buffer.concat([sha256(RP_ID), Buffer.from([0x05]), counterBytes]); // user present, user verified
    const clientData = this.#clientData('webauthn.get', publicKey.challenge);
    const signature = sign('sha256', Buffer.concat([authData, sha256(clientData)]), this.#privateKey);
    return {
      id: this.credentialId,
      rawId: this.credentialId,
      type: 'public-key',
      response: { authenticatorData: b64url(authData), clientDataJSON: b64url(clientData), signature: b64url(signature), userHandle: this.#userHandle },
      extensions: {},
    };
  }
}

// ---------------------------------------------------------------------------------------------------------------
// Journey
// ---------------------------------------------------------------------------------------------------------------
const failures = [];
function check(name, condition, detail = '') {
  console.log(`${condition ? 'ok  ' : 'FAIL'} ${name}${condition || !detail ? '' : ` (${detail})`}`);
  if (!condition) failures.push(name);
  return condition;
}

// The journey's own client address (TEST-NET-3). Core trusts the private ranges as proxies, so without it every
// container of the stack counts as one client, and the collection run just before uses up Core's sign-in budget
// (30 a minute per address): the first passkey challenge of the journey got a 429.
const JOURNEY_CLIENT_IP = '203.0.113.10';

async function call(method, url, { token, body, headers = {} } = {}) {
  const response = await fetch(url, {
    method,
    headers: {
      'X-Forwarded-For': JOURNEY_CLIENT_IP,
      ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
      ...headers,
    },
    body: body === undefined ? undefined : JSON.stringify(body),
    redirect: 'manual',
  });
  const text = await response.text();
  let json;
  try {
    json = JSON.parse(text);
  } catch {
    json = undefined;
  }
  return { status: response.status, json, text, headers: response.headers, cookies: response.headers.getSetCookie() };
}

const bff = (method, path, options) => call(method, `${BFF_URL}${path}`, options);
const setPolicy = (policy) => bff('PUT', '/admin/two-factor-policy', { token: JWT_ADMIN, body: policy });

// The sign-in routes are served by the authentication API, the other account routes by the merged API.
const core = (method, path, options) =>
  call(method, `${path.startsWith('/api/v1/auth/') ? AUTH_URL : CORE_URL}${path}`, options);

/** Sign-in by passkey on Core API: the challenge, the signed answer. The JWT comes back in the Authorization header. */
async function signIn(authenticator) {
  const challenge = await core('POST', '/api/v1/auth/passkey/options', { body: {} });
  if (!challenge.json?.id) throw new Error(`no challenge: ${challenge.status} ${challenge.text}`);
  const answer = await core('POST', '/api/v1/auth/passkey', {
    body: { id: challenge.json.id, credential: authenticator.get(challenge.json.options), device_info: 'passkey-journey' },
  });
  return { answer, accessToken: answer.headers.get('authorization')?.replace(/^Bearer /, '') };
}

async function sessionJourney() {
  console.log('\n== A signed-in agent creates a passkey, then signs in with it on Core');
  const authenticator = new SoftAuthenticator();

  // Adding a passkey asks for the current password again: the journey runs on an account whose password it knows.
  const email = `passkey.journey.${Date.now()}@mairie360.test`;
  const account = await call('POST', `${CORE_URL}/api/v1/admin/users/`, {
    token: JWT_ADMIN,
    body: { first_name: 'Camille', last_name: 'Cle', email, password: 'Temp!Pass123456', phone_number: '0612345678', phone_country: 'FR' },
  });
  if (account.status !== 201) throw new Error(`the journey account could not be created: ${account.status} ${account.text}`);
  const agentId = account.json.id;
  try {
    const reset = await call('PATCH', `${CORE_URL}/api/v1/admin/users/${agentId}/password`, { token: JWT_ADMIN, body: { new_password: PASSWORD } });
    if (reset.status !== 204) throw new Error(`the journey password could not be set: ${reset.status} ${reset.text}`);
    const login = await core('POST', '/api/v1/auth/login', { body: { email, password: PASSWORD, device_info: 'passkey-journey' } });
    const agent = login.headers.get('authorization')?.replace(/^Bearer /, '');
    if (!agent) throw new Error(`the journey account could not sign in: ${login.status} ${login.text}`);
    await registerAndUse(authenticator, agent, agentId);
  } finally {
    await call('DELETE', `${CORE_URL}/api/v1/admin/users/${agentId}/`, { token: JWT_ADMIN }).catch(() => undefined);
  }
}

async function registerAndUse(authenticator, agent, agentId) {
  // MAIR-1286: the session alone, or a wrong password, starts no registration.
  const bare = await bff('POST', '/user/me/passkeys/options', { token: agent, body: {} });
  check('a session alone does not start a passkey registration (400)', bare.status === 400, `${bare.status} ${bare.text}`);
  const wrong = await bff('POST', '/user/me/passkeys/options', { token: agent, body: { current_password: 'Wrong!Pass123' } });
  check('a wrong current password does not start a passkey registration (403)', wrong.status === 403, `${wrong.status} ${wrong.text}`);

  const creation = await bff('POST', '/user/me/passkeys/options', { token: agent, body: { current_password: PASSWORD } });
  check('the creation challenge asks for a discoverable credential with user verification', creation.status === 200
    && creation.json?.options?.publicKey?.authenticatorSelection?.residentKey === 'required'
    && creation.json.options.publicKey.authenticatorSelection.userVerification === 'required', `${creation.status} ${creation.text}`);

  const created = await bff('POST', '/user/me/passkeys', { token: agent, body: { label: 'journey', credential: authenticator.create(creation.json.options) } });
  check('the passkey is stored under its label (201), no manager name for an unknown authenticator', created.status === 201
    && created.json?.label === 'journey' && created.json.provider === null && Number.isInteger(created.json.id), `${created.status} ${created.text}`);
  const passkeyId = created.json?.id;

  // MAIR-811: the Login screen saves the name the agent keeps after the creation.
  const renamed = await bff('PATCH', `/user/me/passkeys/${passkeyId}`, { token: agent, body: { label: 'Ordinateur de la mairie' } });
  check('the passkey takes the name the agent keeps (200), the rest unchanged', renamed.status === 200
    && renamed.json?.id === passkeyId && renamed.json.label === 'Ordinateur de la mairie' && renamed.json.provider === null, `${renamed.status} ${renamed.text}`);
  const foreign = await bff('PATCH', `/user/me/passkeys/${passkeyId}`, { token: JWT_ADMIN, body: { label: 'Volée' } });
  check('another account cannot rename it (404)', foreign.status === 404, `${foreign.status} ${foreign.text}`);

  const first = await signIn(authenticator);
  check('the passkey created through the BFF signs in on Core', first.answer.status === 200 && !!first.accessToken, `${first.answer.status} ${first.answer.text}`);

  const about = await bff('GET', `/user/${agentId}/about`, { token: first.accessToken });
  check('the session opened by the passkey is the agent\'s', about.status === 200 && typeof about.json?.email === 'string', `${about.status} ${about.text}`);

  const removed = await call('DELETE', `${CORE_URL}/api/v1/user/me/passkeys/${passkeyId}/`, { token: agent });
  check('Core deletes the passkey (204)', removed.status === 204, `${removed.status} ${removed.text}`);
  const afterDelete = await signIn(authenticator);
  check('once deleted, the passkey signs in no more', afterDelete.answer.status === 401 && !afterDelete.accessToken, `${afterDelete.answer.status}`);
}

try {
  const allowed = await setPolicy({ ...OPTIONAL_POLICY, passkey_allowed: true });
  if (allowed.status !== 200) throw new Error(`the policy could not allow passkeys: ${allowed.status} ${allowed.text}`);
  await sessionJourney();
} catch (error) {
  console.error(error);
  failures.push(`crashed: ${error.message}`);
} finally {
  await setPolicy(OPTIONAL_POLICY).catch(() => undefined);
}

console.log(failures.length === 0 ? '\nPasskey journey passed.' : `\n${failures.length} check(s) failed:\n- ${failures.join('\n- ')}`);
process.exit(failures.length === 0 ? 0 : 1);
