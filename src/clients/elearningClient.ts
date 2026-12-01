import axios from 'axios';
import { getMairie360API } from '@mairie360/mairie360-api-openapi/endpoints/mairie360API';

// E-learning API is only called through the operations of its published contract
// (@mairie360/elearning-api-openapi). The base URL and the caller's session are given per call
// (`asCaller('ELEARNING_API', req)` from @mairie360/bffs-lib).
const elearningApiAxios = axios.create({ headers: { Accept: 'application/json' } });

export const elearningClient = getMairie360API(elearningApiAxios);

export default elearningClient;
