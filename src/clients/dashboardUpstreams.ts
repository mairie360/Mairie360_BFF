import { getMairie360API } from '@mairie360/mairie360-api-openapi/endpoints/mairie360API';
import axios from 'axios';

// The dashboard reads the APIs directly, never another BFF (MAIR-525), through the operations of their published
// contract (@mairie360/mairie360-api-openapi). The base URL and the session
// are given per call by the lib's `asCaller` / `withoutSession`; the instance only sets headers.
const upstreamAxios = axios.create({ headers: { Accept: 'application/json' } });

export const coreApi = getMairie360API(upstreamAxios);
export const projectApi = getMairie360API(upstreamAxios);
export const calendarApi = getMairie360API(upstreamAxios);
export const elearningApi = getMairie360API(upstreamAxios);
export const messageApi = getMairie360API(upstreamAxios);
