import {assistantError} from './assistant-store.mjs';

export function deadlineSignal(timeoutMs,signal) {
  const deadline = AbortSignal.timeout(timeoutMs);
  return {deadline,signal:signal?AbortSignal.any([signal,deadline]):deadline};
}

export async function withDeadline(run,{timeoutMs,signal,timeout,unavailable}) {
  const {deadline,signal:combined} = deadlineSignal(timeoutMs,signal);
  try {
    return await run(combined);
  } catch(error) {
    signal?.throwIfAborted();
    if (deadline.aborted || ['TimeoutError','AbortError'].includes(error?.name)) {
      throw assistantError(timeout.code,timeout.message,timeout.status ?? 504);
    }
    if (error?.status) throw error;
    throw assistantError(unavailable.code,unavailable.message,unavailable.status ?? 502);
  }
}
