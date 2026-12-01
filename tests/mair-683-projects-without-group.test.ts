import { readFileSync } from 'node:fs';
import path from 'node:path';
import type { Express } from 'express';
import request from 'supertest';

// The groups tab of the administration lists the projects left without a group. The BFF reads them in process, like
// its own `GET /project-groups/projects-without-group`: one call to Project API, simulated from its installed contract
// @mairie360/mairie360-api-openapi, after the admin check against Core API. No other BFF is called.

import { ContractMockServer } from './support/contract-mock-server';
import { OpenApiContract } from './support/openapi-contract';
import { loadOrvalContract } from './support/orval-contract';
import { loadCoreApiContract, meResponse, sessionToken, useSessionPublicKey } from './support/core-fixtures';
import { captureLogs } from './support/logs';

const coreApi = new ContractMockServer('CORE_API', loadCoreApiContract());
const projectApi = new ContractMockServer('PROJECT_API', loadOrvalContract('@mairie360/mairie360-api-openapi'));
const ME = '/api/v1/user/me/';
const WITHOUT_GROUP = '/api/v1/project-groups/projects-without-group/';
const bffContract = OpenApiContract.load(path.join(__dirname, '..', 'contracts', 'openapi.json'));
const SESSION = sessionToken(1);

let app: Express;

beforeAll(async () => {
  await Promise.all([coreApi.start(), projectApi.start()]);
  useSessionPublicKey();
  process.env.CORE_API_URL = coreApi.url;
  process.env.PROJECT_API_URL = projectApi.url;
  ({ app } = await import('../src/app'));
});
afterAll(async () => { await Promise.all([coreApi.stop(), projectApi.stop()]); });

beforeEach(() => {
  captureLogs();
  coreApi.reset();
  projectApi.reset();
  process.env.CORE_API_URL = coreApi.url;
  process.env.PROJECT_API_URL = projectApi.url;
  delete process.env.PROJECT_API_PORT;
  coreApi.on('get', ME, { body: meResponse({ role: 'Admin' }) });
});

afterEach(() => {
  jest.restoreAllMocks();
  expect(coreApi.violations).toEqual([]);
  expect(projectApi.violations).toEqual([]);
});

function expectBffContract(response: request.Response) {
  const match = bffContract.match('get', '/admin/projects-without-group');
  expect(match?.template).toBeDefined();
  const { documented, schema } = bffContract.responseSchema(match!, response.status);
  expect({ status: response.status, documented }).toEqual({ status: response.status, documented: true });
  if (schema) {
    expect(response.type).toBe('application/json');
    expect(bffContract.validate(schema, response.body)).toEqual([]);
  }
}

describe('MAIR-683 projects without a group for the administration', () => {
  test('mair_683 the administrator gets the projects without a group and their count, with the caller session forwarded', async () => {
    projectApi.on('get', WITHOUT_GROUP, { body: { projects: [
      { id: 9, name: 'LED street lighting', created_at: '2026-03-03T09:12:00+00:00' },
      { id: 4, name: 'Gymnasium', created_at: null },
    ] } });

    const response = await request(app).get('/admin/projects-without-group').set('Authorization', `Bearer ${SESSION}`);

    expect(response.status).toBe(200);
    expectBffContract(response);
    expect(response.body).toEqual({ total: 2, projects: [
      { id: 'project-9', title: 'LED street lighting', createdAt: '2026-03-03T09:12:00+00:00' },
      { id: 'project-4', title: 'Gymnasium', createdAt: null },
    ] });
    expect(projectApi.requests).toHaveLength(1);
    expect(projectApi.requests[0].headers.authorization).toBe(`Bearer ${SESSION}`);
  });

  test('mair_683 a mayor reaches Project API with the caller session forwarded', async () => {
    coreApi.on('get', ME, { body: meResponse({ role: 'Maire' }) });
    projectApi.on('get', WITHOUT_GROUP, { body: { projects: [{ id: 9, name: 'LED street lighting', created_at: null }] } });

    const response = await request(app).get('/admin/projects-without-group').set('Authorization', `Bearer ${SESSION}`);

    expect(response.status).toBe(200);
    expectBffContract(response);
    expect(response.body.total).toBe(1);
    expect(projectApi.requests).toHaveLength(1);
    expect(projectApi.requests[0].headers.authorization).toBe(`Bearer ${SESSION}`);
  });

  test('mair_683 a mayor still gets 403 on the other administration routes', async () => {
    coreApi.on('get', ME, { body: meResponse({ role: 'Maire' }) });

    const response = await request(app).get('/admin/roles').set('Authorization', `Bearer ${SESSION}`);

    expect(response.status).toBe(403);
  });

  test('mair_683 a caller without the admin or mayor role gets 403 and Project API is never called', async () => {
    coreApi.on('get', ME, { body: meResponse({ role: 'User' }) });

    const response = await request(app).get('/admin/projects-without-group').set('Authorization', `Bearer ${SESSION}`);

    expect(response.status).toBe(403);
    expectBffContract(response);
    expect(projectApi.requests).toEqual([]);
  });

  test('mair_683 a call without session gets 401 before any upstream call', async () => {
    const response = await request(app).get('/admin/projects-without-group');

    expect(response.status).toBe(401);
    expect(coreApi.requests).toEqual([]);
    expect(projectApi.requests).toEqual([]);
  });

  test('mair_683 the 403 of Project API is relayed', async () => {
    // orval does not type the error answers: the 403 is outside the reconstructed contract.
    projectApi.on('get', WITHOUT_GROUP, { status: 403, raw: 'Forbidden', contentType: 'text/plain', outOfContract: true });

    const response = await request(app).get('/admin/projects-without-group').set('Authorization', `Bearer ${SESSION}`);

    expect(response.status).toBe(403);
    expectBffContract(response);
    expect(projectApi.requests).toHaveLength(1);
  });

  test('mair_683 a missing PROJECT_API_URL answers a declared 503 without calling Project API', async () => {
    delete process.env.PROJECT_API_URL;

    const response = await request(app).get('/admin/projects-without-group').set('Authorization', `Bearer ${SESSION}`);

    expect(response.status).toBe(503);
    expectBffContract(response);
    expect(projectApi.requests).toEqual([]);
  });

  test('MAIR-1234 the merged BFF calls Project API itself: no BFF client, package or PROJECT_BFF_URL is left', async () => {
    delete process.env.PROJECT_BFF_URL;
    projectApi.on('get', WITHOUT_GROUP, { body: { projects: [] } });

    const response = await request(app).get('/admin/projects-without-group').set('Authorization', `Bearer ${SESSION}`);

    expect(response.status).toBe(200);
    expect(response.body).toEqual({ total: 0, projects: [] });
    const manifest = JSON.parse(readFileSync(path.join(__dirname, '..', 'package.json'), 'utf8')) as Record<string, Record<string, string>>;
    const packages = Object.keys({ ...manifest.dependencies, ...manifest.devDependencies });
    expect(packages.filter((name) => /^@mairie360\/bff-.*-openapi$/.test(name))).toEqual([]);
  });
});
