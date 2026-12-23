function frame(type, data, sequence) {
  return (sequence == null ? '' : 'id: '+sequence+'\n') + 'event: '+type+'\ndata: '+JSON.stringify(data)+'\n\n';
}

export class AssistantStreams {
  constructor() {
    this.streams = new Map();
  }

  channel(scope) {
    if (!this.streams.has(scope.scopeId)) {
      this.streams.set(scope.scopeId,{sequence:0,subscribers:new Set(),history:[]});
    }
    return this.streams.get(scope.scopeId);
  }

  cursor(scope, from) {
    const channel = this.channel(scope);
    if (from === undefined) return channel.sequence;
    return Math.max(from,(channel.history[0]?.sequence ?? 1)-1);
  }

  attach(scope, response, {lastEventId} = {}) {
    const channel = this.channel(scope);
    response.writeHead(200,{'content-type':'text/event-stream; charset=utf-8','cache-control':'no-store',
      connection:'keep-alive','x-accel-buffering':'no'});
    response.flushHeaders();
    response.write(frame('session.ready',{id:scope.id,scopeId:scope.scopeId,projectId:scope.projectId}));
    const cursor = Number(lastEventId);
    if (Number.isSafeInteger(cursor) && cursor >= 0) {
      const earliest = channel.history[0]?.sequence;
      if (earliest && cursor < earliest-1) {
        response.write(frame('stream.error',{code:'ASSISTANT_REPLAY_GAP',message:'消息已更新，请刷新科研助手。'}));
      } else {
        for (const item of channel.history) if (item.sequence > cursor) response.write(item.frame);
      }
    }
    channel.subscribers.add(response);
    const timer = setInterval(()=>response.write(': keep-alive\n\n'),15_000);
    timer.unref?.();
    response.once('close',()=>{
      clearInterval(timer);
      channel.subscribers.delete(response);
    });
  }

  publish(scope,type,data) {
    const channel = this.channel(scope);
    const sequence = ++channel.sequence;
    const serialized = frame(type,data,sequence);
    channel.history.push({sequence,frame:serialized});
    if (channel.history.length > 512) channel.history.shift();
    for (const response of channel.subscribers) {
      if (response.writableLength > 256_000) response.end();
      else response.write(serialized);
    }
  }

  close(scope) {
    const channel = this.streams.get(scope.scopeId);
    if (!channel) return;
    for (const response of channel.subscribers) response.end();
    this.streams.delete(scope.scopeId);
  }

  closeAll() {
    for (const scopeId of this.streams.keys()) this.close({scopeId});
  }
}
