import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import path from 'node:path';
import request from 'supertest';
import { app } from '../src/app';
import { UPSTREAM_SERVICES } from '../src/index';
import { captureLogs } from './support/logs';
import { OpenApiContract } from './support/openapi-contract';

// GET /check_apis probes every upstream the entry point requires, through the /health operation of its contract, at
// the address of the real calls and without the caller's session. One test for every module: an upstream added to
// UPSTREAM_SERVICES without its probe fails here.

const bffContract = OpenApiContract.load(path.join(__dirname, '..', 'contracts', 'openapi.json'));
const keyOf = (service: string) => service.toLowerCase();
const KEYS = UPSTREAM_SERVICES.map(keyOf);

let upstream: Server;
let upstreamUrl: string;
let probes: Array<{ url: string | undefined; authorization: string | undefined }> = [];
let healthStatus = 200;

beforeAll(async () => {
  upstream = createServer((req, res) => {
    probes.push({ url: req.url, authorization: req.headers.authorization });
    res.writeHead(healthStatus, { 'Content-Type': 'text/plain' }).end('OK');
  });
  await new Promise<void>((resolve) => upstream.listen(0, '127.0.0.1', resolve));
  upstreamUrl = `http://127.0.0.1:${(upstream.address() as AddressInfo).port}`;
});
afterAll(async () => { await new Promise((resolve) => upstream.close(resolve)); });

beforeEach(() => {
  probes = [];
  healthStatus = 200;
  captureLogs();
  for (const service of UPSTREAM_SERVICES) {
    process.env[`${service}_URL`] = upstreamUrl;
    delete process.env[`${service}_PORT`];
  }
});
afterEach(() => { jest.restoreAllMocks(); });

function expectContract(response: request.Response) {
  const match = bffContract.match('get', '/check_apis');
  const { documented, schema } = bffContract.responseSchema(match!, response.status);
  expect({ status: response.status, documented }).toEqual({ status: response.status, documented: true });
  expect(bffContract.validate(schema!, response.body)).toEqual([]);
}

describe('GET /check_apis over every upstream of the merged BFF', () => {
  test('MAIR-1234 reports every required upstream connected, probing /health without the caller session', async () => {
    const response = await request(app).get('/check_apis').set('Authorization', 'Bearer caller-token');

    expect(response.status).toBe(200);
    expectContract(response);
    expect(response.body).toEqual({ status: 'OK', ...Object.fromEntries(KEYS.map((key) => [key, 'Connected'])) });
    expect(probes).toHaveLength(UPSTREAM_SERVICES.length);
    expect(probes.map((probe) => probe.url)).toEqual(UPSTREAM_SERVICES.map(() => '/health'));
    expect(probes.map((probe) => probe.authorization)).toEqual(UPSTREAM_SERVICES.map(() => undefined));
    expect(response.headers['cache-control']).toBeUndefined();
  });

  test.each(UPSTREAM_SERVICES.map((service) => [service] as const))(
    'answers 502 naming %s alone when it is not configured, the others still probed',
    async (service) => {
      const logs = captureLogs();
      delete process.env[`${service}_URL`];

      const response = await request(app).get('/check_apis');

      expect(response.status).toBe(502);
      expectContract(response);
      expect(response.body).toEqual({
        status: 'Error',
        ...Object.fromEntries(KEYS.map((key) => [key, key === keyOf(service) ? 'Unreachable' : 'Connected'])),
      });
      expect(probes).toHaveLength(UPSTREAM_SERVICES.length - 1);
      // The cause is only logged server side.
      expect(logs).toEqual(expect.arrayContaining([expect.objectContaining({ level: 'WARN', message: 'upstream unreachable', upstream: keyOf(service) })]));
    },
  );

  test('answers 502 with every upstream unreachable when their /health fails, without leaking network details', async () => {
    healthStatus = 500;

    const response = await request(app).get('/check_apis');

    expect(response.status).toBe(502);
    expectContract(response);
    expect(response.body).toEqual({ status: 'Error', ...Object.fromEntries(KEYS.map((key) => [key, 'Unreachable'])) });
    expect(JSON.stringify(response.body)).not.toContain('127.0.0.1');
  });

  test('builds the probe address from <SERVICE>_URL and <SERVICE>_PORT like the real calls', async () => {
    const { hostname, port } = new URL(upstreamUrl);
    for (const service of UPSTREAM_SERVICES) {
      process.env[`${service}_URL`] = hostname;
      process.env[`${service}_PORT`] = port;
    }

    const response = await request(app).get('/check_apis');

    expect(response.status).toBe(200);
    expect(probes).toHaveLength(UPSTREAM_SERVICES.length);
  });
});
