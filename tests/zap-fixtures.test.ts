import { readFileSync } from 'node:fs';
import { join } from 'node:path';

// ZAP fills path parameters with the contract examples (docker-compose-security.yml). The 200 of
// PATCH /projects/{projectId}/statuses/{statusId} lists every status of the project with its task
// count: in a project whose tasks other scanned operations create, delete or move, two probes of the
// PATCH got different bodies depending on timing, and ZAP read the difference as an injection
// (Path Traversal, SQL Injection, MAIR-566).

type Parameter = { name: string; in: string; example?: unknown; schema?: { example?: unknown } };
type Operation = { parameters?: Parameter[] };

const contract = JSON.parse(readFileSync(join(__dirname, '../contracts/openapi.json'), 'utf8')) as {
  paths: Record<string, Record<string, Operation>>;
};
const seed = readFileSync(join(__dirname, '../init-test.sql'), 'utf8');

const WRITES = new Set(['post', 'put', 'patch', 'delete']);
const STATUS_UPDATE = '/projects/{projectId}/statuses/{statusId}';

function pathExample(operation: Operation, name: string): unknown {
  const parameter = operation.parameters?.find((p) => p.in === 'path' && p.name === name);
  return parameter?.example ?? parameter?.schema?.example;
}

describe('ZAP fixture of PATCH /projects/{projectId}/statuses/{statusId}', () => {
  const statusUpdate = contract.paths[STATUS_UPDATE].patch;
  const projectId = pathExample(statusUpdate, 'projectId');

  it('targets a project no other scanned write operation names', () => {
    const others = Object.entries(contract.paths).flatMap(([path, operations]) =>
      Object.entries(operations)
        .filter(([method]) => WRITES.has(method) && !(path === STATUS_UPDATE && method === 'patch'))
        .filter(([, operation]) => pathExample(operation, 'projectId') === projectId)
        .map(([method]) => `${method.toUpperCase()} ${path}`));

    expect(projectId).toBe('project-4');
    expect(others).toEqual([]);
  });

  it('targets a project init-test.sql seeds', () => {
    const id = String(projectId).replace('project-', '');
    expect(seed).toMatch(new RegExp(`\\(${id}, 'Scan renamed statuses project'`));
  });
});

// The ZAP stack of the merged BFF: what each former BFF neutralised in its own rules file, and the example ZAP replays
// on the two-factor policy, which decides whether the passkey operations can be reached with a 2xx.
describe('MAIR-1234 ZAP gate of the merged BFF', () => {
  const rules = readFileSync(join(__dirname, '../.zap/rules.tsv'), 'utf8')
    .split('\n')
    .filter((line) => line && !line.startsWith('#'))
    .map((line) => line.split('\t'));
  const outOfScope = (id: string) => rules.filter((fields) => fields[0] === id && fields[1] === 'OUTOFSCOPE').map((fields) => new RegExp(fields[2]));
  const BASE = 'http://bff-mairie360:4000';

  test.each([
    ['100000', `${BASE}/attachments`],
    ['100001', `${BASE}/elearning/certificates?year=2026`],
    ['100001', `${BASE}/elearning/courses/4/certificate`],
    ['6', `${BASE}/settings/general`],
  ])('rule %s is out of scope on %s, as in the BFF the route comes from', (id, url) => {
    expect(outOfScope(id).some((pattern) => pattern.test(url))).toBe(true);
  });

  test('a server error anywhere else still fails the scan', () => {
    expect(outOfScope('100000').some((pattern) => pattern.test(`${BASE}/projects`))).toBe(false);
    expect(rules.filter((fields) => fields[0] === '100000' && fields[1] === 'IGNORE')).toEqual([]);
  });

  test('the policy example ZAP replays keeps passkeys allowed, so the passkey operations are not left with 403 only', () => {
    const schemas = (JSON.parse(readFileSync(join(__dirname, '../contracts/openapi.json'), 'utf8')) as {
      components: { schemas: Record<string, { properties: Record<string, { example?: unknown }> }> };
    }).components.schemas;
    expect(schemas.TwoFactorPolicyUpdate.properties.passkey_allowed.example).toBe(true);
  });
});
