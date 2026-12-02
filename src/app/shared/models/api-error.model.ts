import type { ApiErrorCode } from './agent.model';

export interface NormalizedApiFailure {
  code: ApiErrorCode;
  message: string;
}

const API_ERROR_CODES: readonly ApiErrorCode[] = [
  'AlreadyOpen', 'NotFound', 'StaleRev', 'InvalidTransition', 'Forbidden',
  'Validation', 'Io', 'Corrupt', 'NoProject', 'RunActive', 'TrustRequired',
  'WorkflowChoiceRequired', 'RuntimeUnavailable', 'ContextTooLarge',
  'ModelUnavailable', 'ModelError', 'PatchConflict', 'BadArgs',
];

function isApiErrorCode(code: string): code is ApiErrorCode {
  return API_ERROR_CODES.some((knownCode) => knownCode === code);
}

export function normalizeApiFailure(reason: unknown): NormalizedApiFailure {
  if (reason && typeof reason === 'object' && 'code' in reason && 'message' in reason) {
    const code = String((reason as { code: unknown }).code);
    return {
      code: isApiErrorCode(code) ? code : 'BadArgs',
      message: String((reason as { message: unknown }).message),
    };
  }
  return {
    code: 'BadArgs',
    message: typeof reason === 'string' ? reason : String(reason),
  };
}

export function hasApiErrorCode(reason: unknown, code: string): boolean {
  return !!reason && typeof reason === 'object' && 'code' in reason && reason.code === code;
}
