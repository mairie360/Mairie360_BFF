import { useSessionPublicKey } from './session-keys';

// Every test app verifies the session tokens with Core's public key only, like a deployment (bffs-lib 3 ignores
// JWT_SECRET); the fixtures sign them with Core's test key (bffs-lib requireSession).
useSessionPublicKey();

// A suite mocks the upstream of the module it tests and sets its URL itself. The other upstreams the entry point
// requires get a valid address where nothing listens, so that a suite about one module is not a suite about the
// configuration of the others. Add the upstream of each merged module here.
for (const service of ['PROJECT_API', 'CALENDAR_API', 'MESSAGE_API', 'ELEARNING_API']) {
  process.env[`${service}_URL`] ??= 'http://127.0.0.1:9';
}
