import axios from 'axios';
import { getMairie360API } from '@mairie360/mairie360-api-openapi/endpoints/mairie360API';

// Core API is only called through the operations of its published contract
// (@mairie360/core-api-openapi). The base URL and the caller's session are given per call
// (`asCaller('CORE_API', req)` from @mairie360/bffs-lib).
const coreApiAxios = axios.create({ headers: { Accept: 'application/json' } });

export const coreClient = getMairie360API(coreApiAxios);

export default coreClient;
