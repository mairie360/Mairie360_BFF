import process from 'node:process';
import console from 'node:console';
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

// The ZAP scan and the k6 load test of the BFF run module by module (security_test.sh, performance_test.sh): over
// the whole contract, ZAP held every request of 161 operations in memory and k6 the scenarios and callers of seven
// modules, and both outgrew the CI runner. This script is the single place that says which paths and which source
// files belong to which module.
//
//   node scripts/test-modules.mjs list                 every module, one per line
//   node scripts/test-modules.mjs split <dir>          writes <dir>/<module>.json, the contract cut to that module
//   node scripts/test-modules.mjs changed <base-ref> [zap|k6]   the modules a diff since <base-ref> calls to test again

/** Path prefixes of each module, in the order they are scanned. `message` holds every root path nobody else claims. */
export const MODULES = {
  user: ['/health', '/check_apis', '/search', '/me', '/session', '/user', '/admin'],
  project: ['/projects', '/projects-page', '/project-templates', '/project-groups'],
  calendar: ['/calendar'],
  message: ['/attachments', '/business-references', '/contacts', '/conversations', '/direct-messages', '/groups', '/link-suggestions', '/messaging', '/ws'],
  elearning: ['/elearning'],
  dashboard: ['/dashboard'],
  settings: ['/settings'],
};

/** Source files of each module. A module is scanned again when one of its files changed. */
const SOURCES = {
  user: [/^src\/routes\/(admin|admin_helpers|admin_schemas|user|session|core_helpers|passkey_errors)\.ts$/, /^src\/clients\/coreClient\.ts$/],
  project: [/^src\/routes\/Project\//, /^src\/auth\//, /^src\/services\/projectData\.ts$/, /^src\/clients\/projectClient\.ts$/, /^src\/project-registry\.ts$/],
  calendar: [/^src\/routes\/calendar\//, /^src\/routes\/calendar-routes\.ts$/, /^src\/clients\/(calendarClient|callContext|coreDirectory)\.ts$/, /^src\/services\/calendar/, /^src\/calendar-registry\.ts$/],
  message: [/^src\/routes\/Messages\//, /^src\/clients\/(messageClient|messageCoreClient|businessApiClients|context)\.ts$/, /^src\/message-registry\.ts$/],
  elearning: [/^src\/routes\/Elearning\//, /^src\/clients\/elearning/, /^src\/elearning-registry\.ts$/],
  dashboard: [/^src\/routes\/dashboard\.ts$/, /^src\/occurrences\.ts$/, /^src\/clients\/dashboardUpstreams\.ts$/, /^src\/dashboard-registry\.ts$/],
  settings: [/^src\/routes\/settings\.ts$/, /^src\/clients\/settingsCoreClient\.ts$/, /^src\/settings-registry\.ts$/],
};

/** A module another one calls in process: its change is a change of the caller too. */
const DEPENDANTS = { project: ['user'] };

/** Files that cannot change what either test observes: unit tests, documentation, the other stacks. */
const IRRELEVANT = [
  /^tests\//, /^docs\//, /\.md$/, /^\.github\//, /^gdpr/, /^contracts\/bff\.d\.ts$/,
  /^docker-compose(-integration|-gdpr-marker|-gdpr-simulation)?\.yml$/, /^compose\.agent\.yml$/,
  /^(integration|gdpr_marker|gdpr_simulation)_test\.sh$/, /^agent_dev\.sh$/, /^nginx\.conf$/, /^codecov\.yml$/, /^renovate\.json$/,
  /^jest\.config\.ts$/, /^eslint\.config\.cjs$/, /^\.(gitignore|gitleaksignore|claudeignore|semgrepignore|releaserc\.json)$/,
];

/** Files of one test only: the other one ignores them, this one runs every module again (except a module's own k6 file). */
const OWN = {
  zap: [/^\.zap\//, /^security_test\.sh$/, /^docker-compose-security\.yml$/],
  k6: [/^load-test\.js$/, /^perf\//, /^init-perf\.sql$/, /^performance_test\.sh$/, /^docker-compose-performance\.yml$/],
};

/** `perf/<module>.js` is the k6 file of one module; `load-test.js` holds the handlers of the user module and the orchestration. */
const k6ModuleOf = (file) => moduleNames().find((name) => file === `perf/${name}.js`);

export const moduleNames = () => Object.keys(MODULES);

/** The module that serves `path`, or undefined: the longest matching prefix wins (`/projects-page` is not `/projects`). */
export function moduleOfPath(path) {
  let best;
  for (const [name, prefixes] of Object.entries(MODULES)) {
    for (const prefix of prefixes) {
      if ((path === prefix || path.startsWith(`${prefix}/`)) && (!best || prefix.length > best.prefix.length)) best = { name, prefix };
    }
  }
  return best?.name;
}

/** The contract cut to the paths of `name`, addressed to `server` (ZAP reads the target from `servers` of a file). */
export function specOf(spec, name, server) {
  const paths = Object.fromEntries(Object.entries(spec.paths).filter(([path]) => moduleOfPath(path) === name));
  return { ...spec, servers: [{ url: server }], paths };
}

/**
 * The modules to test again for a list of changed files, for one test (`zap` or `k6`): the modules of the files that
 * belong to one, with the modules that call them; every module as soon as one file is shared code (the app, the
 * registry, the image, the seed, that test's own stack) or unknown to this script. No relevant change: nothing to test.
 */
export function modulesOfChanges(files, kind = 'zap') {
  if (!OWN[kind]) throw new Error(`unknown test '${kind}': zap or k6`);
  const other = Object.entries(OWN).filter(([name]) => name !== kind).flatMap(([, patterns]) => patterns);
  const wanted = new Set();
  for (const file of files) {
    if (IRRELEVANT.some((pattern) => pattern.test(file)) || other.some((pattern) => pattern.test(file))) continue;
    const owner = (kind === 'k6' && k6ModuleOf(file))
      || Object.entries(SOURCES).find(([, patterns]) => patterns.some((pattern) => pattern.test(file)))?.[0];
    if (!owner) return moduleNames();
    wanted.add(owner);
    for (const dependant of DEPENDANTS[owner] ?? []) wanted.add(dependant);
  }
  return moduleNames().filter((name) => wanted.has(name));
}

function main([command, argument, kind]) {
  if (command === 'list') return console.log(moduleNames().join('\n'));
  if (command === 'split') {
    if (!argument) throw new Error('usage: test-modules.mjs split <dir>');
    const spec = JSON.parse(readFileSync(resolve('contracts/openapi.json'), 'utf8'));
    const orphans = Object.keys(spec.paths).filter((path) => !moduleOfPath(path));
    if (orphans.length) throw new Error(`paths of the contract no module claims: ${orphans.join(', ')}`);
    mkdirSync(argument, { recursive: true });
    const server = process.env.ZAP_TARGET_URL ?? 'http://bff-mairie360:4000';
    for (const name of moduleNames()) writeFileSync(join(argument, `${name}.json`), `${JSON.stringify(specOf(spec, name, server))}\n`);
    return undefined;
  }
  if (command === 'changed') {
    if (!argument) throw new Error('usage: test-modules.mjs changed <base-ref> [zap|k6]');
    const files = execFileSync('git', ['diff', '--name-only', `${argument}...HEAD`], { encoding: 'utf8' }).split('\n').filter(Boolean);
    return console.log(modulesOfChanges(files, kind).join('\n'));
  }
  throw new Error('usage: test-modules.mjs list | split <dir> | changed <base-ref> [zap|k6]');
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main(process.argv.slice(2));
