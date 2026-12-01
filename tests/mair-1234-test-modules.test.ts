import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

// The ZAP scan and the k6 load test run module by module (security_test.sh, performance_test.sh): scripts/test-modules.mjs says which paths and which source
// files belong to which module. A path no module claims would never be scanned, and a changed file mapped to the
// wrong module would skip the scan that observes it: both are pinned here.

const ROOT = join(__dirname, '..');
const SCRIPT = join(ROOT, 'scripts', 'test-modules.mjs');
const run = (...args: string[]) => execFileSync('node', [SCRIPT, ...args], { cwd: ROOT, encoding: 'utf8' });
/** `modulesOfChanges(files)` of the script, through a child process: jest does not load the .mjs module. */
const modulesOf = (files: string[], kind: 'zap' | 'k6' = 'zap'): string[] => JSON.parse(execFileSync('node', [
  '--input-type=module', '-e',
  "import { modulesOfChanges } from './scripts/test-modules.mjs'; console.log(JSON.stringify(modulesOfChanges(JSON.parse(process.argv[1]), process.argv[2])));",
  JSON.stringify(files), kind,
], { cwd: ROOT, encoding: 'utf8' })) as string[];

type Spec = { paths: Record<string, Record<string, unknown>>; servers?: Array<{ url: string }>; components?: unknown };
const contract = JSON.parse(readFileSync(join(ROOT, 'contracts', 'openapi.json'), 'utf8')) as Spec;
const ALL = ['user', 'project', 'calendar', 'message', 'elearning', 'dashboard', 'settings'];

describe('MAIR-1234 ZAP scan and k6 load test split by module', () => {
  let dir: string;
  let specs: Record<string, Spec>;
  beforeAll(() => {
    dir = mkdtempSync(join(tmpdir(), 'test-modules-'));
    run('split', dir);
    specs = Object.fromEntries(readdirSync(dir).map((file) => [file.replace(/\.json$/, ''), JSON.parse(readFileSync(join(dir, file), 'utf8')) as Spec]));
  });
  afterAll(() => { rmSync(dir, { recursive: true, force: true }); });

  test('the modules are the seven former BFFs', () => {
    expect(run('list').trim().split('\n')).toEqual(ALL);
    expect(Object.keys(specs).sort()).toEqual([...ALL].sort());
  });

  test('every path of the contract is scanned by exactly one module', () => {
    const scanned = Object.values(specs).flatMap((spec) => Object.keys(spec.paths));
    expect([...scanned].sort()).toEqual(Object.keys(contract.paths).sort());
    expect(new Set(scanned).size).toBe(scanned.length);
  });

  test('each module keeps the operations of its paths untouched, the shared components and the address of the BFF', () => {
    for (const [name, spec] of Object.entries(specs)) {
      expect(Object.keys(spec.paths).length).toBeGreaterThan(0);
      for (const [path, item] of Object.entries(spec.paths)) expect({ name, path, item }).toEqual({ name, path, item: contract.paths[path] });
      expect(spec.components).toEqual(contract.components);
      expect(spec.servers).toEqual([{ url: 'http://bff-mairie360:4000' }]);
    }
  });

  test.each([
    ['/projects-page', 'project'], ['/projects/{projectId}', 'project'], ['/me', 'user'], ['/messaging/me', 'message'],
    ['/admin/projects-without-group', 'user'], ['/settings/passkeys/options', 'settings'], ['/user/me/passkeys', 'user'],
    ['/elearning/admin/stats', 'elearning'], ['/dashboard/bootstrap', 'dashboard'], ['/calendar/events', 'calendar'], ['/ws', 'message'],
  ])('%s is scanned with the %s module', (path, name) => {
    expect(Object.keys(specs[name].paths)).toContain(path);
  });

  test.each([
    [['src/routes/calendar/events.ts'], ['calendar']],
    [['src/routes/settings.ts', 'src/settings-registry.ts'], ['settings']],
    [['src/routes/Messages/realtime.ts', 'src/routes/Elearning/catalog.ts'], ['message', 'elearning']],
    // The administration reads the projects without a group in process: a project change is a change of it too.
    [['src/routes/Project/groups.ts'], ['user', 'project']],
    [['src/routes/admin.ts'], ['user']],
  ])('a change of %j tests %j only, with ZAP and with k6', (files, expected) => {
    expect(modulesOf(files, 'zap')).toEqual(expected);
    expect(modulesOf(files, 'k6')).toEqual(expected);
  });

  test.each([
    ['the app', 'src/app.ts'], ['the entry point', 'src/index.ts'], ['the shared registry', 'src/openapi-registry.ts'],
    ['a dependency', 'package-lock.json'], ['the image', 'Dockerfile'], ['the seed', 'init-test.sql'], ['the module map', 'scripts/test-modules.mjs'],
    ['the contract', 'contracts/openapi.json'], ['a file this map does not know', 'src/routes/new_module.ts'],
  ])('a change of %s (%s) tests every module, with ZAP and with k6', (_label, file) => {
    expect(modulesOf(['src/routes/calendar/events.ts', file], 'zap')).toEqual(ALL);
    expect(modulesOf(['src/routes/calendar/events.ts', file], 'k6')).toEqual(ALL);
  });

  test.each([
    ['.zap/rules.tsv'], ['docker-compose-security.yml'], ['security_test.sh'],
  ])('%s is a file of the ZAP scan: every module with ZAP, nothing with k6', (file) => {
    expect(modulesOf([file], 'zap')).toEqual(ALL);
    expect(modulesOf([file], 'k6')).toEqual([]);
  });

  test.each([
    ['load-test.js'], ['perf/tokens.js'], ['init-perf.sql'], ['docker-compose-performance.yml'], ['performance_test.sh'],
  ])('%s is a file of the load test: every module with k6, nothing with ZAP', (file) => {
    expect(modulesOf([file], 'k6')).toEqual(ALL);
    expect(modulesOf([file], 'zap')).toEqual([]);
  });

  test('the k6 file of a module tests that module alone', () => {
    expect(modulesOf(['perf/calendar.js'], 'k6')).toEqual(['calendar']);
    expect(modulesOf(['perf/project.js', 'perf/settings.js'], 'k6')).toEqual(['user', 'project', 'settings']);
    expect(modulesOf(['perf/calendar.js'], 'zap')).toEqual([]);
  });

  test('tests, documentation and the other stacks call for no scan and no load test', () => {
    const files = ['tests/health.test.ts', 'docs/en/technical.md', 'README.md', 'docker-compose-integration.yml', 'integration_test.sh',
      '.github/workflows/cicd.yml', 'gdpr-marker.yaml'];
    expect(modulesOf(files, 'zap')).toEqual([]);
    expect(modulesOf(files, 'k6')).toEqual([]);
  });

  test('the ZAP script and stack scan the module file, and the coverage gate reads the same one', () => {
    const script = readFileSync(join(ROOT, 'security_test.sh'), 'utf8');
    expect(script).toContain('TEST_KIND=zap source ./scripts/select-modules.sh');
    expect(script).toContain('export ZAP_SPEC_FILE="$SPEC_DIR/$module.json"');
    const compose = readFileSync(join(ROOT, 'docker-compose-security.yml'), 'utf8');
    expect(compose).toContain(':/zap/wrk/openapi.json:ro');
    expect(compose).toContain('OPENAPI_COVERAGE_SPEC: /zap/wrk/openapi.json');
    expect(compose).not.toContain('http://bff-mairie360:4000/openapi.json');
  });

  test('the k6 script and stack run one module per run, against the contract cut to it', () => {
    const script = readFileSync(join(ROOT, 'performance_test.sh'), 'utf8');
    expect(script).toContain('TEST_KIND=k6 source ./scripts/select-modules.sh');
    expect(script).toContain('export K6_SPEC_FILE="$SPEC_DIR/$module.json"');
    expect(script).toContain('-e "K6_MODULE=$module"');
    const compose = readFileSync(join(ROOT, 'docker-compose-performance.yml'), 'utf8');
    expect(compose).toContain(':/openapi.json:ro');
    expect(compose).not.toContain('./contracts/openapi.json:/openapi.json');
    const k6 = readFileSync(join(ROOT, 'load-test.js'), 'utf8');
    expect(k6).toContain('const MODULE = __ENV.K6_MODULE;');
    expect(k6).toContain('const handlers = IS_USER ? userHandlers : active.handlers;');
  });

  test('every k6 module reads the callers tokens from the one shared copy', () => {
    for (const name of ALL.filter((module) => module !== 'user')) {
      const source = readFileSync(join(ROOT, 'perf', `${name}.js`), 'utf8');
      expect({ name, shared: source.includes("import { jwtOf } from '/perf/tokens.js';"), own: source.includes('tokens.json') }).toEqual({ name, shared: true, own: false });
      expect(source).toContain('export function scenarios(profile)');
    }
    expect(readFileSync(join(ROOT, 'perf', 'tokens.js'), 'utf8')).toContain("new SharedArray('caller tokens'");
    expect(readFileSync(join(ROOT, 'load-test.js'), 'utf8')).not.toContain('tokens.json');
  });

  test('both scripts pick the modules the same way: an explicit list, or the changes since the last release tag', () => {
    const select = readFileSync(join(ROOT, 'scripts', 'select-modules.sh'), 'utf8');
    expect(select).toContain('TEST_MODULES');
    expect(select).toContain('TEST_BASE_REF');
    expect(select).toContain('git describe --tags --abbrev=0 HEAD');
    expect(select).toContain('node scripts/test-modules.mjs changed "$BASE_REF" "${TEST_KIND:');
  });

  test('a base ref that does not exist selects every module instead of none', () => {
    const modules = execFileSync('bash', ['-c', 'source scripts/select-modules.sh >/dev/null 2>&1; printf "%s" "$MODULES"'], {
      cwd: ROOT, encoding: 'utf8', env: { ...process.env, TEST_KIND: 'zap', TEST_BASE_REF: 'no-such-ref-mair-1234', TEST_MODULES: '' },
    }).trim().split(/\s+/);
    expect(modules.sort()).toEqual(run('list').trim().split('\n').sort());
  });

  test('k6 waits, bounded, for the BFF to be healthy before the first module', () => {
    const script = readFileSync(join(ROOT, 'performance_test.sh'), 'utf8');
    expect(script).toContain("ps --format '{{.Health}}' bff-mairie360");
    expect(script.indexOf("{{.Health}}")).toBeLessThan(script.indexOf('K6_MODULE='));
  });
});
