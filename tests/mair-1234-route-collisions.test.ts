import { readFileSync } from 'node:fs';
import path from 'node:path';

// The seven former BFFs shared a few paths. In the merged contract each is served once, and the one real collision is
// settled: `GET /me` stays the session route of the user module, the messaging profile moved to `GET /messaging/me`.

type Schema = { $ref?: string; properties?: Record<string, unknown> };
type Operation = { tags?: string[]; responses: Record<string, { content?: Record<string, { schema?: Schema }> }> };
const contract = JSON.parse(readFileSync(path.join(__dirname, '..', 'contracts', 'openapi.json'), 'utf8')) as {
  paths: Record<string, Record<string, Operation>>;
};
const okSchema = (route: string) => contract.paths[route]?.get?.responses['200']?.content?.['application/json']?.schema;

describe('MAIR-1234 paths the former BFFs had in common', () => {
  test('GET /me is the session route and GET /messaging/me the messaging profile, with their own answers', () => {
    expect(contract.paths['/me']?.get?.tags ?? []).not.toContain('Profile');
    expect(okSchema('/me')).toEqual({ $ref: '#/components/schemas/SessionResponse' });
    expect(contract.paths['/messaging/me']?.get?.tags).toEqual(['Profile']);
    expect(Object.keys(okSchema('/messaging/me')?.properties ?? {})).toEqual(['currentUser']);
  });

  test.each(['/health', '/check_apis', '/search'])('%s is served once, by a single GET operation', (route) => {
    expect(Object.keys(contract.paths[route])).toEqual(['get']);
  });

  test('no path of a former BFF kept a module prefix: the fronts call the paths they already call', () => {
    const prefixes = Object.keys(contract.paths).map((route) => route.split('/')[1]);
    expect(prefixes.filter((prefix) => /^bff/i.test(prefix))).toEqual([]);
    expect(prefixes).toEqual(expect.arrayContaining(['admin', 'projects', 'calendar', 'conversations', 'messaging']));
  });
});
