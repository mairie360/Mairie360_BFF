import { SharedArray } from 'k6/data';

// EdDSA tokens of every seeded caller, signed by performance_test.sh with this run's key like Core signs them: k6
// cannot sign Ed25519 and nothing is signed with a committed key. The file maps a user id to its token.
//
// One copy for the whole run: a SharedArray is built once and shared by every VU. Each module used to parse the file
// itself, once per VU, and the load test of the merged BFF held gigabytes of token strings.
const tokens = new SharedArray('caller tokens', () =>
  Object.entries(JSON.parse(open(__ENV.JWT_TOKENS_FILE || '/tokens.json')))
    .map(([id, token]) => ({ id: Number(id), token }))
    .sort((a, b) => a.id - b.id));

/** Token of seeded caller `id` (binary search on the sorted ids); fails the run on an id nobody signed. */
export function jwtOf(id) {
  const wanted = Number(id);
  let low = 0;
  let high = tokens.length - 1;
  while (low <= high) {
    const middle = (low + high) >> 1;
    const entry = tokens[middle];
    if (entry.id === wanted) return entry.token;
    if (entry.id < wanted) low = middle + 1;
    else high = middle - 1;
  }
  throw new Error(`no token signed for user ${id}: see performance_test.sh`);
}
