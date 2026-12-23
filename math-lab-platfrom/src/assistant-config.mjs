function positive(value, fallback) {
  const number = Number(value);
  return Number.isSafeInteger(number) && number > 0 ? number : fallback;
}

function rate(value) {
  const number = Number(value);
  return value != null && value !== '' && Number.isFinite(number) && number >= 0 ? number : null;
}

export function assistantConfig(env = process.env) {
  const keys = ['ASSISTANT_BASE_URL', 'ASSISTANT_API_KEY', 'ASSISTANT_MODEL'];
  const missing = keys.filter(name => !String(env[name] || '').trim());
  return {
    baseUrl:String(env.ASSISTANT_BASE_URL || '').trim(),
    apiKey:String(env.ASSISTANT_API_KEY || '').trim(),
    model:String(env.ASSISTANT_MODEL || '').trim(),
    missing,
    timeoutMs:positive(env.ASSISTANT_TIMEOUT_MS,120_000),
    maxToolCalls:positive(env.ASSISTANT_MAX_TOOL_CALLS_PER_TURN,8),
    maxTurns:positive(env.ASSISTANT_MAX_TURNS_PER_SESSION,40),
    inputPrice:rate(env.ASSISTANT_INPUT_PRICE_PER_MILLION),
    outputPrice:rate(env.ASSISTANT_OUTPUT_PRICE_PER_MILLION),
    searchProvider:String(env.ASSISTANT_SEARCH_PROVIDER || 'tavily').trim(),
    searchApiKey:String(env.ASSISTANT_SEARCH_API_KEY || '').trim(),
  };
}
