export async function readLimitedText(response,limit) {
  if (!response.body) return {text:'',truncated:false};
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let remaining = limit;
  let text = '';
  try {
    while (true) {
      const {value,done} = await reader.read();
      if (done) return {text:text+decoder.decode(),truncated:false};
      text += decoder.decode(value.subarray(0,remaining),{stream:true});
      if (value.byteLength>remaining) {
        await reader.cancel();
        return {text,truncated:true};
      }
      remaining -= value.byteLength;
    }
  } finally {reader.releaseLock();}
}
