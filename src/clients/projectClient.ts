import axios from 'axios';
import { getMairie360API } from '@mairie360/mairie360-api-openapi/endpoints/mairie360API';

// Project API is only called through the operations of its published contract
// (@mairie360/project-api-openapi). Instance-level headers only: the base URL, the timeout and the caller's
// session are passed on every call (`asCaller` / `withoutSession` from @mairie360/bffs-lib).
const projectApiAxios = axios.create({ headers: { 'Content-Type': 'application/json' } });

export const projectApi = getMairie360API(projectApiAxios);
