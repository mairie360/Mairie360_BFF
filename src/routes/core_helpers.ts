import { callUpstream, type UpstreamRequestOptions } from '@mairie360/bffs-lib';
import type { AxiosResponse } from 'axios';
import type {
    PasskeyRegisterOptionsView,
    PasskeyRegisterView,
    PasskeyRenameView,
    PasskeyView,
} from '@mairie360/mairie360-api-openapi/model';
import { corePasskeysClient, coreUsersClient } from '../clients/coreClient';
import type { AboutResponseView } from '../openapi-registry';

/** Passkey creation by a signed-in agent, step 1: the challenge, with the caller's session. */
export async function startPasskeyRegistration(caller: UpstreamRequestOptions): Promise<AxiosResponse<PasskeyRegisterOptionsView>> {
    return corePasskeysClient.passkeyRegisterOptions(caller);
}

/** Passkey creation by a signed-in agent, step 2: stores the passkey under the label. */
export async function finishPasskeyRegistration(view: PasskeyRegisterView, caller: UpstreamRequestOptions): Promise<AxiosResponse<PasskeyView>> {
    return corePasskeysClient.registerPasskey(view, caller);
}

/** Rename of one of the caller's passkeys (MAIR-811): the name the agent keeps after the creation. */
export async function renamePasskey(passkeyId: number, view: PasskeyRenameView, caller: UpstreamRequestOptions): Promise<AxiosResponse<PasskeyView>> {
    return corePasskeysClient.renameMyPasskey(passkeyId, view, caller);
}

/**
 * Public profile of a user, read with the caller's session (`asCaller('CORE_API', req)`). Core's 401 and 404
 * are relayed, any other failure is a 502; the idempotent read is retried once on a transient failure.
 */
export async function fetchUserAbout(userId: number, caller: UpstreamRequestOptions): Promise<AboutResponseView> {
    const { data } = await callUpstream('CORE_API', () => coreUsersClient.getUser(userId, caller), { declared: [401, 404], retry: true });
    // Only the public fields of the contract are exposed: role, groups and archiving stay internal.
    return {
        email: data.email,
        first_name: data.first_name,
        last_name: data.last_name,
        phone: data.phone ?? null,
        status: data.status,
    };
}
