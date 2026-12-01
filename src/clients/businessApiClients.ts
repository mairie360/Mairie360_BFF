import { getMairie360API } from '@mairie360/mairie360-api-openapi/endpoints/mairie360API';
import axios from 'axios';

// Business references come from Project API and Calendar API directly, never from another BFF (MAIR-525), through
// the operations of the published contract of the merged API (@mairie360/mairie360-api-openapi).
// The base URL (PROJECT_API_URL / CALENDAR_API_URL) and the caller's token are given on every call (`asCaller`).
const businessAxios = axios.create({ headers: { Accept: 'application/json' } });

export const projectApi = getMairie360API(businessAxios);
export const calendarApi = getMairie360API(businessAxios);
